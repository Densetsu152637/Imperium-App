//! The daemon behind the window. Installers ship `imperium-core` beside the app. The app connects
//! to a running daemon or starts that one, and lets the user see, start, stop, and restart it, read
//! its log, and choose whether it keeps running after the app closes. Before an update replaces
//! the bundled daemon, the app stops it.
//!
//! The daemon's lifetime is shared (docs/02-architecture.md#shared-daemon-lifetime-implemented).
//! The app attaches to whichever daemon runs, one the `imperium` command started or one left by
//! an earlier run, and holds a lease on it from its own process for as long as it runs. A daemon
//! the app starts is `imperium-core --exit-when-idle`: it exits once the app and every other
//! program using it are gone and it has no background work, so closing the app never ends a
//! daemon that a terminal or a schedule still needs. With "Keep running after Imperium closes"
//! on, the daemon is started persistent (or made so while it runs) and outlives everything.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use imperium_client::Client;
use imperium_client::launch::{LeaseRequest, attach};
use imperium_config::Paths;
use imperium_protocol::discovery::{DaemonEndpoint, read_endpoint};
use imperium_protocol::methods::{
    LeaseKind, Peer, Shutdown, ShutdownParams, SystemHandoff, SystemHandoffParams, SystemLifetime,
    SystemLifetimeParams,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

/// How long a freshly started daemon may take to start listening.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a daemon asked to stop may take before it is ended.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the stop request itself may take (connect, handshake, reply).
const ASK_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(250);
/// How long the lease task waits before it looks for the daemon again.
const LEASE_RETRY: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// The most of the log the interface is sent.
const LOG_TAIL_BYTES: u64 = 64 * 1024;
/// The daemon's executable name before it was renamed `imperium-core`. An app updated in place
/// can still find that daemon running beside it, started by the previous version; it counts as
/// the bundled daemon, so the app stops it and starts its own.
const LEGACY_DAEMON: &str = "imperiumd";

/// What the interface needs to open its WebSocket to `imperium-core`.
#[derive(Serialize)]
pub struct DaemonConnection {
    url: String,
    token: String,
}

/// What the interface shows about the daemon.
#[derive(Serialize)]
pub struct DaemonStatus {
    running: bool,
    pid: Option<u32>,
    url: Option<String>,
    /// Whether the running daemon is the one installed with this app.
    bundled: bool,
    /// Whether this app started the running daemon, as its own child process.
    child: bool,
    /// Whether this install has a daemon it can start.
    can_start: bool,
    /// The user stopped it here; the app does not start it again until asked.
    stopped_by_user: bool,
    keep_running: bool,
    log_path: Option<String>,
}

/// The saved choice of whether the daemon outlives everything that uses it. By default it does
/// not: it exits once the app and every other program using it are gone and it has no work,
/// and its sessions resume when a daemon starts again.
#[derive(Default, Serialize, Deserialize)]
struct Preferences {
    keep_running: bool,
}

/// Native state: whether the user has stopped the daemon from this app, and the daemon process
/// this app started.
#[derive(Default)]
pub struct DaemonControl {
    stopped_by_user: AtomicBool,
    child: Mutex<Option<Child>>,
    /// Whether the task holding the app's lease on the daemon has been started.
    leasing: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

impl DaemonControl {
    /// The process id of the daemon this app started, while it is still running.
    fn child_pid(&self) -> Option<u32> {
        let mut child = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running = child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)));
        if !running {
            *child = None;
        }
        child.as_ref().map(Child::id)
    }

    /// Keeps the started daemon as this app's child, so Task Manager shows it under Imperium and
    /// the app can tell it from one started elsewhere. It is not tied to the app: its lifetime
    /// is the leases on it.
    fn adopt(&self, child: Child) {
        *self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child);
    }
}

