//! PROFILE/REMOTE: a paired phone, a remote TLS client and a server's client may choose the
//! profile of a new session among those `profile.remote` accepts, and no other caller may
//! choose one at all.

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::rpc::reply_message_60 as rpc;
use futures_util::{SinkExt, StreamExt};
use imperium_config::{Config, EnvironmentConfig, Layer, MemorySecrets, SecretStore, Source};
use imperium_core::harnesses::{accepted_remotely, resolve};
use imperium_core::{Connection, DaemonState, remote_tls};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::codes;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PHONE: [&str; 6] = [
    "system.handshake",
    "session.list",
    "session.create",
    "session.control",
    "harnesses.list",
    "config.set",
];

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    daemon_with(home, extra, Arc::new(MemorySecrets::new()))
}

fn daemon_with(home: &Path, extra: &str, secrets: Arc<dyn SecretStore>) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    common::config::configured_daemon(home, &config, secrets)
}

fn config_dir(home: &Path) -> std::path::PathBuf {
    imperium_config::Paths::under(home)
        .config_dir()
        .to_path_buf()
}

/// Copies the shipped Consul into `<config>/harnesses/<name>/` as a package of the user's.
fn user_package(home: &Path, name: &str) {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses/consul");
    let folder = config_dir(home).join("harnesses").join(name);
    std::fs::create_dir_all(&folder).unwrap();
    for entry in std::fs::read_dir(shipped).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_some_and(|e| e == "ratio") {
            std::fs::copy(&file, folder.join(file.file_name().unwrap())).unwrap();
        }
    }
}

/// A daemon in server mode, turned on as the server image does: `daemon.server` is read from
/// the environment alone, never from a file.
fn server(home: &Path, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let env = [("IMPERIUM_DAEMON__SERVER".to_owned(), "true".to_owned())];
    let loaded = imperium_config::load(&paths, None, env).unwrap();
    let settings = loaded.settings().unwrap();
    assert!(settings.daemon.server);
    let state = DaemonState::with_secrets(paths, settings, None, Arc::new(MemorySecrets::new()));
    state.remember_config(&loaded);
    state
}

/// A native profile of the user's that lets a session's root read only.
fn careful_profile(home: &Path) {
    let folder = config_dir(home).join("agents");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("careful.md"),
        "---\nname: careful\ndescription: Reads only.\nharness: native\ntools: [read_file]\n---\n\
         Change nothing.\n",
    )
    .unwrap();
}

/// A profile of the user's that runs the shipped Consul with these tools for its root.
fn ratio_profile(home: &Path, name: &str, tools: &str) {
    let folder = config_dir(home).join("agents");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join(format!("{name}.md")),
        format!(
            "---\nname: {name}\ndescription: Consul with few tools.\nharness: ratio:consul\n\
             tools: [{tools}]\n---\nAnswer briefly.\n"
        ),
    )
    .unwrap();
}

async fn greet(mut connection: Connection) -> Connection {
    let hello = json!({"client": {"name": "other", "version": "0"}, "protocol": PROTOCOL_VERSION});
    rpc(&mut connection, "system.handshake", hello)
        .await
        .unwrap();
    connection
}

async fn phone(state: &Arc<DaemonState>) -> Connection {
    greet(Connection::restricted(Arc::clone(state), PHONE.to_vec())).await
}

/// A connection without a method list and without a local-socket peer: on a server a client of
/// it, else a loopback token holder or a mod's page.
async fn other(state: &Arc<DaemonState>) -> Connection {
    greet(Connection::new(Arc::clone(state))).await
}

async fn create(connection: &mut Connection, profile: &str) -> Result<Value, String> {
    let params = json!({"environment_id": "home", "profile": profile});
    rpc(connection, "session.create", params).await
}

async fn row(connection: &mut Connection, id: &str) -> Value {
    let listed = rpc(connection, "session.list", json!({})).await.unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .cloned()
        .expect("the session is listed")
}

fn refused(reply: Result<Value, String>, why: &str) {
    let error = reply.expect_err(why);
    assert!(error.contains("permission denied"), "{why}: {error}");
    assert!(error.contains(why), "{why}: {error}");
}

