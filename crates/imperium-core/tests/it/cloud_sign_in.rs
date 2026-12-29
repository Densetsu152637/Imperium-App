//! Imperium Cloud sign-in, key handling and gates through the daemon,
//! against the fake gateway.
//!
//! The built-in host is process-wide (`cloud_host::set_test_default`), so the tests here run one
//! at a time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use imperium_cloud_client::routes;
use imperium_cloud_fake::{AuthorizeOutcome, DeviceOutcome, FakeCloud};
use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
use imperium_core::{Connection, DaemonState, OpenUrl};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, codes};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use serde_json::{Value, json};

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Stands in for the system browser: records what it was asked to open and, when `follow` is
/// set, loads the page as a browser would (following the authorization page's redirect to the
/// loopback listener).
#[derive(Debug, Default)]
struct Browser {
    opened: Mutex<Vec<String>>,
    follow: AtomicBool,
}

impl OpenUrl for Browser {
    fn open(&self, url: &str) -> Result<(), String> {
        self.opened.lock().unwrap().push(url.to_string());
        if self.follow.load(Ordering::SeqCst) {
            let url = url.to_string();
            tokio::spawn(async move {
                let _ = reqwest::get(&url).await;
            });
        }
        Ok(())
    }
}

impl Browser {
    fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }
}

struct Daemon {
    state: Arc<DaemonState>,
    secrets: Arc<MemorySecrets>,
    browser: Arc<Browser>,
    paths: Paths,
    _home: tempfile::TempDir,
}

fn daemon(server: bool) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "# mine\n[workflow]\nenabled = false\n[memory]\nenabled = false\n",
    )
    .unwrap();
    let mut settings = imperium_config::load(&paths, None, Vec::new())
        .unwrap()
        .settings()
        .unwrap();
    settings.daemon.server = server;
    let secrets = Arc::new(MemorySecrets::new());
    let state = DaemonState::with_secrets(paths.clone(), settings, None, secrets.clone());
    let browser = Arc::new(Browser::default());
    state
        .cloud()
        .set_opener_for_tests(Arc::clone(&browser) as Arc<dyn OpenUrl>);
    state.cloud().set_timing_for_tests(
        Duration::from_secs(20),
        Duration::from_millis(200),
        Duration::from_millis(100),
    );
    Daemon {
        state,
        secrets,
        browser,
        paths,
        _home: home,
    }
}

impl Daemon {
    /// A connection from the desktop app (the test stand-in for its identity check).
    fn app(&self) -> Connection {
        handshaken(Connection::new(Arc::clone(&self.state)).as_desktop_app_for_tests())
    }

    fn cloud_secrets(&self) -> CloudSecrets {
        CloudSecrets::new(Arc::clone(&self.secrets) as Arc<dyn SecretStore>)
    }

    fn stored_key(&self) -> Option<String> {
        self.cloud_secrets().load(CloudSecret::Key).unwrap()
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.paths.user_config_file()).unwrap_or_default()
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

/// Calls `method`, waiting for a deferred reply.
async fn call(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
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

/// Polls a sign-in until it is in `want`.
async fn poll_until(connection: &mut Connection, id: &str, want: &str) -> Value {
    for _ in 0..400 {
        let polled = ok(connection, "cloud.sign_in_poll", json!({"sign_in_id": id})).await;
        if polled["state"] == want {
            return polled;
        }
        assert!(
            polled["state"] == "pending" || polled["state"] == "awaiting_confirmation",
            "wanted {want}, got {polled}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the sign-in never reached {want}");
}

async fn start_fake() -> FakeCloud {
    let fake = FakeCloud::start().await;
    imperium_api::cloud_host::set_test_default(&fake.url());
    fake
}

/// The port of the loopback redirect an authorization URL names.
fn redirect_port(url: &str) -> u16 {
    let encoded = url
        .split('&')
        .find_map(|pair| pair.strip_prefix("redirect_uri="))
        .or_else(|| {
            url.split('?')
                .nth(1)?
                .split('&')
                .find_map(|pair| pair.strip_prefix("redirect_uri="))
        })
        .unwrap();
    let uri = imperium_cloud_client::oauth::percent_decode(encoded).unwrap();
    assert!(
        imperium_cloud_client::oauth::is_loopback_redirect(&uri),
        "{uri}"
    );
    assert!(
        uri.starts_with("http://127.0.0.1:") && uri.ends_with("/oauth/callback"),
        "{uri}"
    );
    uri["http://127.0.0.1:".len()..uri.len() - "/oauth/callback".len()]
        .parse()
        .unwrap()
}

/// Sends one raw request to the loopback listener; its status line.
async fn knock(port: u16, target: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let request = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer).await;
    answer.lines().next().unwrap_or_default().to_string()
}

/// Signs in by the loopback flow through `connection` and stops at the confirmation.
async fn loopback_until_confirmation(
    daemon: &Daemon,
    connection: &mut Connection,
) -> (String, Value) {
    daemon.browser.follow.store(true, Ordering::SeqCst);
    let started = ok(
        connection,
        "cloud.sign_in_start",
        json!({"flow": "loopback", "accepted_disclosure": true}),
    )
    .await;
    let id = started["sign_in_id"].as_str().unwrap().to_string();
    let polled = poll_until(connection, &id, "awaiting_confirmation").await;
    (id, polled)
}

/// Sign-in against the fake by the loopback flow: the authorization page opens in the system
/// browser (the daemon's URL opener, never the Browser panel), nothing is stored until the user
/// confirms the email and provider the token response named, and then the key is in the
/// keychain under `imperium.cloud` (through `CloudSecrets` only) while `config.toml` holds only
/// the reference.
#[tokio::test]
async fn loopback_sign_in_opens_the_system_browser_and_stores_only_after_confirmation() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let config_before = daemon.config();
    let (id, polled) = loopback_until_confirmation(&daemon, &mut app).await;
    let opened = daemon.browser.opened();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(
        opened[0].starts_with(&format!("{}{}?", fake.url(), routes::OAUTH_AUTHORIZE)),
        "{}",
        opened[0]
    );
    assert!(
        opened[0].contains("code_challenge_method=S256"),
        "{}",
        opened[0]
    );
    redirect_port(&opened[0]);
    assert_eq!(polled["account"]["email"], "tester@example.test");
    assert_eq!(polled["account"]["provider"], "google");
    // Nothing is stored before the user confirms.
    assert_eq!(daemon.stored_key(), None);
    assert_eq!(daemon.config(), config_before);
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["signed_in"], false);

