//! One browser process: started through a [`Launcher`] with a profile folder, warmed up, made
//! to refuse downloads, and shared by every session whose context lives in it. The process ends
//! when the host is dropped.

use std::ffi::OsString;
use std::fs::File;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::cleanup::{Lifetime, Ticket};
use super::conn::Conn;
use super::proxy::{PreviewPorts, Proxy, ProxyConfig};
use super::{LOAD_TIMEOUT, REQUEST_TIMEOUT, log_tail, redact};
use crate::cdp::Pipe;
use crate::launch::{self, Process};
use crate::tabs;

/// From starting the browser to having a page to drive. The wait polls the debugger and ends
/// as soon as a page is listed (or the browser exits), so this is only a ceiling. A browser's
/// first start on a CI runner is cold (profile, disk cache, component registration) and took
/// more than 30 seconds once on Ubuntu, where the warm-up alone is allowed 90.
const START_TIMEOUT: Duration = Duration::from_secs(90);
/// Longest the browser may take to answer its first page load. Chrome holds that request back
/// until its own start-up work (a fresh profile registers dozens of components first) has
/// finished, which took 10 to 45 seconds on a Windows CI runner; it is waited out once, in
/// `start`, so no later page load pays for it.
const WARM_UP_TIMEOUT: Duration = Duration::from_secs(90);

/// How a browser process is started. The seam where a resource cap unit takes over: an
/// implementation starts the process however it must (inside a cap, say) and hands back what
/// [`DirectLauncher`] does, which it may wrap.
pub trait Launcher: Send + Sync + std::fmt::Debug {
    /// Starts `program` with `args` (which name `--remote-debugging-pipe`), its output going to
    /// `log`.
    fn launch(&self, program: &Path, args: &[OsString], log: File) -> std::io::Result<Launched>;
}

/// A started browser process and the daemon's ends of its debugging pipe.
pub struct Launched {
    process: Process,
    pipe: Pipe,
}

impl Launched {
    /// The browser process's id, for a launcher that puts it under a cap.
    pub fn process_id(&self) -> Option<u32> {
        self.process.id()
    }
}

impl std::fmt::Debug for Launched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launched").finish_non_exhaustive()
    }
}

/// Starts the browser as a child of the daemon, with only its debugging pipe inherited.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectLauncher;

impl Launcher for DirectLauncher {
    fn launch(&self, program: &Path, args: &[OsString], log: File) -> std::io::Result<Launched> {
        let (process, pipe) = launch::spawn(program, args, log)?;
        Ok(Launched { process, pipe })
    }
}

/// What the browser is started with: the debugger on its pipe, never a port; its own profile;
/// all its traffic through the daemon's proxy at `proxy`, loopback included (the bypass list
/// `<-loopback>` removes the browser's default of going direct to loopback); and WebRTC kept
/// off the network except through that proxy, so a page cannot send UDP straight out to probe
/// the local network or learn the machine's local addresses. The sandbox is never turned off.
pub(crate) fn launch_args(profile_dir: &Path, headless: bool, proxy: SocketAddr) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile_dir.as_os_str());
    let mut args: Vec<OsString> = vec![
        "--remote-debugging-pipe".into(),
        user_data_dir,
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--window-size=1280,900".into(),
        // Chrome and Edge read the WebRTC policy from `--webrtc-ip-handling-policy` (into the
        // profile's `webrtc.ip_handling_policy` preference, for every context of the process);
        // `--force-webrtc-ip-handling-policy` is read only by the old headless shell and
        // content shell, so on its own it leaves a real browser's WebRTC free to send UDP.
        "--webrtc-ip-handling-policy=disable_non_proxied_udp".into(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into(),
        format!("--proxy-server=http://{proxy}").into(),
        "--proxy-bypass-list=<-loopback>".into(),
    ];
    if headless {
        args.push("--headless=new".into());
    }
    args.push("about:blank".into());
    args
}

/// The page a browser opens by itself: never a tab of a session.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FirstPage {
    pub id: String,
    /// The browser context it is in: the profile's default one.
    pub context: String,
}