#[tokio::test]
async fn a_phone_starts_a_session_with_an_accepted_profile_and_with_no_other() {
    let home = tempfile::tempdir().unwrap();
    user_package(home.path(), "mine");
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let mut phone = phone(&state).await;

    let created = create(&mut phone, "consul").await.expect("accepted");
    let id = created["session_id"].as_str().unwrap().to_owned();
    let session = row(&mut phone, &id).await;
    assert_eq!(session["harness"]["profile"], "consul", "{session}");
    assert_eq!(session["harness"]["source"], "user (shipped)", "{session}");

    let file = home.path().join("x.ratio").display().to_string();
    for (profile, why) in [
        ("user:mine", "profile.remote"),
        ("mine", "profile.remote"),
        (file.as_str(), "profile.remote"),
        ("no-such-profile", "unknown"),
    ] {
        refused(create(&mut phone, profile).await, why);
    }
    assert_eq!(state.sessions().len(), 1, "a refusal makes no session");

    // Without `session.create` among its methods the phone makes none at all.
    let reads = vec!["system.handshake", "session.list"];
    let mut reader = greet(Connection::restricted(Arc::clone(&state), reads)).await;
    assert!(create(&mut reader, "consul").await.is_err());
    assert!(rpc(&mut reader, "harnesses.list", json!({})).await.is_err());
    assert_eq!(state.sessions().len(), 1);
}

#[tokio::test]
async fn the_setting_accepts_qualified_names_and_prefixes_and_an_empty_list_accepts_none() {
    for (remote, mine, consul) in [
        ("[\"user:mine\"]", true, false),
        ("[\"user:*\"]", true, true),
        ("[\"shipped\", \"user:mine\"]", true, true),
        ("[]", false, false),
    ] {
        let home = tempfile::tempdir().unwrap();
        user_package(home.path(), "mine");
        let extra = format!("[ratio]\nenabled = true\n[profile]\nremote = {remote}");
        let state = daemon(home.path(), &extra);
        let mut phone = phone(&state).await;
        for (profile, accepted) in [("user:mine", mine), ("consul", consul)] {
            let reply = create(&mut phone, profile).await;
            assert_eq!(reply.is_ok(), accepted, "{remote} {profile}: {reply:?}");
        }
    }
}

#[tokio::test]
async fn a_shipped_package_the_user_replaced_is_no_longer_shipped() {
    let home = tempfile::tempdir().unwrap();
    user_package(home.path(), "consul");
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let mut phone = phone(&state).await;
    refused(create(&mut phone, "consul").await, "profile.remote");
    refused(create(&mut phone, "user:consul").await, "profile.remote");
    assert!(state.sessions().is_empty());
}

#[test]
fn only_the_package_as_the_app_shipped_it_counts_as_shipped() {
    let home = tempfile::tempdir().unwrap();
    let shipped = vec!["shipped".to_owned()];
    let mut resolved = resolve("user:consul", home.path()).unwrap();
    assert!(accepted_remotely(&resolved, &shipped));
    // Another program under the shipped name, as a promoted version is.
    resolved.program.closure_hash = "0".repeat(64);
    assert!(!accepted_remotely(&resolved, &shipped));
    assert!(accepted_remotely(&resolved, &["user:consul".to_owned()]));
}