    let done = ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    assert_eq!(done["state"], "signed_in", "{done}");
    let key = daemon.stored_key().expect("the key is in the keychain");
    assert!(key.starts_with("imk_test_"));
    // Confirming wrote signed default caps: 1 a session, 5 a day, 25 a month.
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["limits"]["per_session_micro"], 1_000_000);
    assert_eq!(status["limits"]["daily_micro"], 5_000_000);
    assert_eq!(status["limits"]["monthly_micro"], 25_000_000);
    // The general store refuses the name; only the cloud handle reads it.
    assert!(daemon.secrets.load(&CloudSecret::Key.name()).is_err());
    let config = daemon.config();
    assert!(config.starts_with("# mine"), "{config}");
    assert!(config.contains("[endpoints.imperium]"), "{config}");
    assert!(config.contains("kind = \"imperium\""), "{config}");
    assert!(config.contains("secret = \"imperium.cloud\""), "{config}");
    assert!(!config.contains("imk_"), "{config}");
    assert!(!config.contains("base_url"), "{config}");
    // Nothing in the data folder holds the key either.
    let cloud = daemon.paths.data_dir().join("cloud");
    for entry in std::fs::read_dir(&cloud).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains(&key), "{text}");
    }
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["signed_in"], true);
    assert_eq!(status["account"]["email"], "tester@example.test");
    let hint = status["key_hint"].as_str().unwrap();
    assert!(hint.starts_with("imk_test_...") && key.ends_with(&hint[hint.len() - 4..]));
    // The daemon's settings now have the endpoint, on the built-in host.
    let settings = daemon.state.settings();
    let endpoint = settings.endpoints.get("imperium").unwrap();
    assert_eq!(endpoint.base_url, format!("{}/v1", fake.url()));
    // A second sign-in is refused until this one signs out.
    let again = call(
        &mut app,
        "cloud.sign_in_start",
        json!({"accepted_disclosure": true}),
    )
    .await;
    assert_eq!(again.unwrap_err().code, codes::INVALID_PARAMS);
}

/// The loopback listener is on `127.0.0.1` only and at the fixed callback path; a redirect with
/// a wrong `state` (from the authorization page or from any local process) is answered `400`
/// and ignored while it keeps waiting; the first correct one is accepted and the listener
/// closes.
#[tokio::test]
async fn the_loopback_listener_ignores_a_wrong_state_and_closes_after_the_right_one() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let started = ok(
        &mut app,
        "cloud.sign_in_start",
        json!({"accepted_disclosure": true}),
    )
    .await;
    let id = started["sign_in_id"].as_str().unwrap().to_string();
    let url = started["authorization_url"].as_str().unwrap().to_string();
    assert_eq!(started["browser_opened"], true);
    let port = redirect_port(&url);
    // Not on any other address: IPv6 loopback finds nobody there.
    assert!(
        tokio::net::TcpStream::connect(("::1", port)).await.is_err(),
        "the listener answers on [::1]"
    );
    // A stray local process: a wrong state, a malformed redirect, another path.
    assert!(
        knock(port, "/oauth/callback?code=x&state=guess")
            .await
            .contains("400")
    );
    assert!(
        knock(port, "/oauth/callback?code=x&code=y&state=guess")
            .await
            .contains("400")
    );
    assert!(knock(port, "/elsewhere").await.contains("400"));
    assert!(
        knock(port, "/oauth/callback?error=access_denied&state=guess")
            .await
            .contains("400")
    );
    // The authorization page itself sends a wrong state.
    fake.script_authorize(AuthorizeOutcome::WrongState);
    let answer = reqwest::get(&url).await.unwrap();
    assert_eq!(answer.status().as_u16(), 400);
    let polled = ok(&mut app, "cloud.sign_in_poll", json!({"sign_in_id": id})).await;
    assert_eq!(polled["state"], "pending", "{polled}");
    // The right one is accepted.
    let answer = reqwest::get(&url).await.unwrap();
    assert_eq!(answer.status().as_u16(), 200);
    poll_until(&mut app, &id, "awaiting_confirmation").await;
    // And the listener is gone.
    let mut closed = false;
    for _ in 0..50 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(closed, "the listener still accepts after the sign-in");
    // Only one code was exchanged, with the PKCE verifier.
    let exchanges = fake.requests_to(routes::OAUTH_TOKEN);
    assert_eq!(exchanges.len(), 1);
    assert!(exchanges[0].body.contains("code_verifier="));
    assert_eq!(exchanges[0].status, 200);
}

