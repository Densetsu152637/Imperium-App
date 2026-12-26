//! *Reveal in folder* for the Files panel (docs/07-desktop-ui.md#files-panel-implemented): the
//! system file manager shows a file of the session selected in its folder.
//!
//! The webview names only a session, a root index and a path under that root; it never names a
//! path on disk. The app works the path out itself and refuses before anything is shown:
//!
//! 1. the command is callable only from the app's own windows holding the app's own page (the
//!    access control list in `build.rs` and `capabilities/default.json`, and [`own_page`]), and
//!    not while the app's environment holds a loader override (`Guard`);
//! 2. the path must be relative, with `/` between plain names: no `..`, `.`, empty part, drive or
//!    stream (Windows), or control character;
//! 3. the app asks the daemon on its own local socket for the session's roots (`files.roots`); a
//!    root index the daemon did not return is refused;
//! 4. the path is joined to that root and resolved on disk: a file that is missing, or that a link
//!    takes outside the root, is refused;
//! 5. the daemon must place the resolved path in the same root (`files.locate`), so only a path
//!    the daemon itself judges inside the session's folders is shown.
//!
//! Then the opener shows that resolved path, the one that was checked (not the joined one, so a
//! folder swapped for a link after the check changes nothing). No file is ever handed to an opener as the thing to open, and no
//! command line goes through a shell:
//!
//! - Windows: `SHOpenFolderAndSelectItems` (`imperium_ipc::reveal`), else `explorer.exe` with the
//!   one argument `/select,"<path>"` (a path holding `"` is refused, which Windows names cannot);
//! - macOS: `/usr/bin/open -R <path>`, which selects the file in Finder;
//! - Linux: the `org.freedesktop.FileManager1.ShowItems` D-Bus call (sent with `dbus-send`, each
//!   value its own argument), else the parent folder only, with `xdg-open <folder>`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use imperium_protocol::methods::{
    FileRoot, FilesLocate, FilesLocateParams, FilesLocateResult, FilesRoots, FilesRootsParams,
};
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, ask, connect, own_window};
use crate::runtime_call::attached_daemon_is_local;

/// How long each daemon call may take.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The longest relative path accepted.
const MAX_PATH: usize = 4096;

/// The daemon calls the check needs; the app's own connection, or a test's fake.
pub(crate) trait Daemon {
    async fn roots(&mut self, session: &str) -> Result<Vec<FileRoot>, String>;
    async fn locate(&mut self, session: &str, path: &str) -> Result<FilesLocateResult, String>;
}

/// What shows a file in the system file manager. Only one way is used on each system; a test
/// records which was called and with what.
pub(crate) trait Opener {
    /// Shows the folder holding `file` with `file` selected (Windows, macOS).
    fn select(&self, file: &Path) -> Result<(), String>;
    /// The FileManager1 `ShowItems` call with the file's URI (Linux).
    fn show_items(&self, uri: &str) -> Result<(), String>;
    /// Opens a folder, never a file (the Linux fallback, with the file's parent).
    fn open_folder(&self, folder: &Path) -> Result<(), String>;
}

/// Whether `url` is the app's own page: the app's protocol, or the dev server's in a debug build.
fn own_origin(url: &tauri::Url) -> bool {
    let address = (url.scheme(), url.host_str(), url.port());
    matches!(
        address,
        ("tauri", Some("localhost"), None) | ("http" | "https", Some("tauri.localhost"), None)
    ) || (cfg!(debug_assertions) && matches!(address, ("http", Some("localhost"), Some(1420))))
}

/// `Ok` when the window holds the app's own page (by the address Tauri recorded) and any `Origin`
/// the request carries is that page's: a mod's page, which the access control list treats as
/// local to the window holding it, is refused here.
fn own_page(
    window_url: Option<&tauri::Url>,
    headers: &tauri::http::HeaderMap,
) -> Result<(), String> {
    let refused = || Err("Reveal in folder is used only from the app's own pages".to_string());
    let Some(page) = window_url.filter(|url| own_origin(url)) else {
        return refused();
    };
    let Some(origin) = headers.get("origin") else {
        return Ok(());
    };
    match origin
        .to_str()
        .ok()
        .and_then(|text| text.parse::<tauri::Url>().ok())
    {
        Some(origin)
            if origin.scheme() == page.scheme()
                && origin.host_str() == page.host_str()
                && origin.port() == page.port() =>
        {
            Ok(())
        }
        _ => refused(),
    }
}

