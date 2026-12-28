//! `session.browser_control` and `session.browser_act`: the user takes over the session's
//! browser, drives it, and gives it back; every client hears of it in the session's events. Only
//! the desktop app may: a paired device, a mod's page, a plain token holder (an agent's command
//! on the socket) and any caller of a server are refused before anything is looked at. The
//! import of another browser's cookies (`session.browser_cookie_sources`,
//! `session.browser_cookie_import`) is behind the same gate.

use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response, codes};
use imperium_protocol::methods::{BrowserActResult, BrowserControlResult};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

fn daemon(home: &std::path::Path, browser: bool) -> Arc<DaemonState> {
    daemon_with(home, browser, "")
}

fn daemon_with(home: &std::path::Path, browser: bool, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [web]\nenabled = true\nbrowser = {browser}\nheadless = true\n{extra}"
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, i32> {
    let handled = crate::common::rpc::request(connection, 2, method, params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(90), deferred)
            .await
            .expect("a reply within 90 s"),
        (None, None) => panic!("no reply"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => {
            // The tests compare codes; keep the reason for the failure output.
            eprintln!("{method} failed with {}: {}", error.code, error.message);
            Err(error.code)
        }
    }
}

/// The desktop app's connection: the only one that may take the browser over.
fn connect(state: &Arc<DaemonState>) -> Connection {
    shake(Connection::new(Arc::clone(state)).as_desktop_app_for_tests())
}

fn shake(mut connection: Connection) -> Connection {
    let handshake = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake",
        "params": {"client": {"name": "test", "version": "0"},
                   "protocol": {"major": 0, "minor": 2}}});
    let _ = connection.handle_text(&handshake.to_string());
    connection
}

/// The error a refused call answers with: its code and its data.
async fn refusal(connection: &mut Connection, method: &str, params: Value) -> (i32, Value) {
    let handled = crate::common::rpc::request(connection, 3, method, params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(30), deferred)
            .await
            .expect("a reply within 30 s"),
        (None, None) => panic!("no reply"),
    };
    match response.outcome {
        Outcome::Result(value) => panic!("{method} was answered: {value}"),
        Outcome::Error(error) => (error.code, error.data.unwrap_or(Value::Null)),
    }
}

/// The takeover calls a refused caller might send: take the browser, reload it, navigate it,
/// and read or import another browser's cookies.
fn takeover_calls(session_id: &str) -> [(&'static str, Value); 6] {
    [
        (
            "session.browser_control",
            json!({"session_id": session_id, "user": true}),
        ),
        (
            "session.browser_pane",
            json!({"session_id": session_id, "show": true}),
        ),
        (
            "session.browser_act",
            json!({"session_id": session_id, "action": {"type": "reload"}}),
        ),
        (
            "session.browser_act",
            json!({"session_id": session_id,
                   "action": {"type": "navigate", "url": "https://example.com/"}}),
        ),
        (
            "session.browser_cookie_sources",
            json!({"session_id": session_id, "site": "example.com", "source": "none"}),
        ),
        (
            "session.browser_cookie_import",
            json!({"session_id": session_id, "preview": "0", "site": "example.com",
                   "source": "none", "count": 1}),
        ),
    ]
}

#[tokio::test]
async fn only_the_desktop_app_may_take_the_browser_over_or_drive_it() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), false);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let mut events = session.subscribe();
    // A plain token holder: an agent's `run_command` on the socket, a hook, a plugin's server, a
    // mod's page over loopback TCP. None of them is the installed desktop app.
    let mut plain = shake(Connection::new(Arc::clone(&state)));
    // A paired device, even one whose scopes listed the methods.
    let mut device = shake(Connection::restricted(
        Arc::clone(&state),
        vec![
            "session.browser_control",
            "session.browser_act",
            "session.browser_pane",
            "session.browser_cookie_sources",
            "session.browser_cookie_import",
        ],
    ));
    for connection in [&mut plain, &mut device] {
        for (method, params) in takeover_calls(session.id()) {
            // Refused before the session is looked at: this session has no browser, which the
            // desktop app would be told (`INVALID_PARAMS`, below).
            assert_eq!(
                refusal(connection, method, params).await.0,
                codes::FORBIDDEN,
                "{method}"
            );
        }
        for (method, params) in takeover_calls("nope") {
            assert_eq!(
                refusal(connection, method, params).await.0,
                codes::FORBIDDEN,
                "{method}"
            );
        }
    }
    // Nobody took the browser over.
    let changed = tokio::time::timeout(Duration::from_millis(200), async {
        while let Ok(event) = events.recv().await {
            if matches!(event.event, SessionEvent::BrowserControl { .. }) {
                return true;
            }
        }
        false
    })
    .await;
    assert_ne!(
        changed,
        Ok(true),
        "a refused caller changed who drives the browser"
    );
}