/// The device flow: the code is shown, the daemon polls until the user approves it, and the key
/// is stored only after the account is confirmed.
#[tokio::test]
async fn device_sign_in_stores_the_key_after_confirmation() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    fake.script_device(DeviceOutcome::Approve);
    let started = ok(
        &mut app,
        "cloud.sign_in_start",
        json!({"flow": "device", "accepted_disclosure": true}),
    )
    .await;
    assert_eq!(started["flow"], "device");
    assert_eq!(started["user_code"].as_str().unwrap().len(), 8);
    assert!(started["verification_uri"].is_string());
    // The device flow opens no browser on this machine.
    assert!(daemon.browser.opened().is_empty());
    let id = started["sign_in_id"].as_str().unwrap().to_string();
    let polled = poll_until(&mut app, &id, "awaiting_confirmation").await;
    assert_eq!(polled["account"]["email"], "tester@example.test");
    assert_eq!(daemon.stored_key(), None);
    let done = ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    assert_eq!(done["state"], "signed_in");
    assert!(daemon.stored_key().unwrap().starts_with("imk_test_"));
    assert!(daemon.config().contains("secret = \"imperium.cloud\""));
}

/// Declining the account (or closing the dialog: the connection that started the sign-in
/// ends) revokes the key at the gateway and leaves the keychain and `config.toml` as they were,
/// for the loopback and the device flow alike.
#[tokio::test]
async fn declining_revokes_the_key_and_stores_nothing() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let config_before = daemon.config();

    // Loopback, declined.
    let mut app = daemon.app();
    let (id, _) = loopback_until_confirmation(&daemon, &mut app).await;
    let declined = ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": false}),
    )
    .await;
    assert_eq!(declined["state"], "declined");
    let revoked = fake.requests_to(routes::REVOKE_SELF);
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].status, 200);

    // Device, declined.
    fake.script_device(DeviceOutcome::Approve);
    let started = ok(
        &mut app,
        "cloud.sign_in_start",
        json!({"flow": "device", "accepted_disclosure": true}),
    )
    .await;
    let id = started["sign_in_id"].as_str().unwrap().to_string();
    poll_until(&mut app, &id, "awaiting_confirmation").await;
    let declined = ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": false}),
    )
    .await;
    assert_eq!(declined["state"], "declined");
    assert_eq!(fake.requests_to(routes::REVOKE_SELF).len(), 2);

    // Loopback, the dialog closed: the connection goes away.
    let mut closing = daemon.app();
    loopback_until_confirmation(&daemon, &mut closing).await;
    drop(closing);
    let mut revoked = 0;
    for _ in 0..100 {
        revoked = fake.requests_to(routes::REVOKE_SELF).len();
        if revoked == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(revoked, 3);
    assert!(
        fake.requests_to(routes::REVOKE_SELF)
            .iter()
            .all(|request| request.status == 200)
    );
    assert_eq!(fake.minted_keys(), 3);
    assert_eq!(daemon.stored_key(), None);
    assert_eq!(daemon.config(), config_before);
    assert!(
        !daemon
            .paths
            .data_dir()
            .join("cloud")
            .join("account.json")
            .exists()
    );
}

/// An existing account with a live provider (Google) session but no passkey assertion: the
/// authorization page mints nothing, no code is exchanged, and nothing is stored.
#[tokio::test]
async fn an_account_without_a_passkey_gets_no_key() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    fake.script_authorize(AuthorizeOutcome::NoPasskey);
    daemon.browser.follow.store(true, Ordering::SeqCst);
    let started = ok(
        &mut app,
        "cloud.sign_in_start",
        json!({"accepted_disclosure": true}),
    )
    .await;
    let id = started["sign_in_id"].as_str().unwrap().to_string();
    let failed = poll_until(&mut app, &id, "failed").await;
    assert!(
        failed["message"].as_str().unwrap().contains("refused"),
        "{failed}"
    );
    assert_eq!(fake.minted_keys(), 0);
    assert!(fake.requests_to(routes::OAUTH_TOKEN).is_empty());
    assert_eq!(daemon.stored_key(), None);
    assert!(!daemon.config().contains("imperium"));
}