pub(crate) struct ProcessHost {
    lifetime: Lifetime,
    pub(crate) conn: Arc<Conn>,
    /// Pages the browser lists that are not tabs of any session: the one it opened by itself
    /// and the throwaway page of the start-up warm-up.
    pub(crate) ignored: Vec<String>,
    /// The profile's default browser context, where a `shared` session's tabs are.
    pub(crate) default_context: String,
    /// Whether the start-up warm-up opened its throwaway page. False when the browser would
    /// not open one (the first navigation then pays for the start-up work).
    pub(crate) warmed: bool,
    /// The proxy the browser's traffic goes through; it ends with the host.
    proxy: Option<Proxy>,
    /// The loopback ports the proxy lets the browser reach.
    preview: PreviewPorts,
}

impl std::fmt::Debug for ProcessHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessHost")
            .field("profile_dir", &self.lifetime.path())
            .finish_non_exhaustive()
    }
}

impl Drop for ProcessHost {
    fn drop(&mut self) {
        self.retire();
    }
}

impl ProcessHost {
    /// Starts `program` with the profile in `profile_dir` and waits until it has finished
    /// starting and refuses downloads.
    pub(super) async fn start(
        launcher: &dyn Launcher,
        program: &Path,
        mut lifetime: Lifetime,
        headless: bool,
        proxy: &ProxyConfig,
    ) -> Result<Self, String> {
        let profile_dir = lifetime.path();
        std::fs::create_dir_all(profile_dir).map_err(|error| error.to_string())?;
        // Defence in depth next to the debugger's refusal: should a download ever get through,
        // it lands in an empty folder of the browser's own profile, after a prompt nobody sees.
        if let Err(error) = set_download_prefs(profile_dir) {
            tracing::warn!(%error, "could not point the browser's downloads at an empty folder");
        }
        let log_path = profile_dir.join("imperium-browser.log");
        let log = File::create(&log_path).map_err(|error| error.to_string())?;
        // Before the browser, which is told where it is: a browser whose proxy cannot start is
        // never started, so none runs with a way out that is not checked.
        let proxy_handle = Proxy::start(proxy)
            .await
            .map_err(|error| format!("could not start the browser's network proxy: {error}"))?;
        let deadline = Instant::now() + START_TIMEOUT;
        let args = launch_args(profile_dir, headless, proxy_handle.address());
        let Launched { process, pipe } = launcher
            .launch(program, &args, log)
            .map_err(|error| format!("could not start {}: {error}", program.display()))?;
        lifetime.attach(Some(process));
        let conn = Conn::new(pipe, log_path.clone());
        let waited = wait_for_page(&conn, deadline, || lifetime.exited().is_some()).await;
        let first = match waited {
            Ok(first) => first,
            Err(reason) => {
                let status = match lifetime.exited() {
                    Some(status) => format!("the browser exited ({status})"),
                    None => "the browser was still running".to_string(),
                };
                return Err(format!(
                    "{}; {status}; output: {}",
                    redact(&reason),
                    log_tail(&log_path)
                ));
            }
        };
        let mut host = ProcessHost::with_lifetime(conn, first, lifetime);
        host.proxy = Some(proxy_handle);
        host.preview = proxy.preview.clone();
        host.warm_up().await?;
        // After the warm-up, so the browser has finished starting. Failing to refuse downloads
        // fails the start: a browser that might save files by itself is not offered.
        host.refuse_downloads().await?;
        Ok(host)
    }

    /// Assembles a test host around a debugger fixture.
    #[cfg(test)]
    pub(crate) fn assemble(
        conn: Arc<Conn>,
        process: Option<Process>,
        first: FirstPage,
        profile_dir: &Path,
    ) -> Self {
        let mut lifetime = Lifetime::new(profile_dir.to_path_buf(), false);
        lifetime.attach(process);
        Self::with_lifetime(conn, first, lifetime)
    }

    fn with_lifetime(conn: Arc<Conn>, first: FirstPage, lifetime: Lifetime) -> Self {
        ProcessHost {
            lifetime,
            conn,
            ignored: vec![first.id],
            default_context: first.context,
            warmed: false,
            proxy: None,
            preview: PreviewPorts::default(),
        }
    }

