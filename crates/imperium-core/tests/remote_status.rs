//! What `remote.status` (the indicator) and `cloud.status` say about the account: only that of
//! the key that is stored, against the fake gateway.
//!
//! The built-in host is process-wide (`cloud_host::set_test_default`), so the tests here run one
//! at a time.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use imperium_cloud_client::key::{ApiKey, KeyKind};
use imperium_cloud_fake::FakeCloud;
use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
use imperium_core::{Connection, DaemonState, OpenUrl};
use imperium_protocol::jsonrpc::Outcome;
use serde_json::{Value, json};

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const EMAIL: &str = "tester@example.test";

/// Stands in for the system browser: loads the authorization page, whose redirect reaches the
/// sign-in's loopback listener.
#[derive(Debug)]
struct Browser;

impl OpenUrl for Browser {
    fn open(&self, url: &str) -> Result<(), String> {
        let url = url.to_string();
        tokio::spawn(async move {
            let _ = reqwest::get(&url).await;
        });
        Ok(())
    }
}

struct Daemon {
    state: Arc<DaemonState>,
    secrets: Arc<MemorySecrets>,
    paths: Paths,
    _home: tempfile::TempDir,
}

fn daemon() -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[workflow]\nenabled = false\n[memory]\nenabled = false\n",
    )
    .unwrap();
    let settings = imperium_config::load(&paths, None, Vec::new())
        .unwrap()
        .settings()
        .unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    let state = DaemonState::with_secrets(paths.clone(), settings, None, secrets.clone());
    state.cloud().set_opener_for_tests(Arc::new(Browser));
    // One notice read at sign-in and no further one within a test.
    state.cloud().set_timing_for_tests(
        Duration::from_secs(20),
        Duration::from_secs(3600),
        Duration::from_millis(100),
    );
    // The link is never started here: the relay only has to be named for remote access to be on.
    state
        .remote()
        .set_relay_for_tests("relay.test", "ws://127.0.0.1:1/v1/daemon");
    Daemon {
        state,
        secrets,
        paths,
        _home: home,
    }
}

impl Daemon {
    fn app(&self) -> Connection {
        let mut connection = Connection::new(Arc::clone(&self.state)).as_desktop_app_for_tests();
        let hello = json!({"client": {"name": "test", "version": "0"},
            "protocol": imperium_protocol::PROTOCOL_VERSION});
        let handled = common::rpc::request(&mut connection, 0, "system.handshake", hello);
        assert!(matches!(
            handled.response.unwrap().outcome,
            Outcome::Result(_)
        ));
        connection
    }

    fn store_key(&self, key: &str) {
        CloudSecrets::new(Arc::clone(&self.secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, key)
            .unwrap();
    }
}

async fn ok(connection: &mut Connection, method: &str, params: Value) -> Value {
    match common::rpc::response_20(connection, 1, method, params)
        .await
        .outcome
    {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

async fn start_fake() -> FakeCloud {
    let fake = FakeCloud::start().await;
    imperium_api::cloud_host::set_test_default(&fake.url());
    fake
}

/// Signs in by the loopback flow and confirms the account.
async fn sign_in(connection: &mut Connection) {
    let started = ok(
        connection,
        "cloud.sign_in_start",
        json!({"flow": "loopback", "accepted_disclosure": true}),
    )
    .await;
    let id = started["sign_in_id"].as_str().unwrap().to_string();
    for _ in 0..400 {
        let polled = ok(connection, "cloud.sign_in_poll", json!({"sign_in_id": id})).await;
        if polled["state"] == "awaiting_confirmation" {
            let done = ok(
                connection,
                "cloud.sign_in_poll",
                json!({"sign_in_id": id, "confirm": true}),
            )
            .await;
            assert_eq!(done["state"], "signed_in", "{done}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the sign-in never reached its confirmation");
}

/// With the stored key replaced by another one, the indicator and `cloud.status` stop naming the
/// earlier account at once; remote access stays on and keeps the computer's fingerprint.
#[tokio::test]
async fn a_replaced_key_is_shown_without_the_earlier_keys_account() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon();
    let mut app = daemon.app();
    sign_in(&mut app).await;
    let before = ok(&mut app, "remote.enable", json!({})).await;
    assert_eq!(before["account_email"], EMAIL, "{before}");
    let cloud = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(cloud["account"]["email"], EMAIL, "{cloud}");

    daemon.store_key(fake.test_key().expose_secret());

    let after = ok(&mut app, "remote.status", json!({})).await;
    assert_eq!(after["on"], true, "{after}");
    assert_eq!(after["account_email"], Value::Null, "{after}");
    assert_eq!(after["fingerprint"], before["fingerprint"], "{after}");
    let cloud = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(cloud["signed_in"], true, "{cloud}");
    assert_eq!(cloud["account"], Value::Null, "{cloud}");
}

/// The same with the gateway gone: on, no email, the computer's fingerprint.
#[tokio::test]
async fn with_the_gateway_down_a_replaced_key_shows_on_with_an_unknown_account() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon();
    let mut app = daemon.app();
    sign_in(&mut app).await;
    let before = ok(&mut app, "remote.enable", json!({})).await;
    assert_eq!(before["account_email"], EMAIL, "{before}");
    let other = fake.test_key().expose_secret().to_string();
    drop(fake);

    daemon.store_key(&other);

    let after = ok(&mut app, "remote.status", json!({})).await;
    assert_eq!(after["on"], true, "{after}");
    assert_eq!(after["account_email"], Value::Null, "{after}");
    assert!(after["fingerprint"].is_string(), "{after}");
    assert_eq!(after["fingerprint"], before["fingerprint"], "{after}");
}

/// Against a gateway that accepts and never answers, `remote.status` still answers at once from
/// what is stored, and repeated calls ask the gateway at most once.
#[tokio::test]
async fn remote_status_answers_without_the_gateway() {
    let _one = ONE_AT_A_TIME.lock().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    imperium_api::cloud_host::set_test_default(&format!(
        "http://{}",
        listener.local_addr().unwrap()
    ));
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            held.push(stream);
        }
    });
    let daemon = daemon();
    // The record of an earlier key, and another key in the secret store.
    let earlier = ApiKey::from_body(KeyKind::Test, &"a".repeat(32)).unwrap();
    let other = ApiKey::from_body(KeyKind::Test, &"b".repeat(32)).unwrap();
    assert_ne!(earlier.to_string(), other.to_string());
    let dir = daemon.paths.data_dir().join("cloud");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("account.json"),
        json!({"email": EMAIL, "provider": "google", "key_hint": earlier.to_string()}).to_string(),
    )
    .unwrap();
    daemon.store_key(other.expose_secret());
    let mut app = daemon.app();

    for _ in 0..5 {
        let status = tokio::time::timeout(
            Duration::from_secs(5),
            ok(&mut app, "remote.status", json!({})),
        )
        .await
        .expect("remote.status waits for nothing");
        assert_eq!(status["account_email"], Value::Null, "{status}");
    }
    assert!(asked.load(Ordering::SeqCst) <= 1, "{asked:?}");
}