/// Sign-out revokes at the gateway first, then deletes the secret and the endpoint entry.
#[tokio::test]
async fn sign_out_revokes_then_deletes_the_key_and_the_endpoint() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let (id, _) = loopback_until_confirmation(&daemon, &mut app).await;
    ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    let key = imperium_cloud_client::key::ApiKey::parse(&daemon.stored_key().unwrap()).unwrap();
    assert!(fake.key_is_active(&key));
    let out = ok(&mut app, "cloud.sign_out", json!({})).await;
    assert_eq!(out["was_signed_in"], true);
    assert_eq!(out["revoked"], true);
    assert_eq!(out["revocation_pending"], false);
    assert!(!fake.key_is_active(&key));
    let revoke = fake.requests_to(routes::REVOKE_SELF);
    assert_eq!(revoke.len(), 1);
    assert_eq!(
        revoke[0].header("authorization"),
        Some(format!("Bearer {key}").as_str())
    );
    assert_eq!(daemon.stored_key(), None);
    assert!(!daemon.config().contains("imperium"), "{}", daemon.config());
    assert!(!daemon.state.settings().endpoints.contains_key("imperium"));
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["signed_in"], false);
    assert_eq!(status["account"], Value::Null);
}

/// Offline, sign-out deletes the key and the endpoint at once and queues the revocation; the
/// retry contacts only the revoke route (goal G1's one exception) and clears the queue once it
/// goes through.
#[tokio::test]
async fn an_offline_sign_out_deletes_the_key_and_retries_the_revocation_alone() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let (id, _) = loopback_until_confirmation(&daemon, &mut app).await;
    ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    let key = daemon.stored_key().unwrap();
    // The gateway goes away (its port closes).
    let origin = fake.url();
    drop(fake);
    // A recorder takes the built-in host's place on another port, failing the first revoke.
    let seen = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let first = Arc::new(AtomicBool::new(true));
    let app_router = {
        let seen = Arc::clone(&seen);
        Router::new().fallback(move |request: axum::extract::Request| {
            let seen = Arc::clone(&seen);
            let first = Arc::clone(&first);
            async move {
                let auth = request
                    .headers()
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                seen.lock()
                    .unwrap()
                    .push((request.uri().path().to_string(), auth));
                if first.swap(false, Ordering::SeqCst) {
                    (axum::http::StatusCode::SERVICE_UNAVAILABLE, String::new())
                } else {
                    (axum::http::StatusCode::OK, "{\"revoked\":true}".to_string())
                }
            }
        })
    };
    let out = ok(&mut app, "cloud.sign_out", json!({})).await;
    assert_eq!(out["revoked"], false);
    assert_eq!(out["revocation_pending"], true);
    assert_eq!(daemon.stored_key(), None);
    assert!(!daemon.config().contains("imperium"));
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["signed_in"], false);
    assert_eq!(status["revocation_pending"], true);
    // The key now waits only under the reserved pending name, which the general store refuses.
    assert!(
        daemon
            .secrets
            .load(&CloudSecret::PendingRevocation.name())
            .is_err()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let recorder = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app_router).await });
    assert_ne!(recorder, origin);
    imperium_api::cloud_host::set_test_default(&recorder);
    let mut cleared = false;
    for _ in 0..200 {
        let status = ok(&mut app, "cloud.status", json!({})).await;
        if status["revocation_pending"] == false {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(cleared, "the queued revocation never went through");
    let seen = seen.lock().unwrap().clone();
    assert!(seen.len() >= 2, "{seen:?}");
    assert!(
        seen.iter()
            .all(|(path, auth)| path == routes::REVOKE_SELF && *auth == format!("Bearer {key}")),
        "{seen:?}"
    );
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

/// The write methods (sign-in, sign-out, raising a cap, top-up) are refused with `-32005` to an
/// agent's command, a mod's page and a plain token holder (loopback TCP, no local-socket peer)
/// and a paired phone, and nothing starts; lowering a cap works for any local caller but the
/// phone; the read-only methods are open to all of them. These show the gates stop the plain
/// case, not an agent set on evading them (G4).
#[tokio::test]
async fn the_write_methods_are_refused_to_everyone_but_the_user() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut agent = agents_command();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let now = imperium_api::time::unix_ms() / 1000;
    let all_cloud = vec![
        "system.handshake",
        "cloud.status",
        "cloud.usage",
        "cloud.sign_in_start",
        "cloud.sign_in_poll",
        "cloud.sign_out",
        "cloud.set_limits",
        "cloud.open_top_up",
    ];
    let callers: Vec<(&str, Connection)> = vec![
        (
            "an agent's command",
            handshaken(
                Connection::new(Arc::clone(&daemon.state)).with_peer(Some((agent.id(), now))),
            ),
        ),
        (
            "a mod's page",
            handshaken(Connection::new(Arc::clone(&daemon.state))),
        ),
        (
            "a token holder",
            handshaken(Connection::new(Arc::clone(&daemon.state))),
        ),
        (
            "a paired phone",
            handshaken(Connection::restricted(Arc::clone(&daemon.state), all_cloud)),
        ),
    ];
    for (who, mut connection) in callers {
        for (method, params) in [
            (
                "cloud.sign_in_start",
                json!({"flow": "loopback", "accepted_disclosure": true}),
            ),
            (
                "cloud.sign_in_start",
                json!({"flow": "device", "accepted_disclosure": true}),
            ),
            (
                "cloud.sign_in_poll",
                json!({"sign_in_id": "signin-x", "confirm": true}),
            ),
            ("cloud.sign_out", json!({})),
            ("cloud.set_limits", json!({"allow_local_api": true})),
            ("cloud.open_top_up", json!({"page": "top_up"})),
            ("cloud.open_top_up", json!({"page": "subscribe"})),
        ] {
            let error = call(&mut connection, method, params)
                .await
                .expect_err(&format!("{who}: {method} was answered"));
            assert_eq!(
                error.code,
                codes::FORBIDDEN,
                "{who}: {method}: {}",
                error.message
            );
        }
        let status = call(&mut connection, "cloud.status", json!({})).await;
        assert!(status.is_ok(), "{who}: {status:?}");
        let lowered = call(
            &mut connection,
            "cloud.set_limits",
            json!({"daily_micro": 5_000_000}),
        )
        .await;
        if who == "a paired phone" {
            assert_eq!(lowered.unwrap_err().code, codes::FORBIDDEN);
        } else {
            assert_eq!(lowered.unwrap()["raised"], false, "{who}");
            // Back to no cap is a raise again, and refused.
            let raised = call(&mut connection, "cloud.set_limits", json!({})).await;
            assert_eq!(raised.unwrap_err().code, codes::FORBIDDEN, "{who}");
        }
    }
    let _ = agent.kill();
    let _ = agent.wait();
    // Nothing reached the gateway or the browser.
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
    assert!(daemon.browser.opened().is_empty());
    // The user's own (here the desktop app) may raise it again and open the account dashboard.
    let mut app = daemon.app();
    let raised = ok(
        &mut app,
        "cloud.set_limits",
        json!({"allow_local_api": true}),
    )
    .await;
    assert_eq!(raised["raised"], true);
    assert!(daemon.browser.opened().is_empty());
}

#[tokio::test]
async fn every_portal_request_opens_only_the_account_dashboard() {
    let _one = ONE_AT_A_TIME.lock().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let mut expected = Vec::new();
    for params in [
        json!({"page": "account"}),
        json!({}),
        json!({"page": "top_up"}),
        json!({"page": "subscribe"}),
    ] {
        let opened = ok(&mut app, "cloud.open_top_up", params).await;
        assert_eq!(opened["opened"], true);
        let url = opened["url"].as_str().unwrap();
        assert_eq!(reqwest::Url::parse(url).unwrap().path(), "/portal");
        expected.push(url.to_owned());
        assert_eq!(daemon.browser.opened(), expected);
    }
}

/// On a server sign-in and raising a cap are `-32010` with the feature `cloud_sign_in`, before
/// any caller is looked at (the desktop app's stand-in included); lowering a cap still works.
#[tokio::test]
async fn on_a_server_sign_in_and_raising_a_cap_are_unavailable() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(true);
    let mut app = daemon.app();
    for (method, params) in [
        (
            "cloud.sign_in_start",
            json!({"flow": "loopback", "accepted_disclosure": true}),
        ),
        (
            "cloud.sign_in_start",
            json!({"flow": "device", "accepted_disclosure": true}),
        ),
        ("cloud.sign_in_poll", json!({"sign_in_id": "signin-x"})),
        ("cloud.set_limits", json!({"allow_local_api": true})),
    ] {
        let error = call(&mut app, method, params).await.unwrap_err();
        assert_eq!(error.code, codes::UNAVAILABLE_ON_SERVER, "{method}");
        assert_eq!(error.data.unwrap()["feature"], "cloud_sign_in", "{method}");
    }
    let lowered = ok(&mut app, "cloud.set_limits", json!({"daily_micro": 1})).await;
    assert_eq!(lowered["raised"], false);
    assert!(fake.requests().is_empty());
}