    /// Retires the debugger and requests termination once. The ticket can be awaited off Drop.
    pub(crate) fn retire(&self) -> Ticket {
        self.conn.set_retired();
        self.lifetime.retire()
    }

    /// The browser's process id.
    pub(crate) fn process_id(&self) -> Option<u32> {
        self.lifetime.id()
    }

    pub(crate) fn profile_dir(&self) -> &Path {
        self.lifetime.path()
    }

    /// Whether the process is gone or its debugging pipe closed.
    pub(crate) fn is_dead(&self) -> bool {
        self.conn.closed() || self.lifetime.exited().is_some()
    }

    /// Waits until the browser answers a first page load, for at most `WARM_UP_TIMEOUT` in
    /// all. A throwaway page loads an empty page the daemon serves on loopback for the moment
    /// (nothing leaves the machine); that load is held back by Chrome's start-up work in the
    /// same way as the first real one, so doing it here, with a long limit, keeps that wait out
    /// of the first real `Page.navigate`, whose limit is short.
    async fn warm_up(&mut self) -> Result<(), String> {
        self.warm_up_within(WARM_UP_TIMEOUT).await
    }

    /// `warm_up` with its limit chosen. The limit is on the whole wait; events the browser
    /// sends meanwhile do not extend it. Only a timeout or a closed browser fails the wait: any
    /// other answer (a navigation refused, a page replaced by another) means the request ended.
    pub(crate) async fn warm_up_within(&mut self, limit: Duration) -> Result<(), String> {
        let started = Instant::now();
        let outcome = tokio::time::timeout(limit, async {
            let opened = self.warm_up_navigations(limit).await?;
            self.warmed = opened.is_some();
            if let Some(throwaway) = opened {
                // The browser can keep listing it for a while; it is never a tab of ours.
                self.ignored.push(throwaway);
            }
            Ok::<(), String>(())
        })
        .await;
        let elapsed = started.elapsed();
        match outcome {
            Ok(Ok(())) => {
                tracing::info!(?elapsed, "the browser answered its first request");
                Ok(())
            }
            Ok(Err(error)) => {
                let error = redact(&error);
                tracing::warn!(?elapsed, %error, "the browser failed its first request");
                Err(format!("the browser did not finish starting: {error}"))
            }
            Err(_) => {
                tracing::warn!(
                    ?elapsed,
                    "the browser did not answer its first request in time"
                );
                Err(format!(
                    "the browser did not finish starting within {limit:?}; browser output: {}",
                    log_tail(self.conn.log_path())
                ))
            }
        }
    }