/// Holds this app's lease on the daemon from the app's own process for as long as it runs, and
/// attaches again whenever the daemon restarts. It never starts a daemon: that is
/// [`daemon_endpoint`]'s job, and a daemon the user stopped stays stopped. Does nothing when the
/// task already runs.
fn hold_lease<R: Runtime>(app: &AppHandle<R>, control: &DaemonControl) {
    let Ok(mut leasing) = control.leasing.lock() else {
        return;
    };
    if leasing.is_some() {
        return;
    }
    let app = app.clone();
    *leasing = Some(tauri::async_runtime::spawn(async move {
        loop {
            if let Some(mut client) = take_lease(&app).await {
                // The daemon sends announcements to every connection; reading them keeps the
                // connection healthy, and the read fails when the daemon goes.
                while client.next_notification().await.is_ok() {}
            }
            tokio::time::sleep(LEASE_RETRY).await;
        }
    }));
}

/// Drops the main window's local lease when it selects a server.
pub(crate) fn release_lease<R: Runtime>(app: &AppHandle<R>) {
    if let Some(control) = app.try_state::<DaemonControl>()
        && let Ok(mut leasing) = control.leasing.lock()
        && let Some(task) = leasing.take()
    {
        task.abort();
    }
}

/// One attempt at a lease on the running daemon.
async fn take_lease<R: Runtime>(app: &AppHandle<R>) -> Option<Client> {
    let file = endpoint_file().ok()?;
    let peer = Peer {
        name: "imperium-desktop".into(),
        version: app.package_info().version.to_string(),
    };
    let lease = LeaseRequest {
        kind: LeaseKind::Desktop,
        label: "Imperium desktop".into(),
        pid: Some(std::process::id()),
    };
    let (mut client, _) = attach(&file, peer, Some(lease), None).await.ok()?;
    if preferences(app).keep_running {
        let _ = client
            .call::<SystemLifetime>(SystemLifetimeParams {
                persistent: Some(true),
            })
            .await;
    }
    Some(client)
}

/// Makes the running daemon persistent (`true`) or shared again (`false`), as the user's choice
/// of keeping it running changes. A daemon that is not this install's own is only ever made
/// persistent: one the user runs themselves keeps their choice.
async fn apply_keep_running(version: String, keep_running: bool) {
    let Ok(file) = endpoint_file() else {
        return;
    };
    let Some(endpoint) = live_endpoint(&file) else {
        return;
    };
    if !keep_running && !runs_bundled(endpoint.pid) {
        return;
    }
    let peer = Peer {
        name: "imperium-desktop".into(),
        version,
    };
    let ask = async {
        let mut client = Client::connect(&endpoint, peer).await.ok()?;
        client
            .call::<SystemLifetime>(SystemLifetimeParams {
                persistent: Some(keep_running),
            })
            .await
            .ok()
    };
    let _ = tokio::time::timeout(ASK_TIMEOUT, ask).await;
}

/// The running daemon's endpoint, starting the bundled daemon first when none answers (unless
/// the user stopped it, or turned off starting it with the app).
#[tauri::command]
pub async fn daemon_endpoint<R: Runtime>(
    window: tauri::WebviewWindow<R>,
    app: AppHandle<R>,
    control: tauri::State<'_, DaemonControl>,
    autostart: Option<bool>,
) -> Result<DaemonConnection, String> {
    crate::remote_servers::select_local(&window)?;
    if window.label() == "main" {
        hold_lease(&app, &control);
    }
    let endpoint_file = endpoint_file()?;
    let may_start = !control.stopped_by_user.load(Ordering::Relaxed) && autostart != Some(false);
    if let Some(endpoint) = live_endpoint(&endpoint_file) {
        // Any daemon is attached to as it is, whoever started it. Only the previous version's
        // `imperiumd` is replaced: this install no longer knows how to share it.
        let replace = may_start && bundled_daemon().is_some() && runs_legacy(endpoint.pid);
        if !replace {
            return Ok(connection(endpoint));
        }
        stop(app.package_info().version.to_string(), true).await?;
    }
    if control.stopped_by_user.load(Ordering::Relaxed) {
        return Err("imperium-core is stopped.".into());
    }
    if autostart == Some(false) {
        return Err("imperium-core is not running, and Imperium is set not to start it.".into());
    }
    let Some(daemon) = bundled_daemon() else {
        // Development builds and archive installs run the daemon themselves.
        let error = read_endpoint(&endpoint_file).err();
        return Err(error.map_or_else(
            || "imperium-core is not answering; start it with `imperium-core`.".to_string(),
            |error| error.to_string(),
        ));
    };
    start_and_wait(&app, &control, &daemon, &endpoint_file)
        .await
        .map(connection)
}

