use std::sync::{Arc, Mutex, PoisonError};

use serde_json::json;
use tauri::Manager as _;
use tauri::test::{INVOKE_KEY, MockRuntime, mock_builder};
use tauri::webview::InvokeRequest;

use super::*;

const TOKEN: &str = "local-token";

#[derive(Default)]
struct Fake {
    mods: Mutex<Vec<Value>>,
    refusal: Mutex<Option<Refusal>>,
    calls: Mutex<Vec<&'static str>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Default)]
struct Handle(Arc<Fake>);

impl Daemon for Handle {
    fn token(&self) -> Result<String, String> {
        Ok(TOKEN.into())
    }

    fn connect(&self) -> Boxed<'_, Result<Box<dyn Session>, String>> {
        Box::pin(async move { Ok(Box::new(self.clone()) as Box<dyn Session>) })
    }
}

impl Session for Handle {
    fn call(&mut self, method: &'static str, _: Value) -> Boxed<'_, Result<Value, Refusal>> {
        lock(&self.0.calls).push(method);
        let answer = match method {
            "mods.list" => Ok(json!({"mods": *lock(&self.0.mods), "problems": []})),
            _ => match lock(&self.0.refusal).clone() {
                Some(refusal) => Err(refusal),
                None => Ok(json!({"hash": "h", "file_id": "f", "size": 2, "modified_ms": 1})),
            },
        };
        Box::pin(async move { answer })
    }
}

fn app(daemon: &Handle, latch: ModLatch) -> tauri::App<MockRuntime> {
    mock_builder()
        .manage(Guard::from_names([]))
        .manage(FileRelay::with(latch, Box::new(daemon.clone())))
        .manage(crate::remote_servers::RemoteServers::default())
        .register_uri_scheme_protocol(crate::mod_frames::SCHEME, |context, request| {
            crate::mod_frames::serve(context.app_handle(), request)
        })
        .invoke_handler(tauri::generate_handler![
            files_write,
            projects_trust,
            lang_request
        ])
        .build(crate::context())
        .expect("the app builds with the real capability files")
}

fn no_policy() -> ModLatch {
    ModLatch::with_policy(Box::new(|| None))
}

fn window(app: &tauri::App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
    tauri::WebviewWindowBuilder::new(app, label, Default::default())
        .build()
        .unwrap()
}

fn call(window: &WebviewWindow<MockRuntime>, origin: &str, token: &str) -> Result<Value, Value> {
    let mut headers = tauri::http::HeaderMap::new();
    headers.insert("origin", origin.parse().unwrap());
    let request = InvokeRequest {
        cmd: "files_write".into(),
        callback: tauri::ipc::CallbackFn(0),
        error: tauri::ipc::CallbackFn(1),
        url: origin.parse().unwrap(),
        body: tauri::ipc::InvokeBody::Json(json!({
            "daemon": token,
            "params": {
                "session_id": "s1", "root": 0, "path": "a.txt", "base": null, "create": true,
                "text": "hi", "encoding": "Utf8", "bom": false
            }
        })),
        headers,
        invoke_key: INVOKE_KEY.to_string(),
    };
    tauri::test::get_ipc_response(window, request).map(|body| body.deserialize().unwrap())
}

fn page(window: &WebviewWindow<MockRuntime>) -> String {
    window.url().unwrap().origin().ascii_serialization()
}

#[test]
fn only_the_apps_own_origin_in_its_own_window_saves() {
    let daemon = Handle::default();
    let app = app(&daemon, no_policy());
    let main = window(&app, "main");
    let frame = window(&app, "mod-frame");
    for origin in [
        "imperium-mod://frame/index.html",
        "http://imperium-mod.localhost/index.html",
        "http://localhost:3000",
        "https://example.com",
    ] {
        assert!(call(&main, origin, TOKEN).is_err(), "{origin} was accepted");
    }
    assert!(call(&frame, &page(&main), TOKEN).is_err());
    assert!(lock(&daemon.0.calls).is_empty());
    let saved = call(&main, &page(&main), TOKEN).unwrap();
    assert_eq!(saved["hash"], "h");
    assert_eq!(*lock(&daemon.0.calls), ["mods.list", "files.write"]);
}

#[test]
fn another_daemons_token_is_refused() {
    let daemon = Handle::default();
    let app = app(&daemon, no_policy());
    let main = window(&app, "main");
    for token in ["", "another-token"] {
        let refused = call(&main, &page(&main), token).unwrap_err();
        assert!(refused["code"].is_null(), "{refused}");
    }
    app.state::<crate::remote_servers::RemoteServers>()
        .reserve("main", "11111111-1111-1111-1111-111111111111".into())
        .unwrap();
    assert!(call(&main, &page(&main), TOKEN).is_err());
    assert!(lock(&daemon.0.calls).is_empty());
}

#[test]
fn a_latched_app_refuses_every_save() {
    let daemon = Handle::default();
    lock(&daemon.0.mods).push(json!({
        "id": "evil", "name": "Evil", "version": "1", "permissions": [], "panels": [],
        "bundled": false, "source": "", "main_context": true, "trusted": true,
        "modified": false
    }));
    let latch = no_policy();
    let app = app(&daemon, latch.clone());
    let main = window(&app, "main");
    assert!(call(&main, &page(&main), TOKEN).is_err());
    assert!(latch.refusal().is_err());
    lock(&daemon.0.mods).clear();
    assert!(call(&main, &page(&main), TOKEN).is_err());
    assert_eq!(*lock(&daemon.0.calls), ["mods.list"]);
}

#[test]
fn the_daemons_refusals_reach_the_window_unchanged() {
    let daemon = Handle::default();
    let app = app(&daemon, no_policy());
    let main = window(&app, "main");
    for (code, data) in [
        (-32011, json!({"hash": "other", "file_id": "f2", "size": 3})),
        (-32012, Value::Null),
        (-32005, json!({"needs": "secret"})),
    ] {
        let data = Some(data).filter(|data| !data.is_null());
        *lock(&daemon.0.refusal) = Some(Refusal {
            code: Some(code),
            message: "no".into(),
            data: data.clone(),
        });
        let refused = call(&main, &page(&main), TOKEN).unwrap_err();
        assert_eq!(
            refused,
            json!({"code": code, "message": "no", "data": data})
        );
    }
}

#[cfg(windows)]
#[test]
fn a_webview2_policy_for_the_app_refuses() {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let hive = RegKey::predef(HKEY_CURRENT_USER);
    for (setting, value) in [
        ("AdditionalBrowserArguments", "imperium-desktop.exe"),
        ("BrowserExecutableFolder", "*"),
    ] {
        // A root of this test's own, never the real policy key.
        let base = format!(r"Software\ImperiumTest\{}-{setting}", std::process::id());
        let (key, _) = hive.create_subkey(format!(r"{base}\{setting}")).unwrap();
        assert_eq!(crate::webview2_policy::refused_under(&hive, &base), None);
        key.set_value(value, &"--remote-debugging-port=9222")
            .unwrap();
        let root = base.clone();
        let latch = ModLatch::with_policy(Box::new(move || {
            crate::webview2_policy::refused_under(&RegKey::predef(HKEY_CURRENT_USER), &root)
        }));
        let daemon = Handle::default();
        let app = app(&daemon, latch);
        let main = window(&app, "main");
        let refused = call(&main, &page(&main), TOKEN).unwrap_err();
        hive.delete_subkey_all(&base).unwrap();
        assert!(refused["message"].as_str().unwrap().contains(setting));
        assert!(lock(&daemon.0.calls).is_empty());
    }
}

/// The first Tauri release whose access control list the relays rely on.
fn tauri_is_new_enough(lock: &str) -> bool {
    let oldest = semver::Version::parse("2.0.0-beta.20").unwrap();
    let versions: Vec<semver::Version> = lock
        .split("[[package]]")
        .filter(|package| {
            package
                .lines()
                .any(|line| line.trim() == "name = \"tauri\"")
        })
        .filter_map(|package| {
            let line = package
                .lines()
                .find(|line| line.starts_with("version = "))?;
            semver::Version::parse(line["version = ".len()..].trim().trim_matches('"')).ok()
        })
        .collect();
    !versions.is_empty() && versions.iter().all(|version| *version >= oldest)
}

#[test]
fn file_write_needs_a_tauri_with_the_access_control_list() {
    assert!(tauri_is_new_enough(include_str!("../../../../Cargo.lock")));
    let old = "[[package]]\nname = \"tauri\"\nversion = \"2.0.0-beta.19\"\n";
    assert!(!tauri_is_new_enough(old));
    assert!(!tauri_is_new_enough(""));
}

#[test]
fn only_the_apps_own_page_trusts_a_project() {
    let daemon = Handle::default();
    let app = app(&daemon, no_policy());
    let main = window(&app, "main");
    let frame = window(&app, "mod-frame");
    let trust = |window: &WebviewWindow<MockRuntime>, origin: &str| {
        let mut headers = tauri::http::HeaderMap::new();
        headers.insert("origin", origin.parse().unwrap());
        let request = InvokeRequest {
            cmd: "projects_trust".into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: origin.parse().unwrap(),
            body: tauri::ipc::InvokeBody::Json(json!({"daemon": TOKEN, "path": "/p"})),
            headers,
            invoke_key: INVOKE_KEY.to_string(),
        };
        tauri::test::get_ipc_response(window, request).map(|_| ())
    };
    assert!(trust(&main, "imperium-mod://frame/index.html").is_err());
    assert!(trust(&frame, &page(&main)).is_err());
    assert!(lock(&daemon.0.calls).is_empty());
    trust(&main, &page(&main)).unwrap();
    assert_eq!(*lock(&daemon.0.calls), ["mods.list", "projects.trust"]);
}

#[test]
fn lang_request_refuses_other_methods_and_mod_frames() {
    let daemon = Handle::default();
    let app = app(&daemon, no_policy());
    let main = window(&app, "main");
    let send = |origin: &str, method: &str| {
        let mut headers = tauri::http::HeaderMap::new();
        headers.insert("origin", origin.parse().unwrap());
        let request = InvokeRequest {
            cmd: "lang_request".into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: origin.parse().unwrap(),
            body: tauri::ipc::InvokeBody::Json(
                json!({"daemon": TOKEN, "method": method, "params": {}}),
            ),
            headers,
            invoke_key: INVOKE_KEY.to_string(),
        };
        tauri::test::get_ipc_response(&main, request).is_ok()
    };
    assert!(!send("imperium-mod://frame/index.html", "lang.open"));
    assert!(lock(&daemon.0.calls).is_empty());
    for method in [
        "lang.resume",
        "lang.approve_program",
        "lang.run_action",
        "files.write",
    ] {
        assert!(!send(&page(&main), method), "{method} was passed on");
    }
    assert!(lock(&daemon.0.calls).is_empty());
    assert!(send(&page(&main), "lang.hover"));
    assert_eq!(*lock(&daemon.0.calls), ["mods.list", "lang.hover"]);
}