#[tokio::test]
async fn nothing_but_native_is_chosen_with_ratio_off_or_a_package_that_cannot_run() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = false");
    let mut off = phone(&state).await;
    refused(create(&mut off, "consul").await, "`ratio.enabled` is off");
    assert!(state.sessions().is_empty());

    let home = tempfile::tempdir().unwrap();
    let broken = config_dir(home.path()).join("harnesses/broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("main.ratio"), "this does not compile (").unwrap();
    let extra = "[ratio]\nenabled = true\n[profile]\nremote = [\"shipped\", \"user:*\"]";
    let state = daemon(home.path(), extra);
    let mut on = phone(&state).await;
    refused(create(&mut on, "user:broken").await, "does not compile");
    // The shipped Aedile has no `@turn` entry.
    refused(create(&mut on, "user:aedile").await, "no `@turn` entry");
    assert!(state.sessions().is_empty());
}

#[tokio::test]
async fn a_phone_is_listed_only_what_it_may_choose_without_paths_hashes_or_settings() {
    let home = tempfile::tempdir().unwrap();
    user_package(home.path(), "mine");
    user_package(home.path(), "emperor");
    let extra = "[ratio]\nenabled = true\n[harness]\nselect = \"user:mine\"";
    let state = daemon(home.path(), extra);
    let listed = rpc(&mut phone(&state).await, "harnesses.list", json!({}))
        .await
        .unwrap();

    assert_eq!(listed["enabled"], true);
    assert_eq!(listed["select"], "native", "the default is not accepted");
    let packages = listed["packages"].as_array().unwrap();
    assert!(packages.iter().any(|p| p["name"] == "user:consul"));
    for package in packages {
        assert!(
            package["source"] == "std" || package["source"] == "user (shipped)",
            "{package}"
        );
        for field in ["path", "hash", "closure_hash", "diagnostics"] {
            assert!(package[field].is_null(), "{field}: {package}");
        }
        assert_eq!(package["offered"], false, "{package}");
    }
    let profiles = listed["profiles"].as_array().unwrap();
    assert!(profiles.iter().any(|p| p["name"] == "consul"));
    assert!(
        profiles.iter().all(|p| p["name"] != "aedile"),
        "a subagent-only package has no turn to run: {profiles:?}"
    );
    for profile in profiles {
        assert_eq!(profile["settings"], json!([]), "{profile}");
    }
    let whole = listed.to_string();
    let folder = home.path().file_name().unwrap().to_string_lossy();
    for hidden in ["user:mine", "user:emperor", &*folder] {
        assert!(!whole.contains(hidden), "{hidden}: {whole}");
    }
}

#[tokio::test]
async fn a_profile_lifts_no_tool_limit_and_a_phones_native_is_no_profile() {
    let home = tempfile::tempdir().unwrap();
    careful_profile(home.path());
    ratio_profile(home.path(), "reader", "read_file");
    ratio_profile(home.path(), "runner", "read_file, run_command");
    let extra = "[ratio]\nenabled = true\n[harness]\nselect = \"careful\"";
    let state = daemon(home.path(), extra);
    let mut phone = phone(&state).await;

    refused(create(&mut phone, "consul").await, "tool limit");
    refused(create(&mut phone, "runner").await, "tool limit");
    let listed = rpc(&mut phone, "harnesses.list", json!({})).await.unwrap();
    let names: Vec<&Value> = listed["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["name"])
        .collect();
    assert_eq!(names, ["reader"], "{listed}");

    let reader = create(&mut phone, "reader")
        .await
        .expect("within the limit");
    let id = reader["session_id"].as_str().unwrap().to_owned();
    let session = row(&mut phone, &id).await;
    assert_eq!(session["harness"]["profile"], "reader", "{session}");

    let unnamed = rpc(
        &mut phone,
        "session.create",
        json!({"environment_id": "home"}),
    )
    .await
    .unwrap();
    let native = create(&mut phone, "native").await.unwrap();
    for created in [unnamed, native] {
        let id = created["session_id"].as_str().unwrap().to_owned();
        let session = row(&mut phone, &id).await;
        assert_eq!(session["harness"]["profile"], "careful", "{session}");
    }
}

#[tokio::test]
async fn a_servers_client_names_an_accepted_profile_and_a_desktops_loopback_names_none() {
    let home = tempfile::tempdir().unwrap();
    user_package(home.path(), "mine");
    let state = server(home.path(), "[ratio]\nenabled = true");
    let mut client = other(&state).await;
    create(&mut client, "consul").await.expect("accepted");
    refused(create(&mut client, "user:mine").await, "profile.remote");
    let mode = json!({"environment_id": "home", "mode": "code"});
    assert!(rpc(&mut client, "session.create", mode).await.is_err());
    assert_eq!(state.sessions().len(), 1);

    // On a desktop the same connection is a token holder, a mod's page or an agent's process.
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let mut loopback = other(&state).await;
    refused(
        create(&mut loopback, "consul").await,
        "select a session's harness",
    );
    assert!(state.sessions().is_empty());
    create(&mut loopback, "native").await.expect("as before");
}

async fn call<S>(socket: &mut WebSocketStream<S>, id: u64, method: &str, params: Value) -> Value
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
    loop {
        let Ok(Some(Ok(message))) =
            tokio::time::timeout(Duration::from_secs(20), socket.next()).await
        else {
            panic!("no reply to {method}");
        };
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["id"] == id {
            return value;
        }
    }
}

#[tokio::test]
async fn a_remote_tls_session_with_a_profile_has_no_more_rights_than_one_without() {
    let home = tempfile::tempdir().unwrap();
    user_package(home.path(), "mine");
    let secrets = Arc::new(MemorySecrets::new());
    let extra = "[ratio]\nenabled = true\n[remote.tls]\nlisten = \"127.0.0.1:0\"";
    let state = daemon_with(home.path(), extra, secrets.clone());
    secrets
        .store(&state.settings().remote.tls.token_secret, TOKEN)
        .unwrap();
    let listener = remote_tls::start(&state)
        .await
        .unwrap()
        .expect("listen is set");
    let address: SocketAddr = listener.address();
    let config = imperium_core::tls_listener::spki_pinned_client_config(
        listener.pin(),
        rustls::DEFAULT_VERSIONS,
    );
    let tcp = TcpStream::connect(address).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let stream = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .unwrap();
    let mut request = format!("wss://{address}/rpc")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    let hello = json!({"client": {"name": "remote", "version": "0"}, "protocol": PROTOCOL_VERSION});
    call(&mut socket, 1, "system.handshake", hello).await;

    let mut ids = Vec::new();
    for (id, params) in [
        (2, json!({"environment_id": "home"})),
        (3, json!({"environment_id": "home", "profile": "consul"})),
    ] {
        let reply = call(&mut socket, id, "session.create", params).await;
        let created = reply["result"]["session_id"].as_str();
        ids.push(created.unwrap_or_else(|| panic!("{reply}")).to_owned());
    }
    let listed = call(&mut socket, 4, "session.list", json!({})).await;
    let session = |id: &str| {
        let sessions = listed["result"]["sessions"].as_array().unwrap();
        sessions
            .iter()
            .find(|s| s["session_id"] == id)
            .unwrap()
            .clone()
    };
    let (without, with) = (session(&ids[0]), session(&ids[1]));
    assert_eq!(with["harness"]["profile"], "consul", "{with}");
    for field in ["permission_mode", "environment_id", "reaches_further"] {
        assert_eq!(with[field], without[field], "{field}");
    }
    // Home gives each session its own scratch folder, named after it: the two differ in that
    // name alone.
    let folder = |row: &Value| std::path::PathBuf::from(row["project_dir"].as_str().unwrap());
    let (plain, profiled) = (folder(&without), folder(&with));
    assert_eq!(profiled.parent(), plain.parent(), "{with}");
    for (path, id) in [(&plain, &ids[0]), (&profiled, &ids[1])] {
        assert_eq!(path.file_name().unwrap().to_str(), Some(id.as_str()));
    }

    // Nothing else is the client's to choose, at creation or afterwards.
    let unaccepted = json!({"environment_id": "home", "profile": "user:mine"});
    for (id, method, params) in [
        (5, "session.create", unaccepted),
        (
            6,
            "session.create",
            json!({"environment_id": "home", "mode": "code"}),
        ),
        (
            7,
            "session.control",
            json!({"session_id": ids[1], "action": "set_harness", "harness": "consul"}),
        ),
    ] {
        let reply = call(&mut socket, id, method, params).await;
        assert_eq!(reply["error"]["code"], codes::FORBIDDEN, "{reply}");
    }
    assert_eq!(state.sessions().len(), 2);
}

#[tokio::test]
async fn which_profiles_other_devices_may_choose_is_the_users_setting_alone() {
    let defaults = Config::from_layers([Layer::defaults()]).settings().unwrap();
    assert_eq!(defaults.profile.remote, ["shipped"]);
    let user = Config::from_layers([
        Layer::defaults(),
        Layer::new(
            Source::User("test".into()),
            "[profile]\nremote = []".parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    assert!(user.profile.remote.is_empty());

    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join(".imperium")).unwrap();
    std::fs::write(
        folder.path().join(".imperium/config.toml"),
        "[profile]\nremote = [\"user:*\"]",
    )
    .unwrap();
    let loaded = EnvironmentConfig::load(folder.path(), "e").apply(&defaults);
    let shown = loaded.refused.join("\n");
    assert!(shown.contains("profile.remote: ignored"), "{shown}");

    assert!(imperium_policy::settings::user_only("profile.remote"));
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let set = json!({"key": "profile.remote", "value": ["user:*"]});
    for mut caller in [other(&state).await, phone(&state).await] {
        assert!(rpc(&mut caller, "config.set", set.clone()).await.is_err());
    }
    assert_eq!(state.settings().profile.remote, ["shipped"]);
}