/// On a server (`daemon.server`) nobody takes the browser over, not even the desktop app: both
/// calls answer `-32010` with the feature's name before the caller is looked at.
#[tokio::test]
async fn on_a_server_nobody_takes_the_browser_over() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon_with(home.path(), false, "[daemon]\nserver = true");
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let mut app = connect(&state);
    let mut plain = shake(Connection::new(Arc::clone(&state)));
    for connection in [&mut app, &mut plain] {
        for (method, params) in takeover_calls(session.id()) {
            assert_eq!(
                refusal(connection, method, params).await,
                (
                    codes::UNAVAILABLE_ON_SERVER,
                    json!({"feature": imperium_protocol::jsonrpc::server_features::BROWSER_CONTROL})
                ),
                "{method}"
            );
        }
    }
}

#[tokio::test]
async fn takeover_needs_a_session_with_a_browser() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), false);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let mut connection = connect(&state);
    let take = json!({"session_id": session.id(), "user": true});
    assert_eq!(
        call(&mut connection, "session.browser_control", take).await,
        Err(codes::INVALID_PARAMS)
    );
    let missing = json!({"session_id": "nope", "user": true});
    assert_eq!(
        call(&mut connection, "session.browser_control", missing).await,
        Err(codes::SESSION_NOT_FOUND)
    );
    let act = json!({"session_id": session.id(), "action": {"type": "reload"}});
    assert_eq!(
        call(&mut connection, "session.browser_act", act).await,
        Err(codes::INVALID_PARAMS)
    );
}

/// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
#[tokio::test]
async fn the_user_takes_the_browser_over_drives_it_and_gives_it_back() {
    if imperium_web::browser::browser_for_tests().is_none() {
        eprintln!("no Chrome, Chromium, or Edge found; skipping");
        return;
    }
    // The fixtures are served from loopback, which the browser's proxy otherwise refuses.
    imperium_web::browser::allow_loopback_for_tests();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let mut events = session.subscribe();
    let mut connection = connect(&state);

    // Driving needs the takeover first.
    let act = json!({"session_id": id, "action": {"type": "reload"}});
    assert_eq!(
        call(&mut connection, "session.browser_act", act.clone()).await,
        Err(codes::INVALID_PARAMS)
    );

    let taken = call(
        &mut connection,
        "session.browser_control",
        json!({"session_id": id, "user": true}),
    )
    .await
    .unwrap();
    let taken: BrowserControlResult = serde_json::from_value(taken).unwrap();
    assert!(taken.view.is_some_and(|view| !view.screenshot.is_empty()));

    let app = axum::Router::new().route(
        "/",
        axum::routing::get(|| async {
            axum::response::Html("<html><head><title>Driven</title></head><body>hi</body></html>")
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let page = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    // The pane's frames are the answer to its own call, never an event.
    let show = json!({"session_id": id, "show": true});
    let mut frame = None;
    for _ in 0..50 {
        let shown = call(&mut connection, "session.browser_pane", show.clone())
            .await
            .unwrap();
        frame = shown["frame"].as_str().map(str::to_string);
        if frame.is_some() {
            break;
        }
    }
    assert!(frame.is_some(), "a shown pane gets a frame");
    let hide = json!({"session_id": id, "show": false});
    assert_eq!(
        call(&mut connection, "session.browser_pane", hide).await,
        Ok(json!({}))
    );
    // Only web pages can be opened, not data: or file: URLs.
    let local =
        json!({"session_id": id, "action": {"type": "navigate", "url": "file:///etc/passwd"}});
    assert_eq!(
        call(&mut connection, "session.browser_act", local).await,
        Err(codes::INVALID_PARAMS)
    );
    let navigate = json!({"session_id": id, "action": {"type": "navigate", "url": page}});
    let done = call(&mut connection, "session.browser_act", navigate)
        .await
        .unwrap();
    let done: BrowserActResult = serde_json::from_value(done).unwrap();
    assert_eq!(done.view.title, "Driven");
    assert_eq!(done.view.tab.as_deref(), Some("1"));
    assert_eq!(done.view.tabs.len(), 1);

    // Tabs: the user opens one, switches back, and closes it again.
    let mut act_on = async |action: serde_json::Value| {
        let params = json!({"session_id": id, "action": action});
        call(&mut connection, "session.browser_act", params).await
    };
    let opened = act_on(json!({"type": "new_tab", "url": page}))
        .await
        .unwrap();
    let opened: BrowserActResult = serde_json::from_value(opened).unwrap();
    assert_eq!(opened.view.tab.as_deref(), Some("2"));
    assert_eq!(opened.view.tabs.len(), 2);
    assert!(opened.view.tabs[1].active && !opened.view.tabs[0].active);
    let back = act_on(json!({"type": "switch_tab", "tab": "1"}))
        .await
        .unwrap();
    let back: BrowserActResult = serde_json::from_value(back).unwrap();
    assert_eq!(back.view.tab.as_deref(), Some("1"));
    assert_eq!(
        act_on(json!({"type": "switch_tab", "tab": "9"})).await,
        Err(codes::INVALID_PARAMS)
    );
    let closed = act_on(json!({"type": "close_tab", "tab": "2"}))
        .await
        .unwrap();
    let closed: BrowserActResult = serde_json::from_value(closed).unwrap();
    assert_eq!(closed.view.tabs.len(), 1);
    assert_eq!(
        act_on(json!({"type": "close_tab", "tab": "1"})).await,
        Err(codes::INVALID_PARAMS),
        "the last tab stays"
    );

    let given = call(
        &mut connection,
        "session.browser_control",
        json!({"session_id": id, "user": false}),
    )
    .await
    .unwrap();
    assert_eq!(given, json!({"view": null}));
    assert_eq!(
        call(&mut connection, "session.browser_act", act).await,
        Err(codes::INVALID_PARAMS)
    );

    // Every client saw who drove, and the pages.
    let mut control = Vec::new();
    let mut titles = Vec::new();
    while let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await
    {
        match event.event {
            SessionEvent::BrowserControl { user } => control.push(user),
            SessionEvent::BrowserView { title, .. } => titles.push(title),
            _ => {}
        }
    }
    assert_eq!(control, [true, false]);
    assert_eq!(titles.last().map(String::as_str), Some("Driven"));
}

/// Whether a process with this id exists, as the operating system's own tool reports it.
fn process_exists(pid: u32) -> bool {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("tasklist");
        command.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]);
        command
    } else {
        let mut command = std::process::Command::new("ps");
        command.args(["-p", &pid.to_string(), "-o", "pid="]);
        command
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().expect("could not list the processes");
    let listing = String::from_utf8_lossy(&output.stdout);
    if cfg!(windows) {
        listing.contains(&format!("\"{pid}\""))
    } else {
        listing
            .split_whitespace()
            .any(|word| word == pid.to_string())
    }
}

/// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
#[tokio::test]
async fn stopping_the_daemon_leaves_no_browser_process_behind() {
    if imperium_web::browser::browser_for_tests().is_none() {
        eprintln!("no Chrome, Chromium, or Edge found; skipping");
        return;
    }
    // The fixtures are served from loopback, which the browser's proxy otherwise refuses.
    imperium_web::browser::allow_loopback_for_tests();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let mut connection = connect(&state);
    let taken = call(
        &mut connection,
        "session.browser_control",
        json!({"session_id": id, "user": true}),
    )
    .await
    .unwrap();
    let taken: BrowserControlResult = serde_json::from_value(taken).unwrap();
    assert!(taken.view.is_some_and(|view| !view.screenshot.is_empty()));
    // One process serves the session, and the operating system sees it.
    let pids = state.browser_process_ids();
    assert_eq!(pids.len(), 1, "{pids:?}");
    assert!(process_exists(pids[0]), "the browser is not running");

    // The daemon stops: nothing holds it any more.
    drop(connection);
    drop(session);
    drop(state);
    let mut gone = false;
    for _ in 0..100 {
        if !process_exists(pids[0]) {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gone, "the browser process {} outlived the daemon", pids[0]);
}

/// The value of the one cookie in [`FIREFOX_STORE`].
const COOKIE: &str = "SENTINEL-core-cookie-value-71ab";

/// A Firefox `cookies.sqlite` (schema 12, two pages of 512 bytes) with one cookie, `sid` of
/// `example.com`, that expires in 2100: the bytes that are not zero, as (offset, hex).
const FIREFOX_STORE: [(usize, &str); 6] = [
    (
        0,
        "53514c69746520666f726d617420330002000101004020200000000300000002",
    ),
    (43, "0100000004"),
    (59, "010000000c"),
    (95, "03002e768b0d00000001013e00013e"),
    (
        318,
        "813f01071723230182457461626c656d6f7a5f636f6f6b6965736d6f7a5f636f6f6b69657302435245415445205441424c45206d6f7a5f636f6f6b696573286f726967696e4174747269627574657320544558542c6e616d6520544558542c76616c756520544558542c686f737420544558542c7061746820544558542c65787069727920494e54454745522c697353656375726520494e54454745522c6973487474704f6e6c7920494e54454745522c73616d655369746520494e5445474552290d0000000101c00001c0",
    ),
    (
        960,
        "3e010a0d134b230f0509090873696453454e54494e454c2d636f72652d636f6f6b69652d76616c75652d373161626578616d706c652e636f6d2f0000f48657",
    ),
];

/// A made-up user folder whose one browser profile holds [`FIREFOX_STORE`].
fn firefox_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let root = if cfg!(windows) {
        "AppData/Roaming/Mozilla/Firefox"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/Firefox"
    } else {
        ".mozilla/firefox"
    };
    let root = home.path().join(root);
    std::fs::create_dir_all(root.join("p1")).unwrap();
    std::fs::write(
        root.join("profiles.ini"),
        "[Profile0]\nName=default\nIsRelative=1\nPath=p1\n",
    )
    .unwrap();
    let mut store = vec![0u8; 1024];
    for (offset, hex) in FIREFOX_STORE {
        for (index, pair) in hex.as_bytes().chunks(2).enumerate() {
            let pair = std::str::from_utf8(pair).unwrap();
            store[offset + index] = u8::from_str_radix(pair, 16).unwrap();
        }
    }
    std::fs::write(root.join("p1").join("cookies.sqlite"), store).unwrap();
    home
}

/// Previews the import of `example.com` from the one source profile.
async fn preview(connection: &mut Connection, session_id: &str) -> Value {
    let listed = call(
        connection,
        "session.browser_cookie_sources",
        json!({"session_id": session_id}),
    )
    .await
    .unwrap();
    assert_eq!(listed["sources"][0]["browser"], "Firefox", "{listed}");
    let params = json!({"session_id": session_id, "site": "example.com",
                        "source": listed["sources"][0]["id"]});
    let answer = call(connection, "session.browser_cookie_sources", params)
        .await
        .unwrap();
    assert_eq!(answer["preview"]["count"], 1, "{answer}");
    answer["preview"].clone()
}

/// The import that confirms `preview` in `session_id`.
fn confirmation(session_id: &str, preview: &Value) -> Value {
    json!({"session_id": session_id, "preview": preview["id"], "site": preview["site"],
           "source": preview["source"], "count": preview["count"]})
}

/// Why an import was refused.
async fn import_refusal(connection: &mut Connection, params: Value) -> String {
    let handled =
        crate::common::rpc::request(connection, 4, "session.browser_cookie_import", params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(90), deferred)
            .await
            .expect("a reply within 90 s"),
        (None, None) => panic!("no reply"),
    };
    match response.outcome {
        Outcome::Result(value) => panic!("the import was answered: {value}"),
        Outcome::Error(error) => {
            assert_eq!(error.code, codes::INVALID_PARAMS, "{}", error.message);
            error.message
        }
    }
}