/// The plain names of a relative path, or why it is refused.
fn relative_parts(path: &str) -> Result<Vec<&str>, String> {
    if path.is_empty() {
        return Err("name a file inside the folder".into());
    }
    if path.len() > MAX_PATH || path.chars().any(char::is_control) {
        return Err("the path is too long or holds a control character".into());
    }
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." {
            return Err("the path must name a file inside the folder, without `..`".into());
        }
        if cfg!(windows) && part.contains(['\\', ':']) {
            return Err("the path must use `/` between names, with no drive or stream".into());
        }
    }
    Ok(parts)
}

/// The file on disk that `path` under the session's root `root` names, after every check of the
/// module's list (steps 2 to 5). Nothing is shown here.
pub(crate) async fn resolve<D: Daemon>(
    daemon: &mut D,
    session: &str,
    root: u32,
    path: &str,
) -> Result<PathBuf, String> {
    let parts = relative_parts(path)?;
    let roots = daemon.roots(session).await?;
    let Some(base) = roots.iter().find(|candidate| candidate.index == root) else {
        return Err("this session has no such folder".into());
    };
    let base_path = Path::new(&base.path);
    if !base_path.is_absolute() {
        return Err("the session's folder is not an absolute path".into());
    }
    let mut joined = base_path.to_path_buf();
    joined.extend(&parts);
    let real_root = std::fs::canonicalize(base_path)
        .map_err(|error| format!("the session's folder cannot be read: {error}"))?;
    let real =
        std::fs::canonicalize(&joined).map_err(|_| "the file is no longer there".to_string())?;
    if !real.starts_with(&real_root) {
        return Err("the path leads outside the session's folder".into());
    }
    // From here on only the path that was checked is used: a folder swapped for a link after the
    // check cannot send the daemon or the opener somewhere else.
    let real = plain_path(real);
    let Some(text) = real.to_str() else {
        return Err("the path is not Unicode".into());
    };
    let located = daemon.locate(session, text).await.map_err(|error| {
        format!("imperium-core does not place the file in the session's folders: {error}")
    })?;
    if located.root != root {
        return Err("imperium-core places the file in another folder of the session".into());
    }
    Ok(real)
}