#[tauri::command]
pub fn daemon_status<R: Runtime>(
    app: AppHandle<R>,
    control: tauri::State<'_, DaemonControl>,
) -> Result<DaemonStatus, String> {
    status(&app, &control)
}

/// Starts the bundled daemon if none is running.
#[tauri::command]
pub async fn daemon_start<R: Runtime>(
    app: AppHandle<R>,
    control: tauri::State<'_, DaemonControl>,
) -> Result<DaemonStatus, String> {
    control.stopped_by_user.store(false, Ordering::Relaxed);
    hold_lease(&app, &control);
    let endpoint_file = endpoint_file()?;
    if live_endpoint(&endpoint_file).is_none() {
        let daemon = bundled_daemon()
            .ok_or("This install has no imperium-core to start; run `imperium-core` yourself.")?;
        start_and_wait(&app, &control, &daemon, &endpoint_file).await?;
    }
    status(&app, &control)
}

/// Stops the running daemon, whichever started it, and keeps it stopped until started again.
#[tauri::command]
pub async fn daemon_stop<R: Runtime>(
    app: AppHandle<R>,
    control: tauri::State<'_, DaemonControl>,
) -> Result<DaemonStatus, String> {
    control.stopped_by_user.store(true, Ordering::Relaxed);
    stop(app.package_info().version.to_string(), false).await?;
    status(&app, &control)
}

/// Stops the running daemon and starts the bundled one.
#[tauri::command]
pub async fn daemon_restart<R: Runtime>(
    app: AppHandle<R>,
    control: tauri::State<'_, DaemonControl>,
) -> Result<DaemonStatus, String> {
    let daemon = bundled_daemon()
        .ok_or("This install has no imperium-core to start; restart it where you started it.")?;
    stop(app.package_info().version.to_string(), false).await?;
    control.stopped_by_user.store(false, Ordering::Relaxed);
    hold_lease(&app, &control);
    start_and_wait(&app, &control, &daemon, &endpoint_file()?).await?;
    status(&app, &control)
}

/// The end of the bundled daemon's log.
#[tauri::command]
pub fn daemon_log<R: Runtime>(app: AppHandle<R>) -> Result<String, String> {
    let Some(path) = log_file(&app) else {
        return Ok(String::new());
    };
    let Ok(mut file) = File::open(&path) else {
        return Ok(String::new());
    };
    let length = file.metadata().map_err(|error| error.to_string())?.len();
    let start = length.saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start))
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    // Drop a partial first line when the tail starts mid-file.
    Ok(match (start > 0, text.find('\n')) {
        (true, Some(newline)) => text[newline + 1..].to_string(),
        _ => text.into_owned(),
    })
}

/// Chooses whether the daemon keeps running after everything that uses it has gone.
#[tauri::command]
pub async fn daemon_set_keep_running<R: Runtime>(
    app: AppHandle<R>,
    control: tauri::State<'_, DaemonControl>,
    keep_running: bool,
) -> Result<DaemonStatus, String> {
    let file = preferences_file(&app).ok_or("no settings folder")?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let bytes =
        serde_json::to_vec(&Preferences { keep_running }).map_err(|error| error.to_string())?;
    std::fs::write(file, bytes).map_err(|error| error.to_string())?;
    apply_keep_running(app.package_info().version.to_string(), keep_running).await;
    status(&app, &control)
}

/// Stops the daemon if it is the one bundled with this app, so an update can replace it and the
/// new version starts with the new app. A daemon the user runs from elsewhere is left alone.
pub async fn stop_bundled<R: Runtime>(app: &AppHandle<R>) {
    let _ = stop(app.package_info().version.to_string(), true).await;
}