/// No browser starts here: the configured program is an empty file, so an import that passes
/// every check fails where the browser would start, and a refused one never gets that far.
#[tokio::test]
async fn an_import_takes_only_the_sessions_own_fresh_preview() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let source_home = firefox_home();
    let program = home.path().join("not-a-browser");
    std::fs::write(&program, "").unwrap();
    let extra = format!("browser_path = '{}'\n", program.display());
    let state = daemon_with(home.path(), true, &extra);
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let (session, _) = state
            .create_session(&project.path().display().to_string(), None)
            .unwrap();
        state
            .browser_of(session.id())
            .expect("the session has a browser")
            .set_import_home_for_tests(source_home.path());
        sessions.push(session);
    }
    let (first, second) = (sessions[0].id(), sessions[1].id());
    let mut app = connect(&state);
    let not_previewed = "was not previewed";
    let changed = "is not what was previewed";

    // Without a preview, by leaving it out or by naming one nobody made.
    let never = json!({"session_id": first, "site": "example.com", "source": "x", "count": 1});
    import_refusal(&mut app, never.clone()).await;
    let mut invented = never;
    invented["preview"] = json!("00000000000000000000000000000000");
    let why = import_refusal(&mut app, invented).await;
    assert!(why.contains(not_previewed), "{why}");

    // Another session's.
    let theirs = preview(&mut app, first).await;
    let why = import_refusal(&mut app, confirmation(second, &theirs)).await;
    assert!(why.contains(not_previewed), "{why}");

    // A different site, source profile or count; the preview is spent with it.
    for (field, other) in [
        ("site", json!("other.example")),
        ("source", json!("another")),
        ("count", json!(2)),
    ] {
        let shown = preview(&mut app, first).await;
        let mut wrong = confirmation(first, &shown);
        wrong[field] = other;
        let why = import_refusal(&mut app, wrong).await;
        assert!(why.contains(changed), "{field}: {why}");
        let why = import_refusal(&mut app, confirmation(first, &shown)).await;
        assert!(why.contains(not_previewed), "{field}: {why}");
    }

    // Expired.
    let shown = preview(&mut app, first).await;
    state
        .browser_of(first)
        .unwrap()
        .age_import_offer_for_tests(Duration::from_secs(121));
    let why = import_refusal(&mut app, confirmation(first, &shown)).await;
    assert!(why.contains(not_previewed), "{why}");

    // Used: the first confirmation gets as far as starting the browser, the second does not.
    let shown = preview(&mut app, first).await;
    let why = import_refusal(&mut app, confirmation(first, &shown)).await;
    assert!(!why.contains("previewed"), "{why}");
    let why = import_refusal(&mut app, confirmation(first, &shown)).await;
    assert!(why.contains(not_previewed), "{why}");

    assert!(state.browser_process_ids().is_empty());
}