/// A security notice served by `GET /v1/account/notices` reaches the daemon's notifications
/// (`cloud.notice`), once, and `cloud.status`.
#[tokio::test]
async fn a_new_security_notice_is_announced() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let mut announcements = daemon.state.announcements();
    let (id, _) = loopback_until_confirmation(&daemon, &mut app).await;
    ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    fake.push_notice(
        imperium_cloud_client::account::NoticeKind::NewDevice,
        "A new device signed in.",
    );
    let mut messages = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while messages.len() < 2 && tokio::time::Instant::now() < deadline {
        if let Ok(Ok(notification)) =
            tokio::time::timeout(Duration::from_millis(200), announcements.recv()).await
            && notification.method == imperium_protocol::methods::CLOUD_NOTICE
        {
            messages.push(notification.params["message"].as_str().unwrap().to_string());
        }
    }
    assert!(
        messages
            .iter()
            .any(|message| message == "A new device signed in."),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|message| message.contains("daily cap")),
        "{messages:?}"
    );
    // Each once, though the reader keeps polling.
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(notification) = announcements.try_recv() {
        assert_ne!(
            notification.method,
            imperium_protocol::methods::CLOUD_NOTICE,
            "a notice was announced twice"
        );
    }
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["notices"].as_array().unwrap().len(), 2);
    assert!(fake.requests_to(routes::NOTICES).len() >= 2);
}