/// A canonical path as the file manager takes it: on Windows without the `\\?\` prefix that
/// `canonicalize` adds (`\\?\UNC\server\share` becomes `\\server\share`), which Explorer does not
/// read.
fn plain_path(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    match path.to_str() {
        Some(text) if text.starts_with(r"\\?\UNC\") => PathBuf::from(format!(r"\\{}", &text[8..])),
        Some(text) if text.starts_with(r"\\?\") => PathBuf::from(&text[4..]),
        _ => path,
    }
}

/// `path` as a `file://` URI, every byte but unreserved ones and `/` percent-encoded (so a comma,
/// which `dbus-send` reads as an array separator, cannot split it).
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// Shows `file`, which [`resolve`] accepted, with the system's one way.
pub(crate) fn reveal_with(opener: &impl Opener, file: &Path) -> Result<(), String> {
    if cfg!(target_os = "linux") {
        let Some(folder) = file.parent() else {
            return Err("the file has no folder".into());
        };
        opener
            .show_items(&file_uri(file))
            .or_else(|_| opener.open_folder(folder))
    } else {
        opener.select(file)
    }
}

/// The `explorer.exe` fallback: one raw argument, `/select,"<path>"`, read by Explorer itself (no
/// shell). A path holding `"` is refused.
#[cfg(windows)]
fn explorer_command(file: &Path) -> Result<std::process::Command, String> {
    use std::os::windows::process::CommandExt;

    let Some(text) = file.to_str() else {
        return Err("the path is not Unicode".into());
    };
    if text.contains('"') {
        return Err("the path holds a quotation mark".into());
    }
    let system =
        std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let mut command = std::process::Command::new(system.join("explorer.exe"));
    command.raw_arg(format!("/select,\"{text}\""));
    Ok(command)
}

/// The system's file manager.
struct System;

/// Waits for `command` and says whether it worked.
fn run(mut command: std::process::Command, what: &str) -> Result<(), String> {
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{what} failed ({status})")),
        Err(error) => Err(format!("{what} could not start: {error}")),
    }
}

impl Opener for System {
    fn select(&self, file: &Path) -> Result<(), String> {
        #[cfg(windows)]
        {
            if imperium_ipc::reveal(file).is_ok() {
                return Ok(());
            }
            // Explorer exits with 1 even when it worked, so only its start is checked.
            return explorer_command(file)?
                .spawn()
                .map(drop)
                .map_err(|error| format!("File Explorer could not start: {error}"));
        }
        #[cfg(target_os = "macos")]
        {
            let mut command = std::process::Command::new("/usr/bin/open");
            command.arg("-R").arg(file);
            return run(command, "Finder");
        }
        #[allow(unreachable_code)]
        Err(format!(
            "selecting {} is not done on this system",
            file.display()
        ))
    }

    fn show_items(&self, uri: &str) -> Result<(), String> {
        let mut command = std::process::Command::new("dbus-send");
        command.args([
            "--session",
            "--print-reply",
            "--reply-timeout=5000",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
        ]);
        command.arg(format!("array:string:{uri}")).arg("string:");
        command.stdout(std::process::Stdio::null());
        command.stderr(std::process::Stdio::null());
        run(command, "the file manager's ShowItems call")
    }

    fn open_folder(&self, folder: &Path) -> Result<(), String> {
        if !folder.is_dir() {
            return Err("only a folder is opened".into());
        }
        let mut command = std::process::Command::new("xdg-open");
        command.arg(folder);
        run(command, "opening the folder")
    }
}

/// The app's own connection to the daemon, on its local socket.
struct Live(imperium_client::Client);

impl Daemon for Live {
    async fn roots(&mut self, session: &str) -> Result<Vec<FileRoot>, String> {
        let params = FilesRootsParams {
            session_id: session.to_string(),
        };
        Ok(ask::<FilesRoots>(&mut self.0, params, TIMEOUT).await?.roots)
    }

    async fn locate(&mut self, session: &str, path: &str) -> Result<FilesLocateResult, String> {
        let params = FilesLocateParams {
            session_id: session.to_string(),
            path: path.to_string(),
        };
        ask::<FilesLocate>(&mut self.0, params, TIMEOUT).await
    }
}

/// Whether `session` is a plain-text session id: 1 to 256 characters, none a control character.
fn plain_id(session: &str) -> bool {
    !session.is_empty() && session.chars().count() <= 256 && !session.chars().any(char::is_control)
}

/// Shows a file of a session selected in its folder in the system file manager. The webview names
/// the session, a root index from `files.roots` and a path under that root.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // What the window sends, plus the window, request, app and guard.
pub async fn reveal_file<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    session_id: String,
    root: u32,
    path: String,
    daemon: String,
) -> Result<(), String> {
    if !own_window(window.label()) {
        return Err("Reveal in folder is used only from the app's own windows".into());
    }
    own_page(window.url().ok().as_ref(), request.headers())?;
    if let Some(variable) = guard.refused() {
        return Err(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it."
        ));
    }
    if !plain_id(&session_id) {
        return Err("the session id must be 1 to 256 characters of plain text".into());
    }
    relative_parts(&path)?;
    attached_daemon_is_local(&window, &daemon)?;
    let mut live = Live(connect(app.package_info().version.to_string()).await?);
    let file = resolve(&mut live, &session_id, root, &path).await?;
    tokio::task::spawn_blocking(move || reveal_with(&System, &file))
        .await
        .map_err(|error| format!("Reveal in folder stopped: {error}"))?
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use imperium_protocol::methods::FileRootKind;
    use serde_json::{Value, json};
    use tauri::test::{INVOKE_KEY, mock_builder};
    use tauri::webview::InvokeRequest;

    use super::*;

    /// A folder under the system's temporary folder, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "imperium-reveal-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(path.join("root/src")).unwrap();
            std::fs::create_dir_all(path.join("outside")).unwrap();
            std::fs::write(path.join("root/src/main.rs"), "fn main() {}").unwrap();
            std::fs::write(path.join("outside/secret.txt"), "x").unwrap();
            Self(path)
        }

        fn root(&self) -> FileRoot {
            FileRoot {
                index: 0,
                label: "root".into(),
                path: self.0.join("root").to_str().unwrap().to_string(),
                kind: FileRootKind::Folder,
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The daemon's answers: its roots, and whether it places a path in root 0.
    struct Fake {
        roots: Vec<FileRoot>,
        places: bool,
        located: Vec<String>,
    }

    impl Daemon for Fake {
        async fn roots(&mut self, _session: &str) -> Result<Vec<FileRoot>, String> {
            Ok(self.roots.clone())
        }

        async fn locate(
            &mut self,
            _session: &str,
            path: &str,
        ) -> Result<FilesLocateResult, String> {
            self.located.push(path.to_string());
            if self.places {
                Ok(FilesLocateResult {
                    root: 0,
                    path: String::new(),
                })
            } else {
                Err("the path is outside the session's folders".into())
            }
        }
    }

    /// Records each call; `ShowItems` fails when `no_dbus`.
    #[derive(Default)]
    struct Recording {
        calls: RefCell<Vec<(&'static str, String)>>,
        no_dbus: bool,
    }

    impl Opener for Recording {
        fn select(&self, file: &Path) -> Result<(), String> {
            self.calls
                .borrow_mut()
                .push(("select", file.display().to_string()));
            Ok(())
        }

        fn show_items(&self, uri: &str) -> Result<(), String> {
            self.calls
                .borrow_mut()
                .push(("show_items", uri.to_string()));
            if self.no_dbus {
                Err("no FileManager1".into())
            } else {
                Ok(())
            }
        }

        fn open_folder(&self, folder: &Path) -> Result<(), String> {
            assert!(folder.is_dir(), "only a folder is ever opened");
            self.calls
                .borrow_mut()
                .push(("open_folder", folder.display().to_string()));
            Ok(())
        }
    }

    /// The whole check and then the opener, as the command runs them.
    async fn reveal(
        fake: &mut Fake,
        opener: &Recording,
        root: u32,
        path: &str,
    ) -> Result<(), String> {
        let file = resolve(fake, "s1", root, path).await?;
        reveal_with(opener, &file)
    }

    fn fake(scratch: &Scratch) -> Fake {
        Fake {
            roots: vec![scratch.root()],
            places: true,
            located: Vec::new(),
        }
    }

    #[test]
    fn relative_paths_are_plain_names() {
        assert_eq!(relative_parts("src/main.rs").unwrap(), ["src", "main.rs"]);
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "src/../../x",
            "a//b",
            "./a",
            "a/.",
            "a\u{0}b",
            "a\nb",
        ] {
            assert!(relative_parts(bad).is_err(), "{bad:?}");
        }
        assert!(relative_parts(&"a".repeat(MAX_PATH + 1)).is_err());
        if cfg!(windows) {
            for bad in ["C:/x", "a\\..\\..\\x", "file.txt:stream"] {
                assert!(relative_parts(bad).is_err(), "{bad:?}");
            }
        }
    }

    #[tokio::test]
    async fn outside_paths_dot_dot_and_unknown_roots_are_refused_before_the_opener() {
        let scratch = Scratch::new();
        let opener = Recording::default();
        let mut daemon = fake(&scratch);
        assert!(
            reveal(&mut daemon, &opener, 0, "../outside/secret.txt")
                .await
                .is_err()
        );
        assert!(
            reveal(&mut daemon, &opener, 0, "src/../../outside/secret.txt")
                .await
                .is_err()
        );
        let absolute = scratch
            .0
            .join("outside/secret.txt")
            .to_str()
            .unwrap()
            .replace('\\', "/");
        assert!(reveal(&mut daemon, &opener, 0, &absolute).await.is_err());
        let unknown = reveal(&mut daemon, &opener, 3, "src/main.rs")
            .await
            .unwrap_err();
        assert!(unknown.contains("no such folder"), "{unknown}");
        assert!(
            reveal(&mut daemon, &opener, 0, "src/missing.rs")
                .await
                .is_err()
        );
        // A path the daemon does not place in the session's folders is refused too.
        let mut doubting = Fake {
            places: false,
            ..fake(&scratch)
        };
        let refused = reveal(&mut doubting, &opener, 0, "src/main.rs")
            .await
            .unwrap_err();
        assert!(refused.contains("does not place"), "{refused}");
        assert!(
            opener.calls.borrow().is_empty(),
            "{:?}",
            opener.calls.borrow()
        );
        // None of the refused paths reached the daemon's locate but the one it refused.
        assert_eq!(daemon.located.len(), 0);
        assert_eq!(doubting.located.len(), 1);
    }

    #[tokio::test]
    async fn a_link_that_leaves_the_root_is_refused_before_the_opener() {
        let scratch = Scratch::new();
        let target = scratch.0.join("outside");
        let link = scratch.0.join("root/escape");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&target, &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&target, &link);
        if made.is_err() {
            // Windows without the privilege to make links: the junction test covers it.
            return;
        }
        let opener = Recording::default();
        let mut daemon = fake(&scratch);
        let refused = reveal(&mut daemon, &opener, 0, "escape/secret.txt")
            .await
            .unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
        assert!(opener.calls.borrow().is_empty());
        assert!(daemon.located.is_empty());
    }

    /// A directory junction needs no privilege, so the escape is checked on every Windows machine.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_junction_that_leaves_the_root_is_refused_before_the_opener() {
        let scratch = Scratch::new();
        let target = scratch.0.join("outside");
        let link = scratch.0.join("root").join("escape");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(link.join("secret.txt").exists());
        let opener = Recording::default();
        let mut daemon = fake(&scratch);
        let refused = reveal(&mut daemon, &opener, 0, "escape/secret.txt")
            .await
            .unwrap_err();
        assert!(refused.contains("outside"), "{refused}");
        assert!(opener.calls.borrow().is_empty());
        assert!(daemon.located.is_empty());
    }

    #[test]
    fn the_checked_path_loses_only_the_verbatim_prefix() {
        let plain = |text: &str| plain_path(PathBuf::from(text)).display().to_string();
        if cfg!(windows) {
            assert_eq!(plain(r"\\?\C:\Work\a.txt"), r"C:\Work\a.txt");
            assert_eq!(
                plain(r"\\?\UNC\server\share\a.txt"),
                r"\\server\share\a.txt"
            );
            assert_eq!(plain(r"C:\Work\a.txt"), r"C:\Work\a.txt");
        } else {
            assert_eq!(plain("/work/a.txt"), "/work/a.txt");
        }
    }

    #[tokio::test]
    async fn an_accepted_file_is_shown_selected_and_never_opened() {
        let scratch = Scratch::new();
        let opener = Recording::default();
        let mut daemon = fake(&scratch);
        reveal(&mut daemon, &opener, 0, "src/main.rs")
            .await
            .unwrap();
        // The path that was checked: resolved, and on Windows without the `\\?\` prefix.
        let file = plain_path(
            std::fs::canonicalize(scratch.0.join("root").join("src").join("main.rs")).unwrap(),
        );
        assert!(!file.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(daemon.located, [file.to_str().unwrap()]);
        let calls = opener.calls.borrow();
        if cfg!(target_os = "linux") {
            assert_eq!(calls.as_slice(), [("show_items", file_uri(&file))]);
        } else {
            assert_eq!(calls.as_slice(), [("select", file.display().to_string())]);
        }
        assert!(calls.iter().all(|(kind, _)| *kind != "open_folder"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn without_file_manager1_linux_opens_the_parent_folder_only() {
        let scratch = Scratch::new();
        let opener = Recording {
            no_dbus: true,
            ..Recording::default()
        };
        reveal(&mut fake(&scratch), &opener, 0, "src/main.rs")
            .await
            .unwrap();
        let folder = std::fs::canonicalize(scratch.0.join("root/src")).unwrap();
        let calls = opener.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1], ("open_folder", folder.display().to_string()));
    }

    #[test]
    fn a_file_uri_cannot_be_split_or_escape() {
        assert_eq!(
            file_uri(Path::new("/w/a, b/c d.txt")),
            "file:///w/a%2C%20b/c%20d.txt"
        );
        assert_eq!(file_uri(Path::new("/w/\u{e9}")), "file:///w/%C3%A9");
    }

    #[cfg(windows)]
    #[test]
    fn the_explorer_fallback_is_exactly_select_and_the_quoted_path() {
        let file = Path::new(r"C:\Work Space\a, b\file name.txt");
        let command = explorer_command(file).unwrap();
        let arguments: Vec<_> = command.get_args().collect();
        assert_eq!(arguments, [r#"/select,"C:\Work Space\a, b\file name.txt""#]);
        assert!(
            command
                .get_program()
                .to_string_lossy()
                .ends_with("explorer.exe")
        );
        assert!(explorer_command(Path::new(r#"C:\a"b.txt"#)).is_err());
    }

    // The access control test: the real capability files, with the command registered the way
    // `main.rs` does.

    fn own_origin_text() -> &'static str {
        if cfg!(windows) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        }
    }

    fn request(origin: &str) -> InvokeRequest {
        let mut headers = tauri::http::HeaderMap::new();
        headers.insert("origin", origin.parse().unwrap());
        InvokeRequest {
            cmd: "reveal_file".into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: origin.parse().unwrap(),
            body: tauri::ipc::InvokeBody::Json(arguments()),
            headers,
            invoke_key: INVOKE_KEY.to_string(),
        }
    }

    fn arguments() -> Value {
        json!({"sessionId": "s1", "root": 0, "path": "src/main.rs", "daemon": "ws://127.0.0.1:1/"})
    }

    #[test]
    fn reveal_file_is_reachable_only_from_the_apps_own_page_in_its_own_windows() {
        let app = mock_builder()
            .manage(Guard::from_names([]))
            .invoke_handler(tauri::generate_handler![reveal_file])
            .build(crate::context())
            .expect("the app builds with the real capability files");
        let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let frame = tauri::WebviewWindowBuilder::new(&app, "mod-frame", Default::default())
            .build()
            .unwrap();
        for origin in [
            "about:blank",
            "data:text/html,frame",
            "imperium-mod://frame/index.html",
            "http://imperium-mod.localhost/index.html",
            "http://localhost:3000",
            "https://example.com",
        ] {
            let error = tauri::test::get_ipc_response(&main, request(origin)).expect_err(origin);
            let text = error.to_string();
            assert!(
                text.contains("not allowed") || text.contains("app's own pages"),
                "{origin}: {text}"
            );
        }
        let error =
            tauri::test::get_ipc_response(&frame, request(own_origin_text())).expect_err("frame");
        assert!(error.to_string().contains("not allowed"), "{error}");
        // From the app's own page in `main` the access control list lets it through; it is then
        // refused for its own reasons (no local daemon here), never as not allowed.
        let page = main.url().unwrap().origin().ascii_serialization();
        if let Err(error) = tauri::test::get_ipc_response(&main, request(page.as_str())) {
            assert!(!error.to_string().contains("not allowed"), "{error}");
        }
    }

    #[test]
    fn the_command_is_listed_everywhere() {
        let main = include_str!("main.rs");
        let build = include_str!("../build.rs");
        let capability: Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        assert!(main.contains("reveal::reveal_file,"));
        assert!(build.contains("\"reveal_file\""));
        let permissions = capability["permissions"].as_array().unwrap();
        assert!(
            permissions
                .iter()
                .any(|permission| permission == "allow-reveal-file")
        );
        // No general shell or opener permission is granted for it.
        assert!(
            permissions
                .iter()
                .filter_map(Value::as_str)
                .all(|permission| !permission.starts_with("shell:")
                    && !permission.starts_with("opener:"))
        );
    }
}
