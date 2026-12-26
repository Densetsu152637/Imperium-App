//! The Imperium Cloud model catalogue and the picker's add, through the daemon, against the fake
//! gateway.
//!
//! The built-in host is process-wide (`cloud_host::set_test_default`), so the tests here run one
//! at a time.

mod common;

use std::sync::Arc;
use std::time::Duration;

use imperium_cloud_client::currency::{Currency, has_bare_dollar};
use imperium_cloud_client::routes;
use imperium_cloud_fake::{FakeCloud, FakeConfig};
use imperium_config::{
    CloudSecret, CloudSecrets, Location, MemorySecrets, Paths, SecretStore, Tier,
};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, codes};
use serde_json::{Value, json};

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Daemon {
    state: Arc<DaemonState>,
    secrets: Arc<MemorySecrets>,
    paths: Paths,
    _home: tempfile::TempDir,
}

/// A daemon whose user config starts with a comment; signed in to `fake` (the key in the
/// keychain and `[endpoints.imperium]` in the config, as sign-in leaves them) when it is given.
fn daemon(signed_in_to: Option<&FakeCloud>) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    let endpoint = if signed_in_to.is_some() {
        "[endpoints.imperium]\nkind = \"imperium\"\napi_key = { secret = \"imperium.cloud\" }\n"
    } else {
        ""
    };
    std::fs::write(
        paths.user_config_file(),
        format!("# mine\n[workflow]\nenabled = false\n[memory]\nenabled = false\n{endpoint}"),
    )
    .unwrap();
    let settings = imperium_config::load(&paths, None, Vec::new())
        .unwrap()
        .settings()
        .unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    if let Some(fake) = signed_in_to {
        CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, fake.test_key().expose_secret())
            .unwrap();
    }
    let state = DaemonState::with_secrets(
        paths.clone(),
        settings,
        None,
        Arc::clone(&secrets) as Arc<dyn SecretStore>,
    );
    // Fetches are never coalesced unless a test asks.
    state.cloud().set_catalogue_gap_for_tests(Duration::ZERO);
    Daemon {
        state,
        secrets,
        paths,
        _home: home,
    }
}

impl Daemon {
    fn app(&self) -> Connection {
        handshaken(Connection::new(Arc::clone(&self.state)).as_desktop_app_for_tests())
    }

    fn token_holder(&self) -> Connection {
        handshaken(Connection::new(Arc::clone(&self.state)))
    }

    fn phone(&self) -> Connection {
        handshaken(Connection::restricted(
            Arc::clone(&self.state),
            vec!["system.handshake", "cloud.catalogue"],
        ))
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.paths.user_config_file()).unwrap_or_default()
    }

    fn cache(&self) -> std::path::PathBuf {
        self.paths.data_dir().join("cloud").join("catalogue.json")
    }
}

fn handshaken(mut connection: Connection) -> Connection {
    let frame = json!({"jsonrpc": "2.0", "id": 0, "method": "system.handshake", "params": {
        "client": {"name": "test", "version": "0"},
        "protocol": imperium_protocol::PROTOCOL_VERSION,
    }});
    let handled = connection.handle_text(&frame.to_string());
    assert!(matches!(
        handled.response.unwrap().outcome,
        Outcome::Result(_)
    ));
    connection
}

async fn call(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = common::rpc::request(connection, 1, method, params);
    let response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(later)) => later.await,
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

async fn ok(connection: &mut Connection, method: &str, params: Value) -> Value {
    call(connection, method, params)
        .await
        .unwrap_or_else(|error| panic!("{method}: {error:?}"))
}

async fn start_fake(config: FakeConfig) -> FakeCloud {
    let fake = FakeCloud::start_with(config).await;
    imperium_api::cloud_host::set_test_default(&fake.url());
    fake
}

fn model<'a>(answer: &'a Value, id: &str) -> &'a Value {
    answer["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == id)
        .unwrap_or_else(|| panic!("{id} is not in {answer}"))
}

