//! Setting up models from the app: `models.add_folder` / `models.remove_folder` (saved to
//! config.toml and scanned at once), `models.use`, `models.test`, and `runtime.status` /
//! `runtime.set_server`.

use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::routing::post;
use futures_util::{SinkExt, StreamExt};
use imperium_config::Paths;
use imperium_core::AccessToken;
use imperium_protocol::PROTOCOL_VERSION;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::private_home::private_home;

/// A client of one daemon; the daemon is what `call` turns the user's switch of.
struct Socket {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    daemon: Arc<imperium_core::DaemonState>,
}

/// Held by the tests in this file, which run one at a time. The switch that makes a TCP caller
/// count as the user is each daemon's own: `call` turns it on around each call that only the
/// user's own process may make (see [`AS_THE_USER`]).
static USER_SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The calls these tests make as the user's own process (a TCP caller stands in for it): they
/// write `models.default`, `models.folders` or saved model settings, which only the user changes.
const AS_THE_USER: [&str; 7] = [
    "models.add_folder",
    "models.test",
    "models.download",
    "models.remove_folder",
    "models.use",
    "models.add_endpoint",
    "models.set_config",
];

/// The smallest GGUF the scanner accepts: a version 3 header with no tensors or keys.
fn gguf() -> Vec<u8> {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    bytes.extend(0u64.to_le_bytes());
    bytes
}