/// [`stop_bundled`] from outside the async runtime (the exit handler, synchronous commands).
pub fn stop_bundled_blocking<R: Runtime>(app: &AppHandle<R>) {
    tauri::async_runtime::block_on(stop_bundled(app));
}

fn status<R: Runtime>(app: &AppHandle<R>, control: &DaemonControl) -> Result<DaemonStatus, String> {
    let endpoint = live_endpoint(&endpoint_file()?);
    let bundled = bundled_daemon();
    Ok(DaemonStatus {
        running: endpoint.is_some(),
        pid: endpoint.as_ref().map(|endpoint| endpoint.pid),
        bundled: endpoint
            .as_ref()
            .is_some_and(|endpoint| runs_bundled(endpoint.pid)),
        child: endpoint
            .as_ref()
            .is_some_and(|endpoint| control.child_pid() == Some(endpoint.pid)),
        url: endpoint.map(|endpoint| endpoint.url),
        can_start: bundled.is_some(),
        stopped_by_user: control.stopped_by_user.load(Ordering::Relaxed),
        keep_running: preferences(app).keep_running,
        log_path: log_file(app).map(|path| path.display().to_string()),
    })
}

/// Asks the running daemon to stop and waits for it to exit, ending it if it does not. With
/// `only_bundled`, a daemon that is not this app's own is left running.
async fn stop(version: String, only_bundled: bool) -> Result<(), String> {
    let Some(endpoint) = live_endpoint(&endpoint_file()?) else {
        return Ok(());
    };
    if only_bundled && !runs_bundled(endpoint.pid) {
        return Ok(());
    }
    let peer = Peer {
        name: "imperium-desktop".into(),
        version,
    };
    let ask = async {
        let mut client = Client::connect(&endpoint, peer).await.ok()?;
        // Only an update stops the bundled daemon alone: record what was running first. A daemon
        // that cannot is stopped all the same, and resumes from disk as after any restart.
        if only_bundled
            && let Err(error) = client.call::<SystemHandoff>(SystemHandoffParams {}).await
        {
            eprintln!("imperium-core wrote no handoff snapshot: {error}");
        }
        client.call::<Shutdown>(ShutdownParams {}).await.ok()
    };
    let _ = tokio::time::timeout(ASK_TIMEOUT, ask).await;
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        if !alive(endpoint.pid) {
            return Ok(());
        }
        tokio::time::sleep(POLL).await;
    }
    end(endpoint.pid)
}

fn endpoint_file() -> Result<PathBuf, String> {
    Paths::from_env()
        .map(|paths| paths.daemon_endpoint_file())
        .map_err(|error| error.to_string())
}

fn connection(endpoint: DaemonEndpoint) -> DaemonConnection {
    DaemonConnection {
        url: endpoint.url,
        token: endpoint.token,
    }
}

/// The endpoint file's daemon, if it accepts connections. A stale file left by a daemon that
/// was killed points at a port nothing listens on.
fn live_endpoint(file: &Path) -> Option<DaemonEndpoint> {
    let endpoint = read_endpoint(file).ok()?;
    let address: SocketAddr = endpoint
        .url
        .strip_prefix("ws://")?
        .split('/')
        .next()?
        .parse()
        .ok()?;
    TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).ok()?;
    Some(endpoint)
}

/// `imperium-core` installed beside the app, if this is an installed build.
fn bundled_daemon() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let daemon = exe.with_file_name(format!("imperium-core{}", std::env::consts::EXE_SUFFIX));
    daemon.is_file().then_some(daemon)
}

fn process(system: &mut sysinfo::System, pid: u32) -> Option<&sysinfo::Process> {
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid)
}

fn alive(pid: u32) -> bool {
    sysinfo::System::new().is_ok_and(|mut system| process(&mut system, pid).is_some())
}