/// Signed out, the catalogue asks the gateway nothing, answers empty, and shows no cache left
/// from an earlier sign-in; the add is refused.
#[tokio::test]
async fn signed_out_the_catalogue_is_empty_and_the_gateway_is_not_asked() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let daemon = daemon(None);
    // A cache an earlier sign-in left behind is not shown.
    std::fs::create_dir_all(daemon.cache().parent().unwrap()).unwrap();
    std::fs::write(
        daemon.cache(),
        json!({"fetched_at_ms": 1, "key_hint": "imk_test_...abcd", "models": []}).to_string(),
    )
    .unwrap();
    let mut app = daemon.app();
    for opened in [false, true] {
        let answer = ok(&mut app, "cloud.catalogue", json!({"opened": opened})).await;
        assert_eq!(answer["signed_in"], false, "{answer}");
        assert_eq!(answer["models"], json!([]));
        assert_eq!(answer["error"], Value::Null);
    }
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
    let added = call(
        &mut app,
        "cloud.add_model",
        json!({"id": "anthropic/claude-test", "tier": "strong"}),
    )
    .await;
    assert_eq!(added.unwrap_err().code, codes::INVALID_PARAMS);
    assert!(fake.requests().is_empty());
}

/// Signed in, the catalogue is fetched, cached at `<data>/cloud/catalogue.json` (never holding the
/// key), reused for an hour, fetched again when the panel or picker opens (not within the gap
/// between two fetches), and again once the cache is an hour old.
#[tokio::test]
async fn the_catalogue_is_cached_and_refetched_when_opened_or_after_an_hour() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let daemon = daemon(Some(&fake));
    let mut app = daemon.app();
    let fetches = || fake.requests_to(routes::MODELS).len();

    let first = ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(first["signed_in"], true);
    assert_eq!(first["models"].as_array().unwrap().len(), 3, "{first}");
    assert_eq!(first["stale"], false);
    assert_eq!(first["currency"], "USD");
    assert_eq!(fetches(), 1);
    let cached = std::fs::read_to_string(daemon.cache()).unwrap();
    assert!(
        !cached.contains(fake.test_key().expose_secret()),
        "the cache holds the key"
    );

    // Not opened: the cache answers, however often it is asked.
    for _ in 0..3 {
        ok(&mut app, "cloud.catalogue", json!({})).await;
    }
    assert_eq!(fetches(), 1);

    // Opened: fetched again.
    ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(fetches(), 2);

    // Opened in a loop within the gap between fetches (a phone may call it): one fetch.
    daemon
        .state
        .cloud()
        .set_catalogue_gap_for_tests(Duration::from_secs(3600));
    for _ in 0..5 {
        ok(
            &mut daemon.phone(),
            "cloud.catalogue",
            json!({"opened": true}),
        )
        .await;
    }
    assert_eq!(fetches(), 2);

    // An hour old: fetched again though not opened (once the gap since the last attempt is over).
    daemon
        .state
        .cloud()
        .set_catalogue_gap_for_tests(Duration::ZERO);
    let mut file: Value =
        serde_json::from_str(&std::fs::read_to_string(daemon.cache()).unwrap()).unwrap();
    let now = imperium_api::time::unix_ms();
    file["fetched_at_ms"] = json!(now - 3_600_001);
    std::fs::write(daemon.cache(), file.to_string()).unwrap();
    ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(fetches(), 3);
    ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(fetches(), 3);

    // A cache made under another key is not used: a different key fetches.
    let mut file: Value =
        serde_json::from_str(&std::fs::read_to_string(daemon.cache()).unwrap()).unwrap();
    file["key_hint"] = json!("imk_test_...zzzz");
    std::fs::write(daemon.cache(), file.to_string()).unwrap();
    ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(fetches(), 4);
}

/// Revokes the fake's test key at the gateway, so every later request is answered `401`.
async fn revoke(fake: &FakeCloud) {
    let answer = reqwest::Client::new()
        .post(format!("{}{}", fake.url(), routes::REVOKE_SELF))
        .bearer_auth(fake.test_key().expose_secret())
        .send()
        .await
        .unwrap();
    assert!(answer.status().is_success());
}