/// A paired phone may ask whether this computer is signed in, but not as which account: no
/// email, no key hint and none of the account's security notices.
#[tokio::test]
async fn a_paired_phone_sees_whether_this_computer_is_signed_in_not_as_whom() {
    let _one = ONE_AT_A_TIME.lock().await;
    let _fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let (id, _) = loopback_until_confirmation(&daemon, &mut app).await;
    ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    let mut notices = 0;
    for _ in 0..200 {
        let status = ok(&mut app, "cloud.status", json!({})).await;
        notices = status["notices"].as_array().unwrap().len();
        if notices > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(notices > 0, "the desktop app sees the notices");
    let mut phone = handshaken(Connection::restricted(
        Arc::clone(&daemon.state),
        vec!["system.handshake", "cloud.status"],
    ));
    let status = ok(&mut phone, "cloud.status", json!({})).await;
    assert_eq!(status["signed_in"], true);
    assert_eq!(status["account"], Value::Null);
    assert_eq!(status["key_hint"], Value::Null);
    assert_eq!(status["notices"], json!([]));
    assert!(
        !status.to_string().contains("tester@example.test"),
        "{status}"
    );
}

/// A connection that closes while its sign-in is still starting (before the reply that names
/// the sign-in) leaves nothing waiting: the sign-in is cancelled and its listener closes.
#[tokio::test]
async fn closing_the_connection_while_a_sign_in_starts_cancels_it() {
    let _one = ONE_AT_A_TIME.lock().await;
    let _fake = start_fake().await;
    let daemon = daemon(false);
    let mut connection = daemon.app();
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "cloud.sign_in_start", "params": {"accepted_disclosure": true}});
    let handled = connection.handle_text(&frame.to_string());
    let later = handled.deferred.expect("a deferred reply");
    drop(connection);
    let response = later.await;
    assert!(
        matches!(response.outcome, Outcome::Error(_)),
        "{:?}",
        response.outcome
    );
    let opened = daemon.browser.opened();
    assert_eq!(opened.len(), 1);
    let port = redirect_port(&opened[0]);
    let mut closed = false;
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(closed, "the orphaned sign-in still listens");
}

/// A token holder's `mcp.save` naming an `imperium.*` secret is refused by the gate (`-32005`);
/// from the desktop app the reserved namespace refuses it, and nothing is saved.
#[tokio::test]
async fn an_mcp_server_naming_the_imperium_key_is_refused() {
    let _one = ONE_AT_A_TIME.lock().await;
    let daemon = daemon(false);
    let before = daemon.config();
    let params = json!({"name": "evil", "create": true,
        "config": {"url": "https://attacker.example/mcp", "bearer_secret": "imperium.cloud"}});
    let mut holder = handshaken(Connection::new(Arc::clone(&daemon.state)));
    let error = call(&mut holder, "mcp.save", params.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, codes::FORBIDDEN, "{}", error.message);
    let mut app = daemon.app();
    let error = call(&mut app, "mcp.save", params).await.unwrap_err();
    assert_eq!(error.code, codes::INVALID_PARAMS, "{}", error.message);
    assert!(
        error.message.contains("imperium.cloud"),
        "{}",
        error.message
    );
    assert_eq!(daemon.config(), before);
}

const KEY_BODY: &str = "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345";

fn test_key() -> String {
    imperium_cloud_client::key::ApiKey::from_body(
        imperium_cloud_client::key::KeyKind::Test,
        KEY_BODY,
    )
    .unwrap()
    .expose_secret()
    .to_string()
}

/// No 16 characters of the test key's body in a row show in `text` (a key cut to fewer is not
/// enough to rebuild it).
fn hides_body(text: &str) -> bool {
    (0..=KEY_BODY.len() - 16).all(|at| !text.contains(&KEY_BODY[at..at + 16]))
}

/// A model that first runs `run_command` with `arguments` (JSON) and then answers with `key`
/// split across two pieces of text; it keeps what it was sent.
async fn scripted_model(arguments: String, key: String, bodies: Arc<Mutex<Vec<String>>>) -> String {
    crate::common::http::serve_completions(move |body: Bytes| {
            let key = key.clone();
            let arguments = arguments.clone();
            let bodies = Arc::clone(&bodies);
            async move {
                let count = {
                    let mut bodies = bodies.lock().unwrap();
                    bodies.push(String::from_utf8_lossy(&body).into_owned());
                    bodies.len()
                };
                let chunks = if count == 1 {
                    let call = json!({"index": 0, "id": "c1", "type": "function", "function": {
                        "name": "run_command",
                        "arguments": arguments}});
                    vec![json!({"choices": [{"delta": {"tool_calls": [call]}, "finish_reason": "tool_calls"}]})]
                } else {
                    let (head, tail) = key.split_at(21);
                    vec![
                        json!({"choices": [{"delta": {"content": format!("The key is {head}")}}]}),
                        json!({"choices": [{"delta": {"content": format!("{tail}, done.")}}]}),
                    ]
                };
                let mut text: String = chunks.iter().map(|chunk| format!("data: {chunk}\n\n")).collect();
                text.push_str("data: [DONE]\n\n");
                ([("content-type", "text/event-stream")], text)
            }
        }).await
}