/// A daemon started with `config` as its user file and no model folders.
async fn start_daemon(home: &Path, config: &str) -> (Socket, Arc<imperium_core::DaemonState>) {
    let paths = Paths::under(home);
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    // A llama-server installed on the machine running the tests is not looked for, and none is
    // downloaded (in the `[runtime.llamacpp]` table `config` has, or a new one).
    let guard = "find_existing = false\nauto_install = false\n";
    let config = if config.contains("[runtime.llamacpp]\n") {
        config.replacen(
            "[runtime.llamacpp]\n",
            &format!("[runtime.llamacpp]\n{guard}"),
            1,
        )
    } else {
        format!("{config}\n[runtime.llamacpp]\n{guard}")
    };
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded = imperium_config::load(&paths, None, []).unwrap();
    // Secrets stay in memory, away from the machine's keychain.
    let daemon = imperium_core::DaemonState::with_secrets(
        paths,
        loaded.settings().unwrap(),
        None,
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    daemon.remember_config(&loaded);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/rpc", listener.local_addr().unwrap());
    tokio::spawn(imperium_core::serve(
        listener,
        AccessToken::from("t".to_string()),
        Arc::clone(&daemon),
        std::future::pending(),
    ));
    let mut request = url.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", "Bearer t".parse().unwrap());
    let (ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let mut socket = Socket {
        ws,
        daemon: Arc::clone(&daemon),
    };
    let handshake =
        json!({"client": {"name": "test", "version": "0"}, "protocol": PROTOCOL_VERSION});
    call(&mut socket, "system.handshake", handshake)
        .await
        .unwrap();
    (socket, daemon)
}

static NEXT_ID: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

async fn call(socket: &mut Socket, method: &str, params: Value) -> Result<Value, Value> {
    let as_user = AS_THE_USER.contains(&method);
    if as_user {
        socket.daemon.treat_every_caller_as_the_user_for_tests(true);
    }
    let answer = call_plainly(socket, method, params).await;
    if as_user {
        socket
            .daemon
            .treat_every_caller_as_the_user_for_tests(false);
    }
    answer
}

/// `call`, as a caller that is not the user's own process.
async fn call_plainly(socket: &mut Socket, method: &str, params: Value) -> Result<Value, Value> {
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    socket
        .ws
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    loop {
        let message = tokio::time::timeout(std::time::Duration::from_secs(60), socket.ws.next())
            .await
            .expect("the daemon answers")
            .unwrap()
            .unwrap();
        let message: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if message["id"] == id {
            return match message.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(message["error"].clone()),
            };
        }
    }
}

fn user_file(home: &Path) -> toml::Table {
    std::fs::read_to_string(Paths::under(home).user_config_file())
        .unwrap()
        .parse()
        .unwrap()
}

fn ids(listing: &Value) -> Vec<String> {
    listing["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_are_added_scanned_and_removed_without_a_restart() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    let repo = models.path().join("unsloth").join("Tiny-GGUF");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("tiny-Q4_K_M.gguf"), gguf()).unwrap();
    let (mut socket, daemon) = start_daemon(home.path(), "").await;

    let listing = call(&mut socket, "models.local", json!({})).await.unwrap();
    assert_eq!(listing["enabled"], false);

    let folder = models.path().display().to_string();
    let listing = call(&mut socket, "models.add_folder", json!({"path": folder}))
        .await
        .unwrap();
    assert_eq!(listing["enabled"], true);
    assert_eq!(ids(&listing), ["tiny-Q4_K_M"]);
    assert_eq!(listing["models"][0]["repo"], "unsloth/Tiny-GGUF");
    assert_eq!(listing["configured_folders"], json!([folder]));
    assert_eq!(
        user_file(home.path())["models"]["folders"],
        toml::Value::Array(vec![folder.clone().into()])
    );
    assert_eq!(
        daemon.settings().models.folders,
        [models.path().to_path_buf()]
    );

    // Adding it again changes nothing; a new file shows up on the next add or rescan.
    std::fs::write(models.path().join("second.gguf"), gguf()).unwrap();
    let listing = call(
        &mut socket,
        "models.add_folder",
        json!({"path": format!("{folder}/")}),
    )
    .await
    .unwrap();
    assert_eq!(listing["configured_folders"], json!([folder]));
    assert_eq!(ids(&listing), ["second", "tiny-Q4_K_M"]);

    for bad in ["relative/models", &format!("{folder}/missing")] {
        let error = call(&mut socket, "models.add_folder", json!({"path": bad}))
            .await
            .unwrap_err();
        assert_eq!(error["code"], -32602, "{error}");
    }

    let listing = call(&mut socket, "models.remove_folder", json!({"path": folder}))
        .await
        .unwrap();
    assert_eq!(listing["enabled"], false);
    assert!(ids(&listing).is_empty());
    assert_eq!(
        user_file(home.path())["models"]["folders"],
        toml::Value::Array(Vec::new())
    );
    // The files are untouched.
    assert!(repo.join("tiny-Q4_K_M.gguf").is_file());
    let error = call(&mut socket, "models.remove_folder", json!({"path": folder}))
        .await
        .unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("not one of your model folders")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn use_sets_the_default_and_a_later_model_save_keeps_it() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("tiny.gguf"), gguf()).unwrap();
    let config = r#"
[[models.catalog]]
id = "coder"
spec = "cloud:coder-1"
location = "cloud"
tier = "basic"
[endpoints.cloud]
base_url = "https://example.invalid/v1"
"#;
    let (mut socket, daemon) = start_daemon(home.path(), config).await;
    call(
        &mut socket,
        "models.add_folder",
        json!({"path": models.path().display().to_string()}),
    )
    .await
    .unwrap();

    let used = call(&mut socket, "models.use", json!({"model": "tiny"}))
        .await
        .unwrap();
    assert_eq!(used["default"], "llamacpp:tiny");
    assert_eq!(
        user_file(home.path())["models"]["default"].as_str(),
        Some("llamacpp:tiny")
    );
    assert_eq!(
        daemon.settings().models.default.as_deref(),
        Some("llamacpp:tiny")
    );
    let listing = call(&mut socket, "models.local", json!({})).await.unwrap();
    assert_eq!(listing["default_model"], "llamacpp:tiny");

    // Saving model settings rebuilds the settings from the layers: the new default and
    // folders survive it.
    call(
        &mut socket,
        "models.set_config",
        json!({"local": [{"id": "tiny", "settings": {"slots": 2}}]}),
    )
    .await
    .unwrap();
    let settings = daemon.settings();
    assert_eq!(settings.models.default.as_deref(), Some("llamacpp:tiny"));
    assert_eq!(settings.models.folders, [models.path().to_path_buf()]);

    // A table row is used by its spec.
    let used = call(&mut socket, "models.use", json!({"model": "coder"}))
        .await
        .unwrap();
    assert_eq!(used["default"], "cloud:coder-1");
    for unknown in ["nope", "llamacpp:nope", "elsewhere:model"] {
        let error = call(&mut socket, "models.use", json!({"model": unknown}))
            .await
            .unwrap_err();
        assert_eq!(error["code"], -32602, "{unknown}: {error}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn test_reports_the_reply_and_speed_or_why_it_failed() {
    let _serial = USER_SWITCH.lock().await;
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(
            |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(body["model"], "echo-1");
                assert_eq!(headers["authorization"], "Bearer sk-test");
                Json(json!({
                    "choices": [{"message": {"role": "assistant", "content": "Hello!"}}],
                    "usage": {"prompt_tokens": 9, "completion_tokens": 3}
                }))
            },
        ),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("tiny.gguf"), gguf()).unwrap();
    let (mut socket, daemon) = start_daemon(home.path(), "").await;

    // Connecting the endpoint keeps its key in the keychain, not the file.
    let added = call(
        &mut socket,
        "models.add_endpoint",
        json!({"id": "fake", "base_url": base, "api_key": "sk-test", "model": "echo-1",
               "make_default": true}),
    )
    .await
    .unwrap();
    assert_eq!(added["default"], "fake:echo-1");
    let file = std::fs::read_to_string(Paths::under(home.path()).user_config_file()).unwrap();
    assert!(!file.contains("sk-test"), "{file}");
    assert!(file.contains("fake-api-key"), "{file}");
    assert_eq!(
        daemon.settings().models.default.as_deref(),
        Some("fake:echo-1")
    );

    let tested = call(&mut socket, "models.test", json!({"model": "fake:echo-1"}))
        .await
        .unwrap();
    assert_eq!(tested["ok"], true, "{tested}");
    assert_eq!(tested["reply"], "Hello!");
    assert_eq!(tested["completion_tokens"], 3);
    assert!(tested["tokens_per_s"].as_f64().unwrap() > 0.0);

    // A local model with no llama-server says so instead of failing the call.
    call(
        &mut socket,
        "models.add_folder",
        json!({"path": models.path().display().to_string()}),
    )
    .await
    .unwrap();
    let tested = call(&mut socket, "models.test", json!({"model": "tiny"}))
        .await
        .unwrap();
    assert_eq!(tested["ok"], false);
    let message = tested["message"].as_str().unwrap();
    assert!(message.contains("No llama.cpp runtime yet"), "{message}");
    assert!(message.contains("Local models → Runtime"), "{message}");
    assert!(message.contains("imperium runtime install"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_status_explains_a_missing_server_and_set_server_saves_the_path() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let (mut socket, daemon) = start_daemon(home.path(), "").await;

    let status = call(&mut socket, "runtime.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["source"], "pack");
    assert_eq!(status["installed"], false);
    assert_eq!(status["runs"], false);
    assert!(
        status["problem"]
            .as_str()
            .unwrap()
            .contains("No llama.cpp runtime yet")
    );

    // Naming a server to launch is the user's own process on the local socket: loopback TCP, which
    // this test uses, is refused even with the daemon's token (the desktop app calls it through
    // its own local connection).
    let fake = home.path().join("llama-server.exe");
    std::fs::write(&fake, "not a program").unwrap();
    for path in [home.path().join("missing.exe"), fake.clone()] {
        let error = call(
            &mut socket,
            "runtime.set_server",
            json!({"path": path.display().to_string()}),
        )
        .await
        .unwrap_err();
        assert_eq!(error["code"], -32602);
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("process of your own"), "{message}");
    }
    // Setting `runtime.llamacpp.custom_path` directly is held back the same way.
    let error = call(
        &mut socket,
        "config.set",
        json!({"key": "runtime.llamacpp.custom_path", "value": fake.display().to_string()}),
    )
    .await
    .unwrap_err();
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("process of your own"), "{message}");
    assert_eq!(daemon.settings().runtime.llamacpp.custom_path, None);

    // Going back to the installed runtime is refused over TCP too.
    call(&mut socket, "runtime.set_server", json!({"path": null}))
        .await
        .unwrap_err();
    let status = call(&mut socket, "runtime.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["source"], "pack");
    assert_eq!(daemon.settings().runtime.llamacpp.custom_path, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_status_explains_a_chosen_server_that_is_not_a_program() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let fake = home.path().join("llama-server.exe");
    std::fs::write(&fake, "not a program").unwrap();
    // The user's own settings name it (the desktop app and `imperium runtime use` save it so).
    let config = format!("[runtime.llamacpp]\ncustom_path = '{}'\n", fake.display());
    let (mut socket, daemon) = start_daemon(home.path(), &config).await;
    assert_eq!(
        daemon.settings().runtime.llamacpp.custom_path.as_deref(),
        Some(fake.as_path())
    );
    let status = call(&mut socket, "runtime.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["source"], "custom");
    assert_eq!(status["installed"], true);
    assert_eq!(status["runs"], false);
    assert!(
        status["problem"]
            .as_str()
            .unwrap()
            .contains("could not be started")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn local_models_are_off_by_default_but_listed_and_a_rescan_finds_new_files() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("tiny.gguf"), gguf()).unwrap();
    let folder = models.path().display().to_string().replace('\\', "/");
    // Local models set off on purpose, beside a model folder.
    let config = format!("[models]\nfolders = ['{folder}']\n[models.local]\nenabled = false\n");
    let (mut socket, daemon) = start_daemon(home.path(), &config).await;
    assert!(!daemon.settings().models.local.enabled);

    // A rescan lists the model, off, and starts and enables nothing.
    let rescanned = call(&mut socket, "models.rescan", json!({})).await.unwrap();
    assert_eq!(rescanned["found"], 1);
    assert_eq!(rescanned["added"], json!(["tiny"]));
    assert_eq!(rescanned["removed"], json!([]));
    let listing = &rescanned["listing"];
    assert_eq!(listing["local_enabled"], false);
    assert_eq!(
        listing["models"][0]["enabled"], false,
        "off through the global switch"
    );
    assert_eq!(
        listing["models"][0]["own_enabled"], true,
        "its own switch is untouched"
    );
    assert_eq!(listing["models"][0]["loaded"], false, "nothing was started");
    assert!(daemon.loaded_local_models().is_empty());

    // A file dropped into the folder afterwards is found by the next rescan, and only it is new.
    std::fs::write(models.path().join("second.gguf"), gguf()).unwrap();
    let before = call(&mut socket, "models.local", json!({})).await.unwrap();
    assert_eq!(ids(&before), ["tiny"], "a plain read does not scan");
    let rescanned = call(&mut socket, "models.rescan", json!({})).await.unwrap();
    assert_eq!(rescanned["found"], 2);
    assert_eq!(rescanned["added"], json!(["second"]));
    let mut found = ids(&rescanned["listing"]);
    found.sort();
    assert_eq!(found, ["second", "tiny"]);
    let after = call(&mut socket, "models.local", json!({})).await.unwrap();
    let mut listed = ids(&after);
    listed.sort();
    assert_eq!(listed, ["second", "tiny"]);
    assert!(
        after["models"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["enabled"] == false),
        "every local model shows as off"
    );

    // Nothing local is chosen or tested while the switch is off.
    for method in ["models.use", "models.test"] {
        let error = call(&mut socket, method, json!({"model": "tiny"}))
            .await
            .unwrap_err();
        assert_eq!(error["code"], -32602, "{method}: {error}");
    }
    assert!(daemon.settings().models.is_disabled("llamacpp:tiny"));

    // Turning the switch on makes the models eligible at once, with no restart. Only the user's
    // own process may turn it on (a TCP caller stands in for it here), never any other caller.
    let refused = call(
        &mut socket,
        "config.set",
        json!({"key": "models.local.enabled", "value": true}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused["code"], -32013, "{refused}");
    daemon.treat_every_caller_as_the_user_for_tests(true);
    let turned_on = call(
        &mut socket,
        "config.set",
        json!({"key": "models.local.enabled", "value": true}),
    )
    .await;
    daemon.treat_every_caller_as_the_user_for_tests(false);
    turned_on.unwrap();
    assert!(!daemon.settings().models.is_disabled("llamacpp:tiny"));
    let on = call(&mut socket, "models.local", json!({})).await.unwrap();
    assert_eq!(on["local_enabled"], true);
    assert_eq!(on["models"][0]["enabled"], true);
    let used = call(&mut socket, "models.use", json!({"model": "tiny"}))
        .await
        .unwrap();
    assert_eq!(used["default"], "llamacpp:tiny");
}

#[tokio::test(flavor = "multi_thread")]
async fn local_setup_made_before_the_switch_stays_on_and_a_fresh_config_is_off() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("tiny.gguf"), gguf()).unwrap();
    let folder = models.path().display().to_string().replace('\\', "/");
    // A model folder and nothing about the switch: how every existing setup looks.
    let (mut socket, daemon) =
        start_daemon(home.path(), &format!("[models]\nfolders = ['{folder}']\n")).await;
    assert!(daemon.settings().models.local.enabled);
    let rescanned = call(&mut socket, "models.rescan", json!({})).await.unwrap();
    assert_eq!(rescanned["listing"]["local_enabled"], true);
    assert_eq!(rescanned["listing"]["models"][0]["enabled"], true);

    // No config at all: off, with nothing listed and no error from a rescan.
    let fresh = tempfile::tempdir().unwrap();
    let (mut socket, daemon) = start_daemon(fresh.path(), "").await;
    assert!(!daemon.settings().models.local.enabled);
    let rescanned = call(&mut socket, "models.rescan", json!({})).await.unwrap();
    assert_eq!(rescanned["found"], 0);
    assert_eq!(rescanned["listing"]["local_enabled"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_downloads_or_installs_while_local_models_are_off() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let (mut socket, daemon) = start_daemon(home.path(), "").await;
    assert!(!daemon.settings().models.local.enabled);
    for (method, params) in [
        ("models.download", json!({"repo": "owner/tiny-GGUF"})),
        ("runtime.install", json!({})),
        ("runtime.update_external", json!({})),
        ("runtime.update", json!({"release": "b12900"})),
        ("runtime.check_update", json!({})),
        ("runtime.check_update", json!({"force": true})),
    ] {
        let error = call(&mut socket, method, params).await.unwrap_err();
        assert_eq!(error["code"], -32602, "{method}: {error}");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("local models are off"),
            "{method}: {error}"
        );
    }
    // Reading the runtime's state (what opening the Local models panel does) answers and
    // installs nothing: no install job is started behind it, and nothing is offered or checked.
    let status = call(&mut socket, "runtime.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["offers"], json!([]), "{status}");
    assert!(status["update_check"].is_null(), "{status}");
    assert!(status["install"].is_null(), "{status}");
    let error = call(&mut socket, "runtime.install", json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        error["code"], -32602,
        "still refused, so no job is running: {error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_the_migration_a_folder_added_later_leaves_local_models_off() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("tiny.gguf"), gguf()).unwrap();
    // As written by the migration for a user with no local models.
    let (mut socket, daemon) = start_daemon(
        home.path(),
        "[models.local]\nenabled = false\nmigrated = true\n",
    )
    .await;
    let added = call(
        &mut socket,
        "models.add_folder",
        json!({"path": models.path().display().to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(added["local_enabled"], false, "a folder is not a switch");
    assert_eq!(added["models"][0]["enabled"], false);
    assert!(!daemon.settings().models.local.enabled);
    // Without the switch in the file at all, once migrated, it is off too.
    let other = tempfile::tempdir().unwrap();
    let (mut socket, daemon) = start_daemon(
        other.path(),
        "[models]\nfolders = ['/nowhere']\n[models.local]\nmigrated = true\n",
    )
    .await;
    assert!(!daemon.settings().models.local.enabled);
    let listing = call(&mut socket, "models.local", json!({})).await.unwrap();
    assert_eq!(listing["local_enabled"], false);
}

/// A `llama-server` at `folders` (created under `root`) that the user's settings name, in a
/// daemon with local models on. (`config.set` of `custom_path` over this test's TCP connection
/// is refused: only a process of the user's own on the local socket may make it.)
async fn adopt(
    root: &Path,
    folders: &str,
    home: &Path,
) -> (Socket, Arc<imperium_core::DaemonState>) {
    let folder = root.join(folders);
    std::fs::create_dir_all(&folder).unwrap();
    let server = folder.join(format!("llama-server{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&server, b"not really a server").unwrap();
    let config = format!(
        "[models.local]\nenabled = true\n[runtime.llamacpp]\ncustom_path = '{}'\n",
        server.display()
    );
    start_daemon(home, &config).await
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_and_the_choice_of_binary_are_a_persons_own_call() {
    let _serial = USER_SWITCH.lock().await;
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    // Local models are on and a llama-server of the user's is in use.
    let (mut socket, daemon) = adopt(root.path(), "llama.cpp/b12823/bin", home.path()).await;
    let before = daemon.settings().runtime.llamacpp.custom_path.clone();
    assert!(before.is_some());
    // This connection is loopback TCP with the daemon's token, the way a script or an agent's
    // process would reach it: it has no peer process of the user's own to vouch for.
    for (method, params) in [
        ("runtime.update", json!({"release": "b12900"})),
        ("runtime.install", json!({"release": "b12900"})),
        ("runtime.set_server", json!({"path": null})),
        // A package manager's upgrade replaces the user's own llama-server: refused the same way.
        ("runtime.update_external", json!({})),
    ] {
        let error = call(&mut socket, method, params).await.unwrap_err();
        assert_eq!(error["code"], -32602, "{method}: {error}");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains("process of your own"),
            "{method}: {message}"
        );
    }
    // Nothing started, and the setting still names the user's server.
    assert_eq!(daemon.settings().runtime.llamacpp.custom_path, before);
    let status = call(&mut socket, "runtime.status", json!({}))
        .await
        .unwrap();
    assert!(status["install"].is_null(), "{status}");
    assert_eq!(status["source"], "custom");
}

#[tokio::test]
async fn the_first_rescan_loads_the_durable_pause_before_offering_a_model() {
    let _serial = USER_SWITCH.lock().await;
    let home = private_home();
    let models = tempfile::tempdir().unwrap();
    std::fs::write(models.path().join("tiny.gguf"), gguf()).unwrap();

    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.data_dir()).unwrap();
    let dir = imperium_local::supervisor::prepare_gpu_recovery_dir(paths.data_dir()).unwrap();
    let file = tempfile::NamedTempFile::new_in(&dir).unwrap();
    std::fs::write(
        file.path(),
        br#"{"version":1,"paused":[{"model_id":"tiny","reason":"device_lost"}]}"#,
    )
    .unwrap();
    file.persist(dir.join("paused.json")).unwrap();

    let (mut socket, _) = start_daemon(home.path(), "").await;
    let initial = call(&mut socket, "models.local", json!({})).await.unwrap();
    assert!(initial["models"].as_array().unwrap().is_empty());
    call(
        &mut socket,
        "models.add_folder",
        json!({"path": models.path()}),
    )
    .await
    .unwrap();
    let rescanned = call(&mut socket, "models.rescan", json!({})).await.unwrap();
    let model = &rescanned["listing"]["models"][0];
    assert_eq!(model["id"], "tiny");
    assert!(
        model["recovery"]
            .as_str()
            .unwrap()
            .contains("graphics device loss")
    );
}