/// When the gateway refuses, the earlier catalogue is answered, marked stale, with the reason;
/// with no earlier one the answer is empty with the reason.
#[tokio::test]
async fn a_failed_fetch_answers_the_earlier_catalogue_as_stale() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let daemon = daemon(Some(&fake));
    let mut app = daemon.app();
    let fresh = ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(fresh["models"].as_array().unwrap().len(), 3);
    revoke(&fake).await;
    let stale = ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(stale["stale"], true, "{stale}");
    assert_eq!(stale["models"].as_array().unwrap().len(), 3);
    assert!(
        stale["error"].as_str().unwrap().contains("sign in again"),
        "{stale}"
    );
    // Without an earlier catalogue there is nothing to show but the reason.
    let fresh_daemon = self::daemon(Some(&fake));
    let none = ok(&mut fresh_daemon.app(), "cloud.catalogue", json!({})).await;
    assert_eq!(none["models"], json!([]));
    assert_eq!(none["stale"], false);
    assert!(none["error"].as_str().is_some(), "{none}");
}

/// A gateway that refuses is not asked again inside the gap, whoever asks: the gap counts from the
/// last attempt, not from the last success, so a failing fetch (here a `401`; a `429` or `5xx`
/// is the same to the daemon) with or without an earlier catalogue is not a stream of requests.
#[tokio::test]
async fn a_failed_fetch_is_not_retried_inside_the_gap() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let fetches = || fake.requests_to(routes::MODELS).len();

    // No catalogue yet.
    let none = daemon(Some(&fake));
    none.state
        .cloud()
        .set_catalogue_gap_for_tests(Duration::from_secs(3600));
    revoke(&fake).await;
    let mut phone = none.phone();
    let first = ok(&mut phone, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(fetches(), 1);
    assert_eq!(first["models"], json!([]));
    let reason = first["error"].as_str().expect("a reason").to_string();
    let second = ok(&mut phone, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(fetches(), 1, "the failed fetch was repeated");
    assert_eq!(second["error"].as_str(), Some(reason.as_str()));

    // An earlier, expired catalogue: still one attempt, and it is answered stale.
    let fake = start_fake(FakeConfig::default()).await;
    let fetches = || fake.requests_to(routes::MODELS).len();
    let with_cache = daemon(Some(&fake));
    let mut app = with_cache.app();
    ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(fetches(), 1);
    let mut file: Value =
        serde_json::from_str(&std::fs::read_to_string(with_cache.cache()).unwrap()).unwrap();
    file["fetched_at_ms"] = json!(imperium_api::time::unix_ms() - 3_600_001);
    std::fs::write(with_cache.cache(), file.to_string()).unwrap();
    revoke(&fake).await;
    // Gap not yet set: the expired cache is fetched again, and the gateway refuses.
    let failed = ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(fetches(), 2, "{failed}");
    assert_eq!(failed["stale"], true);
    // Inside the gap: no further attempt, the same stale answer with the same reason.
    with_cache
        .state
        .cloud()
        .set_catalogue_gap_for_tests(Duration::from_secs(3600));
    for _ in 0..3 {
        let held = ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
        assert_eq!(held["stale"], true, "{held}");
        assert_eq!(held["models"].as_array().unwrap().len(), 3);
        assert_eq!(held["error"], failed["error"]);
    }
    assert_eq!(fetches(), 2, "the failed fetch was repeated");
}

/// A refusal under one key does not hold back, or show itself to, another key inside the gap.
#[tokio::test]
async fn a_new_key_is_not_held_back_by_the_old_keys_failure() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let fetches = || fake.requests_to(routes::MODELS).len();
    let daemon = daemon(Some(&fake));
    daemon
        .state
        .cloud()
        .set_catalogue_gap_for_tests(Duration::from_secs(3600));
    revoke(&fake).await;
    let mut app = daemon.app();
    let under_a = ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    assert!(under_a["error"].as_str().is_some(), "{under_a}");
    ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(fetches(), 1);

    // Another key (the user signed in again): fetched at once, whatever key A's attempt was.
    let key_b = imperium_cloud_client::key::ApiKey::from_body(
        imperium_cloud_client::key::KeyKind::Test,
        "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    )
    .unwrap();
    CloudSecrets::new(Arc::clone(&daemon.secrets) as Arc<dyn SecretStore>)
        .store(CloudSecret::Key, key_b.expose_secret())
        .unwrap();
    ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(
        fetches(),
        2,
        "the new key was held back by the old key's failure"
    );
    // And B's own failure now holds B back.
    ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    assert_eq!(fetches(), 2);
}

/// Prices are shown with the account's currency symbol, `A$` or `US$`, never a bare `$`, and the
/// data policy of every provider route comes with the model.
#[tokio::test]
async fn prices_carry_their_currency_and_data_policy_comes_with_each_model() {
    let _one = ONE_AT_A_TIME.lock().await;
    for (currency, symbol) in [(Currency::Aud, "A$"), (Currency::Usd, "US$")] {
        let fake = start_fake(FakeConfig {
            currency,
            ..FakeConfig::default()
        })
        .await;
        let daemon = daemon(Some(&fake));
        let answer = ok(
            &mut daemon.app(),
            "cloud.catalogue",
            json!({"opened": true}),
        )
        .await;
        assert_eq!(answer["currency"], currency.code());
        let claude = model(&answer, "anthropic/claude-test");
        assert_eq!(claude["pricing"]["input_display"], format!("{symbol}3.00"));
        assert_eq!(
            claude["pricing"]["output_display"],
            format!("{symbol}15.00")
        );
        assert_eq!(
            claude["pricing"]["cached_input_display"],
            format!("{symbol}0.30")
        );
        for model in answer["models"].as_array().unwrap() {
            for field in [
                "input_display",
                "cached_input_display",
                "output_display",
                "reasoning_display",
            ] {
                let shown = model["pricing"][field].as_str().unwrap();
                assert!(shown.starts_with(symbol), "{shown}");
                assert!(!has_bare_dollar(shown), "{shown}");
            }
        }
        let route = &claude["data_policy"][0];
        assert_eq!(route["provider"], "anthropic");
        assert_eq!(route["trains_on_data"], false);
        assert_eq!(route["zdr"], true);
        assert_eq!(route["retention_days"], 0);
        assert_eq!(route["regions"], json!(["us", "eu"]));
        let community = model(&answer, "community/open-test");
        assert_eq!(community["data_policy"][0]["trains_on_data"], true);
        assert_eq!(community["data_policy"][0]["retention_days"], 30);
    }
}

/// The picker's add writes a valid `[[models.catalog]]` row (`location = "cloud"`, the chosen
/// tier, tags from the capabilities, the context window) that the config loader reads back, keeps
/// the file's comments, makes the model routable in the running daemon, and is refused twice.
#[tokio::test]
async fn adding_a_model_writes_a_row_the_config_loader_reads_back() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let daemon = daemon(Some(&fake));
    let mut app = daemon.app();
    let answer = ok(&mut app, "cloud.catalogue", json!({"opened": true})).await;
    let claude = model(&answer, "anthropic/claude-test");
    assert_eq!(claude["added"], false);
    assert_eq!(claude["spec"], "imperium:anthropic/claude-test");
    assert_eq!(claude["suggested_tier"], "strong");
    assert_eq!(claude["tags"], json!(["vision", "reasoning"]));
    assert_eq!(model(&answer, "community/open-test")["tags"], json!([]));
    assert_eq!(
        model(&answer, "community/open-test")["suggested_tier"],
        "basic"
    );

    let added = ok(
        &mut app,
        "cloud.add_model",
        json!({"id": "anthropic/claude-test", "tier": "frontier"}),
    )
    .await;
    assert_eq!(added["row_id"], "claude-test");
    assert_eq!(added["spec"], "imperium:anthropic/claude-test");

    // The file loads back through the real loader.
    let config = daemon.config();
    assert!(config.starts_with("# mine"), "{config}");
    assert!(!config.contains("imk_"), "{config}");
    let settings = imperium_config::load(&daemon.paths, None, Vec::new())
        .unwrap()
        .settings()
        .unwrap();
    let row = settings
        .models
        .catalog
        .iter()
        .find(|row| row.id == "claude-test")
        .expect("the row is in the file");
    assert_eq!(row.spec, "imperium:anthropic/claude-test");
    assert_eq!(row.location, Location::Cloud);
    assert_eq!(row.tier, Tier::Frontier);
    assert_eq!(row.tags, ["vision", "reasoning"]);
    assert_eq!(row.context_window, Some(200_000));
    assert!(row.enabled);
    // The running daemon has it too, and the model table lists it.
    assert!(
        daemon
            .state
            .settings()
            .models
            .catalog
            .iter()
            .any(|row| row.id == "claude-test")
    );
    let table = ok(&mut app, "models.list", json!({})).await;
    assert!(
        table["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["spec"] == "imperium:anthropic/claude-test"
                && row["location"] == "cloud"
                && row["tier"] == "frontier"),
        "{table}"
    );

    // Shown as added; adding it again, an unknown model and a bad tier are refused.
    let again = ok(&mut app, "cloud.catalogue", json!({})).await;
    assert_eq!(model(&again, "anthropic/claude-test")["added"], true);
    assert_eq!(model(&again, "openai/gpt-test")["added"], false);
    let before = daemon.config();
    for params in [
        json!({"id": "anthropic/claude-test", "tier": "strong"}),
        json!({"id": "nobody/nothing", "tier": "strong"}),
        json!({"id": "openai/gpt-test", "tier": "enormous"}),
    ] {
        let refused = call(&mut app, "cloud.add_model", params.clone()).await;
        assert_eq!(refused.unwrap_err().code, codes::INVALID_PARAMS, "{params}");
    }
    assert_eq!(daemon.config(), before);
    // A model with no tools gets the `no-tools` tag; the next row id is its model name.
    let second = ok(
        &mut app,
        "cloud.add_model",
        json!({"id": "openai/gpt-test", "tier": "standard"}),
    )
    .await;
    assert_eq!(second["row_id"], "gpt-test");
}