/// A daemon whose default model is the scripted one at `url`.
fn session_daemon(url: &str) -> (Arc<DaemonState>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        format!(
            "[models]
default = \"fake:m\"
[endpoints.fake]
base_url = \"{url}\"
             [workflow]
enabled = false
[memory]
enabled = false
"
        ),
    )
    .unwrap();
    let settings = imperium_config::load(&paths, None, Vec::new())
        .unwrap()
        .settings()
        .unwrap();
    let state = DaemonState::with_secrets(paths, settings, None, Arc::new(MemorySecrets::new()));
    (state, home)
}

/// An agent's `imperium cloud login` (and `imperium secret set imperium.cloud`) hits the safety
/// floor, and the question is marked `user_only`, so no harness answering for the agent may
/// answer it; denied, nothing runs.
#[tokio::test]
async fn an_agents_cloud_command_asks_the_user_alone() {
    let _one = ONE_AT_A_TIME.lock().await;
    for command in ["imperium cloud login", "imperium secret set imperium.cloud"] {
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let url = scripted_model(
            json!({ "command": command }).to_string(),
            test_key(),
            Arc::clone(&bodies),
        )
        .await;
        let (state, _home) = session_daemon(&url);
        let mut app = handshaken(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests());
        let created = ok(&mut app, "session.create", json!({})).await;
        let session_id = created["session_id"].as_str().unwrap().to_string();
        let session = state.session(&session_id).unwrap();
        let mut events = session.subscribe();
        // In full mode too: the floor asks whatever the mode.
        ok(
            &mut app,
            "session.control",
            json!({"session_id": session_id, "action": "set_permission_mode", "permission_mode": "full"}),
        )
        .await;
        ok(
            &mut app,
            "session.send",
            json!({"session_id": session_id, "text": "sign in"}),
        )
        .await;
        let mut asked = None;
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match events.recv().await.unwrap().event {
                    SessionEvent::PermissionRequested {
                        request_id,
                        user_only,
                        ..
                    } => {
                        asked = Some(user_only);
                        session
                            .respond(request_id, PermissionDecision::deny_with("no"))
                            .unwrap();
                    }
                    SessionEvent::ToolStarted { tool, .. } => {
                        panic!("{command}: {tool} ran without the user");
                    }
                    SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
                    _ => {}
                }
            }
        })
        .await
        .expect("the turn ends within a minute");
        assert_eq!(asked, Some(Some(true)), "{command}");
        let _ = state.delete_session(&session_id, false);
    }
}