/// Whether process `pid` is running the executable at `daemon`.
fn runs(pid: u32, daemon: &Path) -> bool {
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    let same = |path: &Path| std::fs::canonicalize(path).ok();
    process(&mut system, pid)
        .and_then(|process| process.exe())
        .and_then(same)
        .is_some_and(|exe| Some(exe) == same(daemon))
}

/// Whether process `pid` is the daemon installed beside the app: this install's `imperium-core`,
/// or an `imperiumd` the previous version left running.
fn runs_bundled(pid: u32) -> bool {
    bundled_daemon().is_some_and(|daemon| runs(pid, &daemon)) || runs_legacy(pid)
}

/// Whether process `pid` is a pre-rename `imperiumd` in the app's folder. Compared by name and
/// folder, since an update may already have removed the executable.
fn runs_legacy(pid: u32) -> bool {
    let Ok(mut system) = sysinfo::System::new() else {
        return false;
    };
    let Some(exe) = process(&mut system, pid).and_then(|process| process.exe()) else {
        return false;
    };
    let folder = |path: &Path| {
        path.parent()
            .and_then(|dir| std::fs::canonicalize(dir).ok())
    };
    let named = exe
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(LEGACY_DAEMON));
    named
        && std::env::current_exe()
            .ok()
            .and_then(|app| folder(&app))
            .is_some_and(|app| folder(exe) == Some(app))
}

/// Ends a daemon that did not stop when asked. Only an `imperium-core` (or legacy `imperiumd`)
/// process is ended, in case the endpoint file's process id now belongs to something else.
fn end(pid: u32) -> Result<(), String> {
    let mut system =
        sysinfo::System::new().map_err(|error| format!("cannot read the process list: {error}"))?;
    let Some(process) = process(&mut system, pid) else {
        return Ok(());
    };
    let name = process.name().to_string_lossy();
    if !name.starts_with("imperium-core") && !name.starts_with(LEGACY_DAEMON) {
        return Err(format!("process {pid} is not imperium-core; not ending it"));
    }
    process.kill();
    process.wait();
    Ok(())
}

fn log_file<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path()
        .app_log_dir()
        .ok()
        .map(|dir| dir.join("imperium-core.log"))
}

fn preferences_file<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("daemon.json"))
}

fn preferences<R: Runtime>(app: &AppHandle<R>) -> Preferences {
    preferences_file(app)
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Starts the bundled daemon and waits until it accepts connections.
async fn start_and_wait<R: Runtime>(
    app: &AppHandle<R>,
    control: &DaemonControl,
    daemon: &Path,
    endpoint_file: &Path,
) -> Result<DaemonEndpoint, String> {
    let child = start(app, daemon)?;
    control.adopt(child);
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(POLL).await;
        if let Some(endpoint) = live_endpoint(endpoint_file) {
            return Ok(endpoint);
        }
    }
    Err(format!(
        "imperium-core did not start within {} seconds; see {}",
        START_TIMEOUT.as_secs(),
        log_file(app).map_or_else(|| "its log".into(), |log| log.display().to_string()),
    ))
}

/// Starts the bundled daemon in the background as the app's child; its output goes to the app's
/// log folder. Unless the user keeps the daemon running, it exits when nothing uses it.
fn start<R: Runtime>(app: &AppHandle<R>, daemon: &Path) -> Result<Child, String> {
    let log = log_file(app).and_then(|log| {
        std::fs::create_dir_all(log.parent()?).ok()?;
        File::options().create(true).append(true).open(log).ok()
    });
    let mut command = Command::new(daemon);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    command.stderr(log.map_or_else(Stdio::null, Stdio::from));
    if !preferences(app).keep_running {
        command.arg("--exit-when-idle");
    }
    // Bundled workflow packs and pets live in the resource folder, apart from the binaries.
    if let Ok(resources) = app.path().resource_dir() {
        command.env("IMPERIUM_RESOURCE_DIR", resources);
    }
    // Neither where the units live nor their caps come from this app's environment, whether the
    // daemon is started persistent or on demand.
    imperium_client::launch::withhold_limit_settings(&mut command);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", daemon.display()))
}