/// Only the user's own call adds a model (the desktop app, or a process of theirs on the local
/// socket): a plain token holder, a mod's page and a paired phone get `-32005` and the config is
/// not touched; a paired phone may read the catalogue.
#[tokio::test]
async fn only_the_users_own_call_adds_a_model() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake(FakeConfig::default()).await;
    let daemon = daemon(Some(&fake));
    ok(
        &mut daemon.app(),
        "cloud.catalogue",
        json!({"opened": true}),
    )
    .await;
    let before = daemon.config();
    let mut phone = handshaken(Connection::restricted(
        Arc::clone(&daemon.state),
        vec!["system.handshake", "cloud.catalogue", "cloud.add_model"],
    ));
    for (who, mut connection) in [
        ("a token holder", daemon.token_holder()),
        ("a paired phone", daemon.phone()),
    ] {
        let refused = call(
            &mut connection,
            "cloud.add_model",
            json!({"id": "anthropic/claude-test", "tier": "strong"}),
        )
        .await;
        assert_eq!(refused.unwrap_err().code, codes::FORBIDDEN, "{who}");
        let read = call(&mut connection, "cloud.catalogue", json!({})).await;
        assert_eq!(
            read.unwrap()["models"].as_array().unwrap().len(),
            3,
            "{who}"
        );
    }
    // Even a phone scoped to the method is refused by the gate itself.
    let refused = call(
        &mut phone,
        "cloud.add_model",
        json!({"id": "anthropic/claude-test", "tier": "strong"}),
    )
    .await;
    assert_eq!(refused.unwrap_err().code, codes::FORBIDDEN);
    // An agent's command (it carries the spawn mark) on the local socket is refused too.
    let mut agent = agents_command();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let now = imperium_api::time::unix_ms() / 1000;
    let mut agents =
        handshaken(Connection::new(Arc::clone(&daemon.state)).with_peer(Some((agent.id(), now))));
    let refused = call(
        &mut agents,
        "cloud.add_model",
        json!({"id": "anthropic/claude-test", "tier": "strong"}),
    )
    .await;
    let _ = agent.kill();
    let _ = agent.wait();
    assert_eq!(
        refused.unwrap_err().code,
        codes::FORBIDDEN,
        "an agent's command"
    );
    assert_eq!(daemon.config(), before);
}

/// A command an agent ran (it carries the spawn mark), on the local socket.
fn agents_command() -> std::process::Child {
    let mut program = if cfg!(windows) {
        let mut program = std::process::Command::new("ping");
        program.args(["-n", "6", "127.0.0.1"]);
        program
    } else {
        let mut program = std::process::Command::new("sleep");
        program.arg("5");
        program
    };
    program
        .env(imperium_tools::SPAWNED_MARK, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}