/// Every file under `folder`, but those of `skipped`.
fn files_under(folder: &std::path::Path, skipped: &std::path::Path) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path == skipped {
            continue;
        }
        if path.is_dir() {
            found.extend(files_under(&path, skipped));
        } else if let Ok(bytes) = std::fs::read(&path) {
            found.push(bytes);
        }
    }
    found
}

/// Collects what is logged.
#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
#[tokio::test]
async fn an_imported_cookie_value_is_in_no_answer_record_log_or_export() {
    if imperium_web::browser::browser_for_tests().is_none() {
        eprintln!("no Chrome, Chromium, or Edge found; skipping");
        return;
    }
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let source_home = firefox_home();
    let state = daemon(home.path(), true);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    state
        .browser_of(&id)
        .expect("the session has a browser")
        .set_import_home_for_tests(source_home.path());
    let mut events = session.subscribe();
    let mut app = connect(&state);

    let shown = preview(&mut app, &id).await;
    let done = call(
        &mut app,
        "session.browser_cookie_import",
        confirmation(&id, &shown),
    )
    .await
    .unwrap();
    assert_eq!(
        (&done["imported"], &done["site"]),
        (&json!(1), &json!("example.com")),
        "{done}"
    );
    let notice = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let SessionEvent::Notice { message } = events.recv().await.unwrap().event
                && message.contains("example.com")
            {
                break message;
            }
        }
    })
    .await
    .expect("the session hears of the import");
    // The cookie is in the session's browser.
    let taken = call(
        &mut app,
        "session.browser_control",
        json!({"session_id": id, "user": true}),
    )
    .await
    .unwrap();
    assert_eq!(taken["view"]["cookie_sites"], json!(["example.com"]));
    let export = call(
        &mut app,
        "session.export",
        json!({"session_id": id, "format": "json"}),
    )
    .await
    .unwrap();

    for text in [
        &shown.to_string(),
        &done.to_string(),
        &notice,
        &taken.to_string(),
        &export.to_string(),
    ] {
        assert!(!text.contains(COOKIE), "{text}");
    }
    let logged = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    assert!(
        logged.contains("cookies imported"),
        "the log was not captured"
    );
    assert!(!logged.contains(COOKIE), "the value was logged");
    // Everything the daemon wrote, but the browser's own profile, which holds the cookie.
    let browser_data = imperium_config::Paths::under(home.path()).browser_profile_dir();
    for bytes in files_under(home.path(), &browser_data) {
        assert!(
            !bytes
                .windows(COOKIE.len())
                .any(|part| part == COOKIE.as_bytes()),
            "a file holds the value"
        );
    }
}
