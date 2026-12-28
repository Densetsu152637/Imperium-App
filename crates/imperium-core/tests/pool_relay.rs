//! The user's switch for pooling through the relay (`pool.relay.set`), driven through the RPC the
//! CLI and the app use, with daemons in one process and the fake relay. Who may make the calls is
//! tested in `rpc.rs` (`access_calls_are_answered_only_to_the_users_own_process`).

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
use imperium_core::pool::PairingCode;
use imperium_core::{Connection, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::Outcome;
use imperium_relay_fake::{FakeRelay, Server};
use imperium_remote_proto::frame::RelayMessage;
use imperium_remote_proto::keys::PairingSecret;
use serde_json::{Value, json};

const HOST: &str = "relay.test";
const DEVICE_KEY: &str = "test-device-key";
/// A loopback port nothing listens on: the computer that made a code is not reached directly, and
/// the other side may still learn its loopback address later.
const NOWHERE: ([u8; 4], u16) = ([127, 0, 0, 1], 1);

struct Computer {
    home: tempfile::TempDir,
    secrets: Arc<MemorySecrets>,
    /// The relay's host and URL; none leaves the build's own.
    relay: Option<String>,
    daemon: Arc<DaemonState>,
}

fn start(
    home: &std::path::Path,
    secrets: &Arc<MemorySecrets>,
    relay: Option<&str>,
) -> Arc<DaemonState> {
    let secrets: Arc<dyn SecretStore> = Arc::clone(secrets) as Arc<dyn SecretStore>;
    let settings = common::config::default_settings();
    let daemon = DaemonState::with_secrets(Paths::under(home), settings, None, secrets);
    // The calls here are the user's own; the gate has its own tests.
    daemon.treat_every_caller_as_the_user_for_tests(true);
    if let Some(url) = relay {
        daemon.remote().set_relay_for_tests(HOST, url);
    }
    daemon
}

fn sign_in(secrets: &Arc<MemorySecrets>) {
    CloudSecrets::new(Arc::clone(secrets) as Arc<dyn SecretStore>)
        .store(CloudSecret::Key, DEVICE_KEY)
        .unwrap();
}

impl Computer {
    fn new(relay: Option<String>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::new());
        let daemon = start(home.path(), &secrets, relay.as_deref());
        Computer {
            home,
            secrets,
            relay,
            daemon,
        }
    }

    fn signed_in(relay: &str) -> Self {
        let computer = Computer::new(Some(relay.to_string()));
        sign_in(&computer.secrets);
        computer
    }

    /// The daemon stops and starts again on the same data folder and secrets.
    fn restart(&mut self) {
        let next = start(self.home.path(), &self.secrets, self.relay.as_deref());
        self.daemon = next;
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let mut connection = Connection::new(Arc::clone(&self.daemon));
        common::rpc::request(
            &mut connection,
            1,
            "system.handshake",
            json!({
                "client": {"name": "test", "version": "0"},
                "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
            }),
        );
        let handled = common::rpc::request(&mut connection, 2, method, params);
        let response = match (handled.response, handled.deferred) {
            (Some(response), _) => response,
            (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(60), deferred)
                .await
                .expect("the reply arrives"),
            (None, None) => panic!("no reply to {method}"),
        };
        match response.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(error.message),
        }
    }

    async fn switch(&self, on: bool) -> Value {
        self.call("pool.relay.set", json!({"on": on}))
            .await
            .unwrap()
    }

    async fn relay_state(&self) -> Value {
        self.call("pool.relay.status", json!({})).await.unwrap()
    }

    /// A code this computer makes, with an address nothing answers at in place of its own.
    async fn code(&self) -> PairingCode {
        let begun = self
            .call("pool.pair_begin", json!({"listen": "127.0.0.1:0"}))
            .await
            .unwrap();
        let mut code: PairingCode = begun["code"].as_str().unwrap().parse().unwrap();
        code.addresses = vec![SocketAddr::from(NOWHERE)];
        code
    }

    async fn accept(&self, code: &PairingCode) -> Result<Value, String> {
        self.call("pool.pair_accept", json!({"code": code.to_string()}))
            .await
    }

    async fn peers(&self) -> Vec<Value> {
        let answer = self.call("pool.peers", json!({})).await.unwrap();
        answer["peers"].as_array().unwrap().clone()
    }

    async fn status(&self) -> Value {
        self.call("pool.status", json!({})).await.unwrap()
    }

    /// The row of `pool.status` for the worker `id`.
    async fn worker(&self, id: &str) -> Value {
        let status = self.status().await;
        let workers = status["workers"].as_array().unwrap();
        workers
            .iter()
            .find(|worker| worker["id"] == id)
            .unwrap_or_else(|| panic!("{id} is not a worker: {status}"))
            .clone()
    }

    /// Remote access on, the switch on and the link to the relay running.
    async fn reachable(&self) {
        self.daemon.start_cloud();
        self.call("remote.enable", json!({})).await.unwrap();
        self.switch(true).await;
        // The daemon registers on its own.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn fake_relay() -> (FakeRelay, Server) {
    let relay = FakeRelay::new(HOST);
    relay.add_account(DEVICE_KEY);
    relay.enforce_credit();
    relay.set_now(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    let server = Server::start(relay.clone()).await.unwrap();
    (relay, server)
}

/// The id of the computer a `pool.pair_accept` answered with.
fn id_of(accepted: &Value) -> String {
    accepted["peer"]["id"].as_str().unwrap().to_string()
}

/// How many messages of channels the relay has forwarded; its link's own pings are not among them.
fn data_frames(relay: &FakeRelay) -> usize {
    relay
        .recorded()
        .iter()
        .filter(|bytes| matches!(RelayMessage::decode(bytes), Ok(RelayMessage::Data { .. })))
        .count()
}

#[tokio::test]
async fn the_switch_needs_a_relay_and_an_account_and_survives_a_restart() {
    // The build's own relay host is a placeholder.
    let nowhere = Computer::new(None);
    sign_in(&nowhere.secrets);
    let refused = nowhere
        .call("pool.relay.set", json!({"on": true}))
        .await
        .unwrap_err();
    assert!(refused.contains("names no relay host"), "{refused}");
    assert_eq!(nowhere.relay_state().await["on"], false);

    let mut computer = Computer::new(Some("ws://127.0.0.1:1/v1/daemon".into()));
    let refused = computer
        .call("pool.relay.set", json!({"on": true}))
        .await
        .unwrap_err();
    assert!(refused.contains("imperium cloud login"), "{refused}");
    assert!(refused.contains("Settings, Imperium Cloud"), "{refused}");
    assert_eq!(computer.relay_state().await["on"], false);
    computer.restart();
    assert_eq!(computer.relay_state().await["on"], false);

    sign_in(&computer.secrets);
    assert_eq!(
        computer.switch(true).await,
        json!({"on": true, "remote_access": false, "capped": false})
    );
    computer.restart();
    assert_eq!(computer.relay_state().await["on"], true);
    computer.call("remote.enable", json!({})).await.unwrap();
    assert_eq!(computer.relay_state().await["remote_access"], true);
    computer.call("remote.disable", json!({})).await.unwrap();
    computer.restart();
    assert_eq!(
        computer.status().await["relay"],
        json!({"on": true, "remote_access": false, "capped": false})
    );
    computer.switch(false).await;
    computer.restart();
    assert_eq!(computer.relay_state().await["on"], false);
}

#[tokio::test]
async fn an_edited_state_file_reads_as_off() {
    let mut computer = Computer::signed_in("ws://127.0.0.1:1/v1/daemon");
    computer.switch(true).await;
    computer.switch(false).await;
    let file = computer.daemon.data_dir().join("remote").join("state.json");
    let off = std::fs::read_to_string(&file).unwrap();
    let edited = off.replacen('{', "{\"pool_relay\":true,", 1);
    std::fs::write(&file, edited).unwrap();
    computer.restart();
    assert_eq!(computer.relay_state().await["on"], false);

    let unsigned = json!({"on": false, "relay": HOST, "mac": "", "pool_relay": true});
    std::fs::write(&file, unsigned.to_string()).unwrap();
    computer.restart();
    assert_eq!(computer.relay_state().await["on"], false);
}

#[tokio::test]
async fn with_the_switch_off_the_pool_opens_no_connection_to_the_relay() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/daemon", listener.local_addr().unwrap());
    let seen = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&seen);
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    // The worker's link to the relay is not started, so only the sender could connect.
    let worker = Computer::signed_in(&url);
    worker.call("remote.enable", json!({})).await.unwrap();
    worker.switch(true).await;
    let code = worker.code().await;
    let sender = Computer::signed_in(&url);

    assert!(sender.accept(&code).await.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(seen.load(Ordering::SeqCst), 0);

    sender.switch(true).await;
    assert!(sender.accept(&code).await.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(seen.load(Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn two_computers_pair_through_the_relay_and_a_wrong_or_reused_code_is_refused() {
    let (relay, server) = fake_relay().await;
    let url = server.daemon_url();
    let worker = Computer::signed_in(&url);
    let sender = Computer::signed_in(&url);
    let third = Computer::signed_in(&url);
    worker.reachable().await;
    sender.switch(true).await;
    third.switch(true).await;

    let code = worker.code().await;
    let mut wrong: PairingCode = code.to_string().parse().unwrap();
    wrong.secret = PairingSecret::from_bytes(&[7; 32]);
    assert!(sender.accept(&wrong).await.is_err());
    assert!(sender.peers().await.is_empty());
    assert!(worker.peers().await.is_empty());

    let before = data_frames(&relay);
    let peer = id_of(&sender.accept(&code).await.unwrap());
    assert!(data_frames(&relay) > before);
    assert_eq!(sender.peers().await.len(), 1);
    assert_eq!(worker.peers().await.len(), 1);
    assert_eq!(sender.worker(&peer).await["path"], "relay");
    assert_eq!(
        sender.status().await["relay"],
        json!({"on": true, "remote_access": false, "capped": false})
    );
    assert_eq!(worker.status().await["relay"]["remote_access"], true);

    assert!(third.accept(&code).await.is_err());
    assert!(third.peers().await.is_empty());
    assert_eq!(worker.peers().await.len(), 1);
}

#[tokio::test]
async fn a_capped_relay_leaves_the_local_network_working_and_off_ends_only_relayed_channels() {
    let (relay, server) = fake_relay().await;
    let url = server.daemon_url();
    let near = Computer::signed_in(&url);
    let far = Computer::signed_in(&url);
    let sender = Computer::signed_in(&url);
    sender.switch(true).await;
    far.reachable().await;

    // This one's own address is left in the code.
    let begun = near
        .call("pool.pair_begin", json!({"listen": "127.0.0.1:0"}))
        .await
        .unwrap();
    let local = sender
        .call("pool.pair_accept", json!({"code": begun["code"]}))
        .await
        .unwrap();
    let near_id = id_of(&local);

    let code = far.code().await;
    relay.set_pool_capped(true);
    assert!(sender.accept(&code).await.is_err());
    assert_eq!(sender.status().await["relay"]["capped"], true);
    let row = sender.worker(&near_id).await;
    assert_eq!(row["state"], "connected", "{row}");
    assert_eq!(row["path"], "lan", "{row}");

    relay.set_pool_capped(false);
    let far_id = id_of(&sender.accept(&code).await.unwrap());
    assert_eq!(sender.status().await["relay"]["capped"], false);
    assert_eq!(sender.worker(&far_id).await["path"], "relay");

    assert_eq!(sender.switch(false).await["on"], false);
    let row = sender.worker(&far_id).await;
    assert_ne!(row["state"], "connected", "{row}");
    assert!(row.get("path").is_none(), "{row}");
    let row = sender.worker(&near_id).await;
    assert_eq!(row["state"], "connected", "{row}");
    assert_eq!(row["path"], "lan", "{row}");
}

#[tokio::test]
async fn a_pair_that_moved_to_the_local_network_sends_the_relay_nothing() {
    let (relay, server) = fake_relay().await;
    let url = server.daemon_url();
    let worker = Computer::signed_in(&url);
    let sender = Computer::signed_in(&url);
    worker
        .call(
            "pool.worker.enable",
            json!({"enabled": true, "listen": "127.0.0.1:0", "on_battery": true}),
        )
        .await
        .unwrap();
    worker.reachable().await;
    sender.switch(true).await;
    let peer = id_of(&sender.accept(&worker.code().await).await.unwrap());
    assert_eq!(sender.worker(&peer).await["path"], "relay");
    assert!(data_frames(&relay) > 0);

    // The sender looks for the direct way every half minute.
    let started = Instant::now();
    while sender.worker(&peer).await["path"] != "lan" {
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "it stayed relayed"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    // What the replaced channel still had under way.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let moved = data_frames(&relay);
    // Longer than a channel's beat.
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(data_frames(&relay), moved);
    let row = sender.worker(&peer).await;
    assert_eq!(row["state"], "connected", "{row}");
    assert_eq!(row["path"], "lan", "{row}");
}