    /// Serves an empty page on loopback for the throwaway page, opens, loads and closes that
    /// page, and stops serving; the throwaway's target id when it was opened.
    async fn warm_up_navigations(&mut self, limit: Duration) -> Result<Option<String>, String> {
        let listener = match tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await
        {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(%error, "could not serve a page to warm the browser up");
                return Ok(None);
            }
        };
        let (url, port) = match listener.local_addr() {
            Ok(address) => (format!("http://{address}/"), address.port()),
            Err(error) => {
                tracing::warn!(%error, "could not serve a page to warm the browser up");
                return Ok(None);
            }
        };
        // Stopped however this ends, a warm-up cut off by its time limit included: the guard
        // goes with this future, and the page is served only for the moment of the warm-up.
        let _server = AbortOnDrop(tokio::spawn(serve_blank(listener)));
        // The daemon's own empty page is the one loopback address the browser may reach for
        // the moment of the warm-up; the grant goes with this future. Declared after the
        // server, so it is dropped first: the port is never granted while nothing of the
        // daemon's serves it.
        let _grant = self.preview.grant(port);
        self.throwaway(&url, limit).await
    }

    /// Opens a throwaway page, loads `url` in it and closes it again.
    async fn throwaway(&mut self, url: &str, limit: Duration) -> Result<Option<String>, String> {
        let created = match self
            .conn
            .call(
                limit,
                None,
                "Target.createTarget",
                json!({"url": "about:blank"}),
            )
            .await
        {
            Ok(created) => created,
            // Without a throwaway page there is nothing to wait on; the first navigation then
            // pays, as it did before.
            Err(error) if error.starts_with("Target.createTarget: ") => {
                tracing::warn!(%error, "could not open a page to warm the browser up");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let Some(id) = created["targetId"]
            .as_str()
            .filter(|id| tabs::is_target_id(id))
            .map(str::to_string)
        else {
            tracing::warn!("the browser opened a page without an id");
            return Ok(None);
        };
        let outcome = self.navigate_throwaway(&id, url, limit).await;
        // Close it whatever happened (failing to is harmless) and wait until it is gone.
        self.close_target(&id).await;
        for _ in 0..30 {
            let present = self
                .conn
                .call(REQUEST_TIMEOUT, None, "Target.getTargets", json!({}))
                .await
                .is_ok_and(|reply| {
                    tabs::listed(&reply["targetInfos"])
                        .iter()
                        .any(|target| target.id == id)
                });
            if !present {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        outcome.map(|()| Some(id))
    }

    async fn navigate_throwaway(
        &mut self,
        id: &str,
        url: &str,
        limit: Duration,
    ) -> Result<(), String> {
        let attached = match self
            .conn
            .call(
                limit,
                None,
                "Target.attachToTarget",
                json!({"targetId": id, "flatten": true}),
            )
            .await
        {
            Ok(attached) => attached,
            Err(error) if error.starts_with("Target.attachToTarget: ") => {
                tracing::debug!(%error, "the browser refused to attach to the warm-up page");
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let Some(session) = attached["sessionId"].as_str() else {
            return Ok(());
        };
        match self
            .conn
            .call(limit, Some(session), "Page.navigate", json!({"url": url}))
            .await
        {
            Err(error) if !error.starts_with("Page.navigate: ") => Err(error),
            Err(error) => {
                tracing::debug!(%error, "the browser refused the warm-up navigation");
                Ok(())
            }
            Ok(_) => Ok(()),
        }
    }

    /// Asks the browser to close a page (failing to is harmless).
    async fn close_target(&self, target: &str) {
        if tabs::is_target_id(target) {
            let _ = self
                .conn
                .call(
                    REQUEST_TIMEOUT,
                    None,
                    "Target.closeTarget",
                    json!({"targetId": target}),
                )
                .await;
        }
    }

    /// Tells the browser to refuse every download of the profile's default context and to
    /// report each one it refuses. The setting lasts while the debugging pipe is open, which
    /// is the browser's whole life. (Another context is told so when it is made.)
    pub(crate) async fn refuse_downloads(&self) -> Result<(), String> {
        refuse_downloads_in(&self.conn, None).await
    }
}

/// Tells the browser to refuse every download of a browser context (the default one when
/// `context` is `None`).
pub(crate) async fn refuse_downloads_in(conn: &Conn, context: Option<&str>) -> Result<(), String> {
    let mut params = json!({"behavior": "deny", "eventsEnabled": true});
    if let Some(context) = context {
        params["browserContextId"] = json!(context);
    }
    conn.call(LOAD_TIMEOUT, None, "Browser.setDownloadBehavior", params)
        .await
        .map_err(|error| format!("could not make the browser refuse downloads: {error}"))?;
    Ok(())
}

/// Sets the profile's download preferences (`Default/Preferences`) so that a download the
/// debugger's refusal missed would go to an empty folder under the profile, and only after a
/// prompt. Existing preferences are kept.
pub(crate) fn set_download_prefs(profile_dir: &Path) -> Result<(), String> {
    let folder = profile_dir.join("blocked-downloads");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let default = profile_dir.join("Default");
    std::fs::create_dir_all(&default).map_err(|error| error.to_string())?;
    let path = default.join("Preferences");
    let mut prefs: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    for section in ["download", "savefile"] {
        if !prefs[section].is_object() {
            prefs[section] = json!({});
        }
    }
    let folder = folder.display().to_string();
    prefs["download"]["default_directory"] = json!(folder);
    prefs["download"]["prompt_for_download"] = json!(true);
    prefs["download"]["directory_upgrade"] = json!(true);
    prefs["savefile"]["default_directory"] = json!(folder);
    std::fs::write(&path, prefs.to_string()).map_err(|error| error.to_string())
}

/// Answers every request with an empty page, for the warm-up's throwaway page; ends when the
/// task is aborted. Each request is read up to its blank line, for at most 5 s.
async fn serve_blank(listener: tokio::net::TcpListener) {
    // The connections' tasks are this task's: aborting it ends them with the listener.
    let mut connections = tokio::task::JoinSet::new();
    while let Ok((mut stream, _)) = listener.accept().await {
        // Finished connections are let go of as new ones come.
        while connections.try_join_next().is_some() {}
        connections.spawn(async move {
            let mut head = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < 16 * 1024 {
                match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
                    Ok(Ok(read)) if read > 0 => head.extend_from_slice(&chunk[..read]),
                    _ => return,
                }
            }
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\
                      Connection: close\r\n\r\n",
                )
                .await;
        });
    }
}

/// A task that is aborted when this is dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Waits for the browser to list its first page and returns that page. The debugger can answer
/// after the process starts, and the page after the debugger (slow starts, notably Edge on
/// Windows), so an unanswered request or an empty list is retried until `deadline`, unless
/// `exited` reports the browser is gone or it closes its pipe.
pub(crate) async fn wait_for_page(
    conn: &Conn,
    deadline: Instant,
    mut exited: impl FnMut() -> bool,
) -> Result<FirstPage, String> {
    let mut last_error = "the browser has no page to drive".to_string();
    while Instant::now() < deadline {
        if exited() {
            return Err(format!(
                "the browser exited before it answered on its debugging pipe ({last_error})"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        match conn
            .call(
                REQUEST_TIMEOUT.min(remaining),
                None,
                "Target.getTargets",
                json!({}),
            )
            .await
        {
            Ok(reply) => {
                if let Some(page) = tabs::listed(&reply["targetInfos"]).into_iter().next() {
                    let context = reply["targetInfos"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|info| info["targetId"].as_str() == Some(page.id.as_str()))
                        .and_then(|info| info["browserContextId"].as_str())
                        .unwrap_or_default()
                        .to_string();
                    return Ok(FirstPage {
                        id: page.id,
                        context,
                    });
                }
            }
            Err(_) if conn.closed() => {
                return Err("the browser closed its debugging pipe while starting".into());
            }
            Err(error) => last_error = error,
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!(
        "the browser did not answer on its debugging pipe ({last_error})"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::testing::{LISTENING, Reply, Seen, answering, lines, mock_pipe};

    /// A host talking to a stand-in instead of a process, whose first page is `T0`, with `log`
    /// as the browser's output, and what the stand-in was sent.
    fn mock_host(
        log: &str,
        chatty: bool,
        answer: impl FnMut(&Value) -> Reply + Send + 'static,
    ) -> (ProcessHost, tempfile::TempDir, Seen) {
        let (pipe, seen) = mock_pipe(chatty, answer);
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("imperium-browser.log");
        std::fs::write(&log_path, log).unwrap();
        let first = FirstPage {
            id: "T0".into(),
            context: "C0".into(),
        };
        let host = ProcessHost::assemble(Conn::new(pipe, log_path), None, first, dir.path());
        (host, dir, seen)
    }

    #[test]
    fn the_debugger_is_on_the_pipe_never_a_port_and_webrtc_sends_no_direct_udp() {
        let profile = Path::new("/data/browser");
        for headless in [true, false] {
            let proxy = SocketAddr::from(([127, 0, 0, 1], 4321));
            let args: Vec<String> = launch_args(profile, headless, proxy)
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert!(
                args.iter().any(|arg| arg == "--remote-debugging-pipe"),
                "{args:?}"
            );
            assert!(
                !args
                    .iter()
                    .any(|arg| arg.starts_with("--remote-debugging-port")
                        || arg.starts_with("--remote-debugging-address")),
                "{args:?}"
            );
            // Both spellings: the browser's own (Chrome, Edge) and the headless shell's.
            for policy in [
                "--webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            ] {
                assert!(args.iter().any(|arg| arg == policy), "{args:?}");
            }
            assert_eq!(
                args.iter().any(|arg| arg == "--headless=new"),
                headless,
                "{args:?}"
            );
            assert!(args.contains(&format!("--user-data-dir={}", profile.display())));
            assert_eq!(args.last().map(String::as_str), Some("about:blank"));
            // All traffic, loopback included, goes through the daemon's proxy.
            assert!(
                args.contains(&"--proxy-server=http://127.0.0.1:4321".to_string()),
                "{args:?}"
            );
            assert!(
                args.contains(&"--proxy-bypass-list=<-loopback>".to_string()),
                "{args:?}"
            );
            assert_eq!(
                args.iter()
                    .filter(|arg| arg.starts_with("--proxy-server"))
                    .count(),
                1,
                "{args:?}"
            );
            // The browser's own sandbox stays on.
            assert!(
                !args.iter().any(|arg| arg.contains("no-sandbox")
                    || arg.contains("disable-setuid-sandbox")
                    || arg.contains("disable-gpu-sandbox")
                    || arg.contains("disable-web-security")),
                "{args:?}"
            );
        }
    }

    #[tokio::test]
    async fn the_warm_up_limit_is_on_the_whole_wait_not_on_silence() {
        // Events every 50 ms keep a silence timer from ever firing; the limit must still hold.
        let (mut host, _dir, _) = mock_host(LISTENING, true, |_| Reply::Silent);
        let started = Instant::now();
        let error = host
            .warm_up_within(Duration::from_millis(400))
            .await
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(error.contains("did not finish starting"), "{error}");
        assert!(
            !error.contains("ws://") && !error.contains("secret"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_warm_up_that_times_out_stops_serving_its_page() {
        // The throwaway page is opened and attached, then its load never answers; events keep
        // the connection busy, so only the warm-up's own limit ends it.
        let (mut host, _dir, seen) = mock_host("", true, |command| {
            if command["method"] == "Page.navigate" {
                Reply::Silent
            } else {
                answering(command)
            }
        });
        let error = host
            .warm_up_within(Duration::from_millis(400))
            .await
            .unwrap_err();
        assert!(error.contains("did not finish starting"), "{error}");
        let navigations = lines(&seen, |line| line.starts_with("Page.navigate"));
        let address = navigations
            .first()
            .and_then(|line| line.split("http://").nth(1))
            .map(|rest| rest.trim_end_matches('/').to_string())
            .unwrap_or_else(|| panic!("no warm-up navigation in {navigations:?}"));
        // The abort lands at the server task's next turn.
        let mut refused = false;
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(&address).await.is_err() {
                refused = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(refused, "the warm-up page is still served at {address}");
    }

    #[tokio::test]
    async fn a_refused_warm_up_navigation_is_not_a_failure() {
        let (mut host, _dir, seen) = mock_host("", false, |command| {
            if command["method"] == "Page.navigate" {
                Reply::Refuse("Cannot navigate")
            } else {
                answering(command)
            }
        });
        host.warm_up_within(Duration::from_secs(10)).await.unwrap();
        assert_eq!(
            lines(&seen, |line| line.starts_with("Page.navigate")).len(),
            1
        );
    }

    #[tokio::test]
    async fn the_warm_up_uses_a_throwaway_page_and_leaves_the_pages_alone() {
        let (mut host, _dir, seen) = mock_host("", false, answering);
        host.warm_up_within(Duration::from_secs(10)).await.unwrap();
        assert!(host.warmed);
        // The page the browser opened by itself was not touched.
        assert!(lines(&seen, |line| line.contains(" S0")).is_empty());
        // The throwaway page loaded a page served on loopback for the moment, and was closed.
        let navigations = lines(&seen, |line| line.starts_with("Page.navigate"));
        assert_eq!(navigations.len(), 1, "{navigations:?}");
        assert!(
            navigations[0].starts_with("Page.navigate S1 http://127.0.0.1:"),
            "{navigations:?}"
        );
        assert_eq!(
            lines(&seen, |line| line.starts_with("Target.closeTarget")),
            ["Target.closeTarget browser T1"]
        );
        // Neither page is ever a tab of a session.
        assert_eq!(host.ignored, ["T0", "T1"]);
    }

    #[tokio::test]
    async fn a_browser_that_cannot_open_a_page_does_not_fail_the_start() {
        let (mut host, _dir, seen) = mock_host("", false, |command| {
            if command["method"] == "Target.createTarget" {
                Reply::Refuse("Not supported")
            } else {
                answering(command)
            }
        });
        host.warm_up_within(Duration::from_secs(10)).await.unwrap();
        assert!(lines(&seen, |line| line.contains(" S0")).is_empty());
        assert!(!host.warmed);
    }

    #[tokio::test]
    async fn a_browser_that_never_answers_is_given_up_on_at_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let (pipe, _) = mock_pipe(false, |_| Reply::Silent);
        let conn = Conn::new(pipe, dir.path().join("log"));
        let started = Instant::now();
        let deadline = started + Duration::from_secs(3);
        let error = wait_for_page(&conn, deadline, || false).await.unwrap_err();
        assert!(error.contains("debugging pipe"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(6));
    }

    #[tokio::test]
    async fn the_first_page_the_browser_lists_is_the_one_it_opened() {
        let dir = tempfile::tempdir().unwrap();
        let mut asked = 0;
        let (pipe, _) = mock_pipe(false, move |_| {
            asked += 1;
            // No page yet the first time; then a worker and the page.
            if asked == 1 {
                Reply::Answer(json!({"targetInfos": []}))
            } else {
                Reply::Answer(json!({"targetInfos": [
                    {"targetId": "W1", "type": "service_worker", "url": "https://a/sw.js"},
                    {"targetId": "P1", "type": "page", "url": "about:blank", "title": "",
                     "browserContextId": "CTX"}
                ]}))
            }
        });
        let conn = Conn::new(pipe, dir.path().join("log"));
        let deadline = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            wait_for_page(&conn, deadline, || false).await.unwrap(),
            FirstPage {
                id: "P1".into(),
                context: "CTX".into()
            }
        );
    }

    #[tokio::test]
    async fn a_browser_that_closes_its_pipe_while_starting_fails_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (pipe, remote) = Pipe::pair();
        drop(remote);
        let conn = Conn::new(pipe, dir.path().join("log"));
        let started = Instant::now();
        let deadline = started + Duration::from_secs(30);
        let error = wait_for_page(&conn, deadline, || false).await.unwrap_err();
        assert!(error.contains("closed its debugging pipe"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_browser_that_will_not_refuse_downloads_does_not_start() {
        let (host, _dir, _) = mock_host("", false, |_| Reply::Refuse("Not allowed"));
        let error = host.refuse_downloads().await.unwrap_err();
        assert!(
            error.contains("could not make the browser refuse downloads"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_context_of_its_own_is_told_to_refuse_downloads_by_name() {
        let (pipe, seen_params) = {
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
            let noted = std::sync::Arc::clone(&seen);
            let (pipe, _) = mock_pipe(false, move |command| {
                noted.lock().unwrap().push(command["params"].clone());
                answering(command)
            });
            (pipe, seen)
        };
        let dir = tempfile::tempdir().unwrap();
        let conn = Conn::new(pipe, dir.path().join("log"));
        refuse_downloads_in(&conn, Some("CTX")).await.unwrap();
        refuse_downloads_in(&conn, None).await.unwrap();
        let params = seen_params.lock().unwrap().clone();
        assert_eq!(params[0]["browserContextId"], "CTX");
        assert_eq!(params[0]["behavior"], "deny");
        assert_eq!(params[0]["eventsEnabled"], true);
        assert!(params[1].get("browserContextId").is_none(), "{params:?}");
    }

    #[test]
    fn the_profile_sends_stray_downloads_to_an_empty_folder() {
        let profile = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(profile.path().join("Default")).unwrap();
        let path = profile.path().join("Default").join("Preferences");
        std::fs::write(&path, r#"{"keep":1,"download":{"other":true}}"#).unwrap();
        set_download_prefs(profile.path()).unwrap();
        let prefs: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(prefs["keep"], 1);
        assert_eq!(prefs["download"]["other"], true);
        assert_eq!(prefs["download"]["prompt_for_download"], true);
        let folder = prefs["download"]["default_directory"].as_str().unwrap();
        assert!(folder.ends_with("blocked-downloads"), "{folder}");
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
        // A damaged file is replaced, not fatal.
        std::fs::write(&path, "not json").unwrap();
        set_download_prefs(profile.path()).unwrap();
    }
}