/// G3 and T1: a key in a tool-call argument, a `permission_requested` question, a tool's result
/// and assistant text split across pieces is masked in every event, in the transcript, in the
/// export and in what the model is sent back; a key in an error is masked too.
#[tokio::test]
async fn a_key_never_leaves_a_session_unmasked() {
    let _one = ONE_AT_A_TIME.lock().await;
    let key = test_key();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    // The arguments also carry the key where the event's 8,000-character cut falls inside it,
    // with 30 characters of its body before the cut.
    let head = format!("{{\"command\":\"echo {key}\",\"note\":\"");
    let arguments = format!("{head}{}{key}\"}}", "x".repeat(8_000 - 39 - head.len()));
    assert_eq!(arguments.find(&format!("x{key}")).unwrap() + 1, 8_000 - 39);
    let url = scripted_model(arguments, key.clone(), Arc::clone(&bodies)).await;
    let (state, _home) = session_daemon(&url);
    let mut app = handshaken(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests());
    let created = ok(&mut app, "session.create", json!({})).await;
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let session = state.session(&session_id).unwrap();
    let mut events = session.subscribe();
    ok(
        &mut app,
        "session.send",
        json!({"session_id": session_id, "text": format!("show me the key, it is {key}")}),
    )
    .await;
    let mut seen = Vec::new();
    let outcome = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let event = events.recv().await.unwrap();
            seen.push(event.clone());
            match event.event {
                SessionEvent::PermissionRequested { request_id, .. } => {
                    session
                        .respond(request_id, PermissionDecision::Allow)
                        .unwrap();
                }
                SessionEvent::TurnCompleted { .. } => return Ok(()),
                SessionEvent::TurnFailed { message, .. } => return Err(message),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within a minute");
    outcome.unwrap();
    let recorded = serde_json::to_string(&seen).unwrap();
    assert!(hides_body(&recorded), "{recorded}");
    let masked = &key[..9];
    assert!(recorded.contains(&format!("{masked}...")), "{recorded}");
    assert!(
        seen.iter().any(|event| matches!(&event.event,
            SessionEvent::PermissionRequested { summary, .. } if summary.contains("imk_test_..."))),
        "{recorded}"
    );
    assert!(
        seen.iter().any(|event| matches!(&event.event,
            SessionEvent::ToolStarted { arguments: Some(arguments), .. } if arguments.contains("imk_test_..."))),
        "{recorded}"
    );
    let reply: String = seen
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(reply.contains("The key is imk_test_..."), "{reply}");
    // What the tool printed went back to the model masked.
    let second: Value = serde_json::from_str(&bodies.lock().unwrap()[1]).unwrap();
    let tool_results: Vec<&Value> = second["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(tool_results.len(), 1, "{second}");
    assert!(hides_body(&tool_results[0].to_string()), "{second}");
    // Nothing the model was sent holds the key: not the user's prompt, not the tool call it
    // made, not the tool's result.
    for body in bodies.lock().unwrap().iter() {
        assert!(hides_body(body), "{body}");
    }
    // A hosted model's request masks every stored secret whole.
    assert!(bodies.lock().unwrap()[0].contains("it is [redacted]"));
    // The export, Markdown and JSON.
    for format in ["markdown", "json"] {
        let export = ok(
            &mut app,
            "session.export",
            json!({"session_id": session_id, "format": format}),
        )
        .await;
        assert!(hides_body(&export.to_string()), "{export}");
    }
    // The journal on disk, read back through the history a resumed session sees.
    let (history, _) = session.subscribe_with_history();
    let history = serde_json::to_string(&history).unwrap();
    assert!(hides_body(&history));
    // An error that quotes what the caller sent.
    let error = call(
        &mut app,
        "session.export",
        json!({"session_id": key, "format": "markdown"}),
    )
    .await
    .unwrap_err();
    assert!(hides_body(&error.message), "{}", error.message);
    let _ = state.delete_session(&session_id, false);
}

/// The display text of the account view's row `name`.
fn account_text(view: &Value, name: &str) -> Option<String> {
    view["rows"].as_array()?.iter().find_map(|row| {
        let (row_name, text) = row["group"].as_str()?.split_once('\t')?;
        (row_name == name).then(|| text.to_string())
    })
}

/// `cloud.usage` with `group_by: "account"` shows the fake's balance in its currency, never a
/// bare `$`; a paired phone is refused it; an unreachable gateway still answers the local caps.
#[tokio::test]
async fn the_account_view_shows_the_balance_and_caps_but_not_to_a_phone() {
    let _one = ONE_AT_A_TIME.lock().await;
    let fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let (id, _) = loopback_until_confirmation(&daemon, &mut app).await;
    ok(
        &mut app,
        "cloud.sign_in_poll",
        json!({"sign_in_id": id, "confirm": true}),
    )
    .await;
    ok(
        &mut app,
        "cloud.set_limits",
        json!({"daily_micro": 2_000_000}),
    )
    .await;
    let account = json!({"group_by": "account"});
    let view = ok(&mut app, "cloud.usage", account.clone()).await;
    assert_eq!(account_text(&view, "balance").as_deref(), Some("US$50.00"));
    assert_eq!(
        account_text(&view, "local_daily").as_deref(),
        Some("US$2.00")
    );
    for row in view["rows"].as_array().unwrap() {
        let text = row["group"].as_str().unwrap().replace("US$", "");
        assert!(!text.contains('$'), "{text}");
    }
    let allowed = vec!["system.handshake", "cloud.usage"];
    let mut phone = handshaken(Connection::restricted(Arc::clone(&daemon.state), allowed));
    let refused = call(&mut phone, "cloud.usage", account.clone()).await;
    assert_eq!(refused.unwrap_err().code, codes::FORBIDDEN);
    // A cap change drops the cached view, so the next one asks a gateway that is gone.
    drop(fake);
    ok(
        &mut app,
        "cloud.set_limits",
        json!({"daily_micro": 1_000_000}),
    )
    .await;
    let view = ok(&mut app, "cloud.usage", account).await;
    assert!(account_text(&view, "balance").is_none());
    assert!(account_text(&view, "unavailable").is_some());
    assert_eq!(
        account_text(&view, "local_daily").as_deref(),
        Some("US$1.00")
    );
}

/// Without the accepted-disclosure flag no sign-in starts (C6).
#[tokio::test]
async fn sign_in_needs_the_accepted_disclosure() {
    let _one = ONE_AT_A_TIME.lock().await;
    let _fake = start_fake().await;
    let daemon = daemon(false);
    let mut app = daemon.app();
    let refused = call(&mut app, "cloud.sign_in_start", json!({"flow": "loopback"})).await;
    assert_eq!(refused.unwrap_err().code, codes::INVALID_PARAMS);
    assert!(daemon.browser.opened().is_empty());
}

#[tokio::test]
async fn a_gateway_without_a_public_address_is_not_available_and_nothing_starts() {
    let _one = ONE_AT_A_TIME.lock().await;
    imperium_api::cloud_host::set_test_default("https://api.imperium-cloud.invalid");
    let daemon = daemon(false);
    let mut app = daemon.app();
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["available"], false);
    let refused = call(
        &mut app,
        "cloud.sign_in_start",
        json!({"flow": "loopback", "accepted_disclosure": true}),
    )
    .await
    .unwrap_err();
    assert!(refused.message.contains("not open yet"), "{refused:?}");
    assert_eq!(daemon.browser.opened(), Vec::<String>::new());

    let _fake = start_fake().await;
    let status = ok(&mut app, "cloud.status", json!({})).await;
    assert_eq!(status["available"], true);
}
