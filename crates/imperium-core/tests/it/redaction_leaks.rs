//! The known-value rows of the leak test matrix (L18 to L29): each plants a secret through the
//! source the daemon really reads it from, has a session's tool print it as written, URL-encoded
//! as four common encoders do it, in base64 and in base64url, and checks that the redacted session and its dry-run report hold
//! none of them.
//!
//! Two cases are beside the code instead, in `export/redaction/tests.rs`: a server only the
//! session's own events name (part of L21c), and what a sign-in's JSON record leaves readable.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use imperium_config::{
    CloudSecret, CloudSecrets, DirectorySecrets, FileSecrets, KeySource, MemorySecrets, Paths,
    SecretName, SecretStore,
};
use imperium_core::{DaemonState, EndpointFile};
use imperium_protocol::discovery::{DaemonEndpoint, RemoteRecord};
use imperium_protocol::methods::{
    EnvironmentCreateParams, RedactionClass, RedactionOptions, RedactionReport, RedactionStrength,
};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

/// The file the session's tool prints.
const PRINTED: &str = "printed.txt";

/// A model that reads [`PRINTED`] when asked to, and then ends its turn.
async fn model() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let asked = messages.last().is_some_and(|last| {
            last["role"] == "user"
                && last["content"]
                    .as_str()
                    .is_some_and(|text| text.trim_end().ends_with("print it"))
        });
        let delta = if asked {
            let arguments = json!({"path": PRINTED}).to_string();
            json!({"tool_calls": [{"index": 0, "id": "print",
                    "function": {"name": "read_file", "arguments": arguments}}]})
        } else {
            json!({"content": "printed"})
        };
        let chunk = json!({"choices": [{"delta": delta}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

/// A daemon of its own, with a project folder for its session.
struct World {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
    state: Arc<DaemonState>,
}

impl World {
    async fn new(secrets: Arc<dyn SecretStore>, config: &str) -> World {
        Self::with(secrets, |_| config.to_string()).await
    }

    /// `config` is given the project's folder, as a TOML string's content.
    async fn with(secrets: Arc<dyn SecretStore>, config: impl Fn(&str) -> String) -> World {
        let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = project.path().display().to_string().replace('\\', "/");
        let config = format!(
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{}\"\n\
             [workflow]\nenabled = false\n[memory]\nenabled = false\n{}",
            model().await,
            config(&folder)
        );
        let settings = crate::common::config::settings(config);
        let state = DaemonState::with_secrets(Paths::under(home.path()), settings, None, secrets);
        World {
            home,
            project,
            state,
        }
    }

    /// Runs a session whose tool prints `text`; its id, once its conversation is saved.
    async fn print(&self, text: &str) -> String {
        std::fs::write(self.project.path().join(PRINTED), text).unwrap();
        let (session, mut events) = self
            .state
            .create_session(&self.project.path().display().to_string(), None)
            .unwrap();
        session.send("print it".into()).unwrap();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("an event within 30 s")
                .unwrap();
            match event.event {
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
                _ => {}
            }
        }
        let id = session.id().to_string();
        let saved = self.journal(&id).with_extension("messages.json");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !saved.exists() {
            assert!(Instant::now() < deadline, "the conversation was not saved");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        id
    }

    fn journal(&self, id: &str) -> PathBuf {
        let sessions = self.state.data_dir().join("sessions");
        sessions.join(format!("{id}.jsonl"))
    }
}

fn named(name: &str) -> SecretName {
    name.parse().unwrap()
}

/// A secret with none of the shapes the matcher knows, so only knowing its value finds it. Each
/// encoder of [`spellings`] leaves other characters of it as they are.
fn secret(tag: &str) -> String {
    format!("zebra/{tag}+quartz=7?&mea^dow!~lantern")
}

/// `text` URL-encoded by an encoder that leaves letters, digits, `-._~` and `kept` as they are.
fn url_encoded(text: &str, kept: &str) -> String {
    text.bytes()
        .map(|byte| {
            let c = char::from(byte);
            if c.is_ascii_alphanumeric() || "-._~".contains(c) || kept.contains(c) {
                c.to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// `secret` as the matrix has a tool print it.
fn spellings(secret: &str) -> [String; 7] {
    [
        secret.to_string(),
        url_encoded(secret, ""),
        // Python's `quote`, then JavaScript's `encodeURIComponent` and `encodeURI`.
        url_encoded(secret, "/"),
        url_encoded(secret, "!*'()"),
        url_encoded(secret, "!*'();/?:@&=+$,#"),
        STANDARD.encode(secret),
        URL_SAFE_NO_PAD.encode(secret),
    ]
}

/// Every string in `value`, field names included.
fn strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(fields) => {
            for (key, value) in fields {
                out.push(key.clone());
                strings(value, out);
            }
        }
        _ => {}
    }
}

fn holds(document: &Value, spelling: &str) -> bool {
    let mut found = Vec::new();
    strings(document, &mut found);
    found.iter().any(|text| text.contains(spelling))
}

fn count(report: &RedactionReport, class: RedactionClass, strength: RedactionStrength) -> u32 {
    report
        .counts
        .iter()
        .filter(|count| count.class == class && count.strength == strength)
        .map(|count| count.count)
        .sum()
}

/// Prints every spelling of `secret` in `world` and checks that none is left anywhere, and that
/// nothing else about the session changed. `beside` is printed with them and must stay.
async fn is_redacted(world: &World, secret: &str, beside: &str) {
    let spellings = spellings(secret);
    let id = world
        .print(&format!("{beside}\nnow {}\n", spellings.join("\nthen ")))
        .await;
    let (_, before) = world.state.transcript_source(&id).unwrap();
    let journalled = serde_json::to_value(&before).unwrap();
    for spelling in &spellings {
        assert!(holds(&journalled, spelling), "the tool printed {spelling}");
    }
    let saved = std::fs::read(world.journal(&id).with_extension("messages.json")).unwrap();
    let messages: Vec<Value> = serde_json::from_slice(&saved).unwrap();

    let options = RedactionOptions::default();
    let shared = world
        .state
        .redact_session(&id, Vec::new(), &options)
        .unwrap();
    let report = world
        .state
        .redaction_report(&id, Vec::new(), &options)
        .unwrap();

    // The report itself, first: it is shown before anything is shared.
    let report_json = serde_json::to_value(&report).unwrap();
    let conversation = shared.conversation.clone().expect("a conversation");
    let events = serde_json::to_value(&shared.events).unwrap();
    for spelling in &spellings {
        for (what, document) in [
            ("the report", &report_json),
            ("the events", &events),
            ("the conversation", &conversation),
        ] {
            assert!(!holds(document, spelling), "{what} holds {spelling}");
        }
    }
    let mut reported = Vec::new();
    strings(&report_json, &mut reported);
    for text in reported {
        assert_eq!(imperium_api::secrets::find(&text), Vec::new(), "{text}");
    }
    assert!(!report.spans.is_empty());

    // Each spelling once in the event, and once in the conversation.
    let certain = count(&report, RedactionClass::Secret, RedactionStrength::Certain);
    assert!(
        certain as usize >= 2 * spellings.len(),
        "{:?}",
        report.counts
    );
    assert!(holds(&events, beside), "{beside} is no secret");

    assert_eq!(shared.events.len(), before.len());
    for (redacted, original) in shared.events.iter().zip(&before) {
        assert_eq!(redacted.agent_id, original.agent_id);
        assert_eq!(
            std::mem::discriminant(&redacted.event),
            std::mem::discriminant(&original.event)
        );
    }
    assert_eq!(conversation.as_array().unwrap().len(), messages.len());
}

/// [`is_redacted`] for a secret kept under `name` in a store that, like an OS keychain, cannot
/// list what it holds, with `config` in the user's configuration.
async fn stored(name: &str, config: &str) {
    let secret = secret(&name.replace(['.', '-'], "x"));
    let secrets = Arc::new(MemorySecrets::new());
    secrets.store(&named(name), &secret).unwrap();
    assert_eq!(secrets.stored_names().unwrap(), None);
    let world = World::new(secrets, config).await;
    is_redacted(&world, &secret, "nothing to see").await;
}

#[tokio::test]
async fn l18_a_setting_that_names_a_secret() {
    stored("my-search", "[web]\nbrave_key = { secret = \"my-search\" }").await;
}

#[tokio::test]
async fn l19_an_endpoints_key() {
    stored(
        "my-router",
        "[endpoints.other]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         api_key = { secret = \"my-router\" }",
    )
    .await;
}

#[tokio::test]
async fn l20_an_mcp_servers_environment_and_bearer_token() {
    stored(
        "mcp.files.key",
        "[mcp.servers.files]\nenabled = false\ncommand = \"files\"\n\
         secret_env = { KEY = { secret = \"mcp.files.key\" } }",
    )
    .await;
    stored(
        "mcp.wiki.token",
        "[mcp.servers.wiki]\nenabled = false\nurl = \"https://wiki.example/mcp\"\n\
         bearer_token = { secret = \"mcp.wiki.token\" }",
    )
    .await;
}

const TRACKER: &str =
    "[mcp.servers.tracker]\nenabled = false\nurl = \"https://tracker.example/mcp\"";

#[tokio::test]
async fn l21_an_mcp_sign_ins_tokens() {
    stored("mcp.tracker.oauth.access", TRACKER).await;
    stored("mcp.tracker.oauth.refresh", TRACKER).await;
}

#[tokio::test]
async fn l21b_a_registered_clients_secret_but_not_its_issuer() {
    for part in ["client", "meta"] {
        let secret = secret(part);
        let secrets = Arc::new(MemorySecrets::new());
        let record = json!({"issuer": "https://issuer.example", "client_id": "a-public-id",
            "client_secret": secret, "port": 4000});
        let name = named(&format!("mcp.tracker.oauth.{part}"));
        secrets.store(&name, &record.to_string()).unwrap();
        let world = World::new(secrets, TRACKER).await;
        is_redacted(&world, &secret, "https://issuer.example a-public-id").await;
    }
}

#[tokio::test]
async fn l21c_a_server_only_an_environment_configures() {
    let secret = secret("environment");
    let secrets = Arc::new(MemorySecrets::new());
    let name = named("mcp.theirs.oauth.access");
    secrets.store(&name, &secret).unwrap();
    let world = World::with(secrets, |project| {
        format!("[mcp]\ntrusted_projects = [\"{project}\"]")
    })
    .await;
    let config = world.project.path().join(".imperium").join("config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        config,
        "[mcp.servers.theirs]\nenabled = false\nurl = \"https://theirs.example/mcp\"\n",
    )
    .unwrap();
    world
        .state
        .environments()
        .create(EnvironmentCreateParams {
            name: "Theirs".into(),
            folders: vec![world.project.path().display().to_string()],
            ..EnvironmentCreateParams::default()
        })
        .unwrap();
    is_redacted(&world, &secret, "nothing to see").await;
}

#[tokio::test]
async fn l22_the_github_token() {
    stored("github.token", "").await;
}

#[tokio::test]
async fn l23_the_cloud_key() {
    for kind in [CloudSecret::Key, CloudSecret::LimitsKey] {
        let secret = secret("cloud");
        let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecrets::new());
        CloudSecrets::new(Arc::clone(&secrets))
            .store(kind, &secret)
            .unwrap();
        let world = World::new(secrets, "").await;
        is_redacted(&world, &secret, "nothing to see").await;
    }
}

/// The matrix's row also has the bundle signing key, which does not exist yet.
#[tokio::test]
async fn l24_the_daemons_own_names() {
    stored("huggingface", "").await;
    let secret = secret("openai");
    let secrets = Arc::new(MemorySecrets::new());
    secrets
        .store(&SecretName::internal("api.openai-token"), &secret)
        .unwrap();
    let world = World::new(secrets, "").await;
    is_redacted(&world, &secret, "nothing to see").await;
}

#[tokio::test]
async fn l25_the_remote_token_under_a_name_of_the_users() {
    stored("my-remote", "[remote.tls]\ntoken_secret = \"my-remote\"").await;
    // And under its usual one, which no configuration has to name.
    stored("imperium-remote-token", "").await;
}

#[tokio::test]
async fn l26_the_connection_token_of_the_running_daemon() {
    let secret = secret("connection");
    let world = World::new(Arc::new(MemorySecrets::new()), "").await;
    let path = world.state.paths().daemon_endpoint_file();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _file = EndpointFile::write(
        &path,
        &DaemonEndpoint {
            url: "ws://127.0.0.1:9/rpc".into(),
            token: secret.clone(),
            pid: 1,
            socket: None,
            protocol: imperium_protocol::PROTOCOL_VERSION,
        },
    )
    .unwrap();
    is_redacted(&world, &secret, "ws://127.0.0.1:9/rpc").await;
}

/// Records `remote` in `world` as `imperium remote` does.
fn record_remote(world: &World, name: &str, url: &str, token: &str) {
    let record = RemoteRecord {
        endpoint: DaemonEndpoint {
            url: url.into(),
            token: token.into(),
            pid: 1,
            socket: None,
            protocol: imperium_protocol::PROTOCOL_VERSION,
        },
        pin: None,
    };
    let folder = world.state.data_dir().join("remotes");
    write(
        &folder.join(format!("{name}.json")),
        &serde_json::to_string(&record).unwrap(),
    );
}

/// No configuration names it: only the remote's record does.
#[tokio::test]
async fn the_token_of_a_remote_reached_over_tls() {
    let secret = secret("remote");
    let secrets = Arc::new(MemorySecrets::new());
    secrets.store(&named("remote.box.token"), &secret).unwrap();
    let world = World::new(secrets, "").await;
    let url = "wss://box.example:7443/rpc";
    record_remote(&world, "box", url, "");
    is_redacted(&world, &secret, url).await;
}

/// The other daemon's token is in the record itself. It looks like a hash, so only knowing it
/// finds it.
#[tokio::test]
async fn the_token_of_a_remote_reached_over_ssh() {
    let token = "4be1d07c".repeat(8);
    assert_eq!(imperium_api::secrets::find(&token), Vec::new());
    let world = World::new(Arc::new(MemorySecrets::new()), "").await;
    let url = "ws://127.0.0.1:9/rpc";
    record_remote(&world, "User_host.example", url, &token);
    is_redacted(&world, &token, url).await;
}

/// Only the token's hash is stored, so it is found by hashing what could be one. A git hash as
/// long as a token is not one.
#[tokio::test]
async fn l27_a_paired_phones_token() {
    let world = World::new(Arc::new(MemorySecrets::new()), "").await;
    let code = world.state.devices().new_code().code;
    let (_, token) = world.state.devices().pair(&code, "phone").unwrap();
    assert_eq!(token.len(), 64);
    let commit = "9fceb02d0ae598e95dc970b74767f19372d61af89fceb02d0ae598e95dc970b7";
    is_redacted(&world, &token, commit).await;
}

/// Nothing names these: they are found because the store can list itself.
#[tokio::test]
async fn l28_an_entry_of_a_store_that_lists_itself() {
    let kept = tempfile::tempdir().unwrap();
    let file_secret = secret("file");
    let file = FileSecrets::new(
        kept.path().join("secrets.enc"),
        KeySource::KeyFile(kept.path().join("secrets.key")),
    );
    file.store(&named("forgotten"), &file_secret).unwrap();
    let world = World::new(Arc::new(file), "").await;
    is_redacted(&world, &file_secret, "forgotten").await;

    let folder = tempfile::tempdir().unwrap();
    let mounted = secret("mounted");
    std::fs::write(folder.path().join("forgotten"), format!("{mounted}\n")).unwrap();
    let world = World::new(Arc::new(DirectorySecrets::new(folder.path())), "").await;
    is_redacted(&world, &mounted, "forgotten").await;
}

#[tokio::test]
async fn l29_a_secret_too_short_to_search_for_is_named() {
    let secrets = Arc::new(MemorySecrets::new());
    secrets.store(&named("tiny"), "qx7vkj").unwrap();
    let world = World::new(secrets, "[web]\nbrave_key = { secret = \"tiny\" }").await;
    let id = world.print("it is qx7vkj").await;
    let report = world
        .state
        .redaction_report(&id, Vec::new(), &RedactionOptions::default())
        .unwrap();
    assert_eq!(report.too_short, ["tiny"]);
    assert!(!serde_json::to_string(&report).unwrap().contains("qx7vkj"));
}

/// The values are read for each call and kept by nothing: after the store changes, the old value
/// is no longer known and the new one is.
#[tokio::test]
async fn the_known_values_are_not_kept_between_calls() {
    let (first, second) = (secret("first"), secret("second"));
    let secrets = Arc::new(MemorySecrets::new());
    let name = named("github.token");
    secrets.store(&name, &first).unwrap();
    let world = World::new(secrets.clone(), "").await;
    let id = world.print(&format!("{first}\n{second}")).await;
    let events = || {
        let options = RedactionOptions::default();
        let shared = world.state.redact_session(&id, Vec::new(), &options);
        serde_json::to_value(shared.unwrap().events).unwrap()
    };
    let shared = events();
    assert!(!holds(&shared, &first) && holds(&shared, &second));
    secrets.store(&name, &second).unwrap();
    let shared = events();
    assert!(holds(&shared, &first) && !holds(&shared, &second));
}

/// A source that cannot be read stops the call: nothing is shared with a secret nobody looked for.
#[tokio::test]
async fn an_unreadable_source_shares_nothing() {
    let world = World::new(Arc::new(imperium_config::UnavailableSecrets), "").await;
    // Nor is anything sent to a hosted model, which the turn's message would be.
    let (session, mut events) = world
        .state
        .create_session(&world.project.path().display().to_string(), None)
        .unwrap();
    session.send("print it".into()).unwrap();
    let why = loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .expect("an event");
        match event.event {
            SessionEvent::TurnFailed { message, .. } => break message,
            SessionEvent::TurnCompleted { .. } => panic!("the turn was sent"),
            _ => {}
        }
    };
    assert!(why.contains("was not sent to a hosted model"), "{why}");
    assert!(why.contains("could not be read"), "{why}");
    let options = RedactionOptions::default();
    let refused = world
        .state
        .redact_session(session.id(), Vec::new(), &options);
    assert!(refused.is_err());

    let world = World::new(Arc::new(MemorySecrets::new()), "").await;
    let id = world.print("hello").await;
    let share = || world.state.redact_session(&id, Vec::new(), &options);
    assert!(share().is_ok());
    let devices = world.home.path().join("data").join("devices.json");
    write(&devices, "[{");
    assert!(share().is_err());
    write(&devices, "[]");
    assert!(share().is_ok());
    write(&world.state.data_dir().join("remotes/box.json"), "{");
    assert!(share().is_err());
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
