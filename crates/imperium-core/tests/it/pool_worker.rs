//! Worker mode (`imperium_core::pool`): who the pool listener lets in, what a paired computer may
//! ask over its channel, when this computer takes no work, and that nothing but the user's call
//! turns it on. Two daemons run in one process, over loopback; the computer that connects is
//! played by the test. Who may make the user's calls is tested in `rpc.rs`
//! (`access_calls_are_answered_only_to_the_users_own_process`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use imperium_config::{MemorySecrets, Paths, SecretName, SecretStore};
use imperium_core::DaemonState;
use imperium_core::pool::{self, CODE_LIFETIME};
use imperium_protocol::methods::{PoolRight, PoolUnavailable, PoolWorkerMode};
use imperium_remote_proto::keys::{NoiseKeypair, NoisePublicKey};
use imperium_remote_proto::noise::{Channel, Initiator, Mode};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

/// The time limit for a computer that has not shown who it is.
const PRE_AUTH: Duration = Duration::from_secs(10);
const SOON: Duration = Duration::from_secs(5);

struct Computer {
    daemon: Arc<DaemonState>,
    secrets: Arc<MemorySecrets>,
    home: tempfile::TempDir,
}

impl Computer {
    fn new() -> Self {
        Computer::with_settings(crate::common::config::default_settings())
    }

    fn with_settings(mut settings: imperium_config::Settings) -> Self {
        // Whoever is at the test machine's keyboard or GPU does not decide these tests.
        settings.pool.worker.when = imperium_config::PoolAvailability::Always;
        settings.pool.worker.gpu = imperium_config::PoolGpuUse::Share;
        let home = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::new());
        let daemon = start(home.path(), settings, &secrets);
        Computer {
            daemon,
            secrets,
            home,
        }
    }

    /// Turns worker mode on, on a free loopback port and whatever this machine runs on.
    async fn turn_on(&self) -> SocketAddr {
        let on = pool::enable(&self.daemon, true, Some(loopback()), Some(true))
            .await
            .unwrap();
        assert!(on.enabled, "{on:?}");
        on.addresses[0].parse().unwrap()
    }

    async fn turn_off(&self) -> PoolWorkerMode {
        pool::enable(&self.daemon, false, None, None).await.unwrap()
    }

    fn key(&self) -> NoiseKeypair {
        let name = SecretName::internal("imperium.remote.noise");
        let stored = self.secrets.load(&name).unwrap().expect("it has a key");
        // Written as 64 hex characters (`noise_key.rs`).
        assert_eq!(stored.len(), 64, "the stored key is not hex");
        let private =
            std::array::from_fn(|at| u8::from_str_radix(&stored[at * 2..at * 2 + 2], 16).unwrap());
        NoiseKeypair::from_private(&private)
    }

    fn pool_file(&self, name: &str) -> std::path::PathBuf {
        let paths = Paths::under(self.home.path());
        paths.data_dir().join("pool").join(name)
    }

    fn audited(&self, event: &str) -> usize {
        let log = std::fs::read_to_string(self.pool_file("audit.jsonl")).unwrap_or_default();
        log.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|line| line["event"] == event)
            .count()
    }
}

fn start(
    home: &std::path::Path,
    settings: imperium_config::Settings,
    secrets: &Arc<MemorySecrets>,
) -> Arc<DaemonState> {
    let secrets: Arc<dyn SecretStore> = Arc::clone(secrets) as Arc<dyn SecretStore>;
    DaemonState::with_secrets(Paths::under(home), settings, None, secrets)
}

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

/// What a computer that connects knows of the one that takes work.
struct Known {
    key: NoisePublicKey,
    pin: String,
}

/// Pairs `primary` with `worker` by a code made on `worker`.
async fn pair(worker: &Computer, primary: &Computer) -> Known {
    let code = pool::begin(&worker.daemon, Some(loopback()), CODE_LIFETIME)
        .await
        .unwrap();
    pool::accept(&primary.daemon, &code.to_string())
        .await
        .unwrap();
    Known {
        key: code.worker,
        pin: format!("sha256/{}", STANDARD.encode(code.tls_key)),
    }
}

type Socket = WebSocketStream<TlsStream<TcpStream>>;

async fn open(address: SocketAddr, pin: &str) -> Socket {
    let versions = [&rustls::version::TLS13];
    let config = imperium_core::tls_listener::spki_pinned_client_config(pin, &versions);
    let tcp = TcpStream::connect(address).await.unwrap();
    let name = rustls::pki_types::ServerName::from(address.ip());
    let tls = tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await
        .unwrap();
    tokio_tungstenite::client_async(format!("wss://{address}/pool"), tls)
        .await
        .unwrap()
        .0
}

/// The next binary frame; `None` once the connection ended.
async fn frame(socket: &mut Socket) -> Option<Vec<u8>> {
    loop {
        match socket.next().await? {
            Ok(Message::Binary(frame)) => return Some(frame.to_vec()),
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            _ => return None,
        }
    }
}

/// The connecting computer's end of a channel.
struct Caller {
    socket: Socket,
    noise: Channel,
    last_id: i64,
}

impl Caller {
    /// Connects with `key`; `None` when the worker closed the connection unanswered.
    async fn connect(address: SocketAddr, known: &Known, key: &NoiseKeypair) -> Option<Caller> {
        let mut socket = open(address, &known.pin).await;
        let (handshake, first) = Initiator::start(Mode::Bound, key, &known.key, None).unwrap();
        socket.send(Message::Binary(first.into())).await.unwrap();
        let reply = frame(&mut socket).await?;
        let mut caller = Caller {
            socket,
            noise: handshake.finish(&reply).unwrap(),
            last_id: 0,
        };
        caller.say(&json!({"type": "beat", "seq": 1})).await;
        Some(caller)
    }

    async fn say(&mut self, message: &Value) {
        let sealed = self.noise.seal(message.to_string().as_bytes()).unwrap();
        for frame in sealed {
            self.socket
                .send(Message::Binary(frame.into()))
                .await
                .unwrap();
        }
    }

    /// The next message that is not the channel's own upkeep; `None` once the channel ended.
    async fn hear(&mut self) -> Option<Value> {
        loop {
            let frame = frame(&mut self.socket).await?;
            if let Some(text) = self.noise.open(&frame).unwrap() {
                let message: Value = serde_json::from_slice(&text).unwrap();
                if !["beat", "ack", "addresses", "report"]
                    .contains(&message["type"].as_str().unwrap())
                {
                    return Some(message);
                }
            }
        }
    }

    /// Calls `method` and returns the whole answer.
    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.say(&json!({"type": "rpc", "message": request})).await;
        let answer = async {
            loop {
                let message = self.hear().await.expect("the channel is open");
                assert_eq!(message["type"], "rpc", "{message}");
                if message["message"]["id"] == id {
                    return message["message"].clone();
                }
            }
        };
        timeout(SOON, answer).await.expect("an answer")
    }

    async fn hello(&mut self) -> Value {
        self.call("pool.hello", json!({})).await["result"].clone()
    }

    /// Whether the channel ends within `within`.
    async fn ends(&mut self, within: Duration) -> bool {
        let ended = async { while self.hear().await.is_some() {} };
        timeout(within, ended).await.is_ok()
    }
}

/// Asserts that a computer with `key` is closed unanswered inside the pre-auth limit.
async fn refused(address: SocketAddr, known: &Known, key: &NoiseKeypair) {
    let started = Instant::now();
    let caller = timeout(PRE_AUTH, Caller::connect(address, known, key))
        .await
        .expect("closed inside the limit");
    assert!(caller.is_none(), "it was answered");
    assert!(started.elapsed() < PRE_AUTH);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_computer_with_the_right_connects_and_may_ask_only_for_the_pool() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let known = pair(&worker, &primary).await;
    let address = worker.turn_on().await;
    let mut caller = Caller::connect(address, &known, &primary.key())
        .await
        .expect("it is let in");

    let hello = caller.hello().await;
    assert_eq!(hello["unavailable"], Value::Null, "{hello}");
    assert_eq!(hello["load"], "quiet", "{hello}");
    assert!(hello["cpu_cores"].as_u64().unwrap() > 0, "{hello}");
    assert!(hello["ram_mb"].as_u64().unwrap() > 0, "{hello}");
    let beat = caller.call("pool.heartbeat", json!({"seq": 7})).await;
    assert_eq!(beat["result"]["seq"], 7, "{beat}");

    // Every method of the daemon's own protocol, the user's `pool.*` calls among them.
    let names = include_str!("../../../imperium-protocol/snapshots/methods.txt");
    let methods: Vec<&str> = names
        .lines()
        .filter_map(|line| line.strip_prefix("method "))
        .collect();
    assert!(methods.len() > 100 && methods.contains(&"pool.worker.enable"));
    for method in methods.into_iter().chain(["pool.unknown", "nonsense"]) {
        let answer = caller.call(method, json!({"enabled": true})).await;
        assert_eq!(answer["error"]["code"], -32005, "{method}: {answer}");
    }
    // Work is not taken in this version, even now that the worker is free.
    let work = caller.call("pool.infer", json!({})).await;
    assert_eq!(work["error"]["code"], -32601, "{work}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_and_a_computer_paired_only_the_other_way_are_closed_unanswered() {
    let (worker, other) = (Computer::new(), Computer::new());
    // `worker` may send work to `other`, not the other way round.
    pair(&other, &worker).await;
    let address = worker.turn_on().await;
    // The right TLS pin and Noise key of the worker, as a paired computer would know them.
    let code = pool::begin(&worker.daemon, Some(loopback()), CODE_LIFETIME)
        .await
        .unwrap();
    let known = Known {
        key: code.worker,
        pin: format!("sha256/{}", STANDARD.encode(code.tls_key)),
    };
    refused(address, &known, &NoiseKeypair::generate()).await;
    refused(address, &known, &other.key()).await;
    let logged = async {
        while worker.audited("connection_refused") < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(SOON, logged).await.expect("both are logged");

    // With the right, the same computer gets in.
    pair(&worker, &other).await;
    let caller = Caller::connect(address, &known, &other.key()).await;
    assert!(caller.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_says_nothing_is_closed_at_the_pre_auth_limit() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let known = pair(&worker, &primary).await;
    let address = worker.turn_on().await;
    let mut silent = open(address, &known.pin).await;
    let ended = timeout(PRE_AUTH + SOON, frame(&mut silent)).await;
    assert_eq!(ended.expect("closed at the limit"), None);
}

/// The worker's user has a session with a turn running: the model it asked never answers.
#[tokio::test(flavor = "multi_thread")]
async fn while_the_users_own_turn_runs_it_is_busy_and_refuses_work_for_that_reason() {
    let url = crate::common::http::serve_completions(|| async {
        std::future::pending::<()>().await;
        ""
    })
    .await;
    let worker = Computer::with_settings(crate::common::config::settings(format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false"
    )));
    let primary = Computer::new();
    let known = pair(&worker, &primary).await;
    let address = worker.turn_on().await;
    let mut caller = Caller::connect(address, &known, &primary.key())
        .await
        .unwrap();
    assert_eq!(caller.hello().await["unavailable"], Value::Null);

    let project = tempfile::tempdir().unwrap();
    let (session, _events) = worker
        .daemon
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    session.send("go".into()).unwrap();
    let busy = async {
        while caller.hello().await["unavailable"] != "busy" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(SOON * 4, busy).await.expect("hello says busy");
    for work in ["pool.infer", "pool.session_start"] {
        let refused = caller.call(work, json!({})).await;
        assert_eq!(refused["error"]["code"], -32014, "{refused}");
        assert_eq!(refused["error"]["data"]["reason"], "busy", "{refused}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_is_told_to_a_subscriber_and_ends_with_a_resume() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let known = pair(&worker, &primary).await;
    let address = worker.turn_on().await;
    let mut caller = Caller::connect(address, &known, &primary.key())
        .await
        .unwrap();
    let now = caller.call("pool.status_subscribe", json!({})).await;
    assert_eq!(now["result"]["unavailable"], Value::Null, "{now}");

    let paused = pool::pause(&worker.daemon, true).await.unwrap();
    assert_eq!(paused.unavailable, Some(PoolUnavailable::Paused));
    let notice = timeout(SOON * 2, caller.hear()).await.unwrap().unwrap();
    assert_eq!(notice["message"]["method"], "pool.status", "{notice}");
    assert_eq!(notice["message"]["params"]["unavailable"], "paused");
    let refused = caller.call("pool.infer", json!({})).await;
    assert_eq!(refused["error"]["data"]["reason"], "paused", "{refused}");

    let resumed = pool::pause(&worker.daemon, false).await.unwrap();
    assert_eq!(resumed.unavailable, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_it_off_or_revoking_the_computer_closes_the_channel() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let known = pair(&worker, &primary).await;
    let address = worker.turn_on().await;
    let key = primary.key();
    let mut caller = Caller::connect(address, &known, &key).await.unwrap();
    caller.hello().await;
    let off = worker.turn_off().await;
    assert!(!off.enabled && off.addresses.is_empty(), "{off:?}");
    assert_eq!(off.unavailable, Some(PoolUnavailable::Off));
    assert!(caller.ends(Duration::from_secs(1)).await);
    let gone = async {
        while TcpStream::connect(address).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(SOON, gone).await.expect("nothing listens there");

    let address = worker.turn_on().await;
    let mut caller = Caller::connect(address, &known, &key).await.unwrap();
    caller.hello().await;
    let records = pool::of(&worker.daemon).unwrap();
    let id = records.peers()[0].id.clone();
    let (revoked, ended) = tokio::join!(
        records.revoke(&id, Some(PoolRight::Serves)),
        caller.ends(Duration::from_secs(1))
    );
    assert!(revoked.unwrap().found && ended);
    refused(address, &known, &key).await;
}

/// A program started while the channel is open. On Windows it holds a copy of every socket of this
/// process until it ends, so a socket the daemon only drops is not closed for the other side.
struct Bystander(std::process::Child);

impl Bystander {
    fn start() -> Self {
        let (program, arguments): (&str, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "60", "127.0.0.1"])
        } else {
            ("sleep", &["60"])
        };
        let child = std::process::Command::new(program)
            .args(arguments)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        Bystander(child)
    }
}

impl Drop for Bystander {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The channel is closed by a message, not only by the socket being dropped.
#[tokio::test(flavor = "multi_thread")]
async fn a_channel_the_worker_ends_is_closed_though_another_program_holds_its_socket() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let known = pair(&worker, &primary).await;
    let key = primary.key();

    for revoke in [false, true] {
        let address = worker.turn_on().await;
        let mut caller = Caller::connect(address, &known, &key).await.unwrap();
        caller.hello().await;
        let bystander = Bystander::start();
        let records = pool::of(&worker.daemon).unwrap();
        let id = records.peers()[0].id.clone();
        let closed = async {
            loop {
                match caller.socket.next().await {
                    Some(Ok(Message::Close(_))) => return true,
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return false,
                }
            }
        };
        let end = async {
            if revoke {
                records.revoke(&id, Some(PoolRight::Serves)).await.unwrap();
            } else {
                worker.turn_off().await;
            }
        };
        let (closed, ()) = tokio::join!(timeout(SOON, closed), end);
        assert_eq!(closed, Ok(true), "revoke: {revoke}");
        drop(bystander);
    }
}

/// Strangers do not outlive the listener, whether it moves to another address or is turned off: one
/// that upgraded and says nothing, ones silent before TLS, and ones that wait for the rate (16 a
/// second). A recognised computer's channel survives the move.
#[tokio::test(flavor = "multi_thread")]
async fn connections_not_recognised_yet_end_with_the_listener() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let known = pair(&worker, &primary).await;
    let mut address = worker.turn_on().await;
    let mut caller = Caller::connect(address, &known, &primary.key())
        .await
        .unwrap();
    caller.hello().await;
    for moves in [true, false] {
        let mut upgraded = open(address, &known.pin).await;
        let mut silent = Vec::new();
        for _ in 0..20 {
            silent.push(TcpStream::connect(address).await.unwrap());
        }
        // Time for the daemon to accept them, well inside the limits of admission.
        tokio::time::sleep(Duration::from_millis(200)).await;
        if moves {
            // Port 0: another free one.
            address = worker.turn_on().await;
        } else {
            assert!(!worker.turn_off().await.enabled);
        }
        let ended = async {
            assert_eq!(frame(&mut upgraded).await, None);
            for stream in &mut silent {
                let read = stream.read(&mut [0; 1]).await;
                assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
            }
        };
        // Sooner than the pre-auth limit would end them.
        timeout(SOON, ended).await.expect("closed at once");
        if moves {
            caller.hello().await;
        }
    }
    assert!(caller.ends(SOON).await);
}

/// The digest of `worker.json` as the secret store holds it.
fn digest() -> SecretName {
    SecretName::internal("imperium.pool.worker")
}

/// A shell can write `config.toml` and `worker.json`; neither turns worker mode on. The file the
/// daemon saved itself does, at the same address, when the daemon starts again.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_daemons_own_record_turns_it_on_again() {
    let worker = Computer::new();
    let settings = crate::common::config::default_settings;
    let restarted = || start(worker.home.path(), settings(), &worker.secrets);
    let config = Paths::under(worker.home.path()).user_config_file();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[pool.worker]\nenabled = true\n").unwrap();
    assert_eq!(pool::resume(&restarted()).await.unwrap(), None);
    assert!(
        !worker.pool_file("").exists(),
        "nothing of the pool is made"
    );

    let file = worker.pool_file("worker.json");
    let forged = json!({"enabled": true, "paused": false, "on_battery": true, "listen": null});
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, forged.to_string()).unwrap();
    assert_eq!(pool::resume(&restarted()).await.unwrap(), None);

    let address = worker.turn_on().await;
    let saved = std::fs::read(&file).unwrap();
    let vouched = worker.secrets.load(&digest()).unwrap().unwrap();
    worker.turn_off().await;
    assert_eq!(pool::resume(&restarted()).await.unwrap(), None);
    // The file from before, put back: its digest is no longer the one kept.
    std::fs::write(&file, &saved).unwrap();
    assert_eq!(pool::resume(&restarted()).await.unwrap(), None);

    // As if the daemon had stopped while it was on.
    worker.secrets.store(&digest(), &vouched).unwrap();
    let again = async {
        loop {
            // The listener that was just closed may hold the port a moment longer.
            match pool::resume(&restarted()).await {
                Ok(address) => return address,
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    };
    assert_eq!(timeout(SOON, again).await.unwrap(), Some(address));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_listens_on_the_local_network_only() {
    let worker = Computer::new();
    let far = Some("203.0.113.7:7700".parse().unwrap());
    let refused = pool::enable(&worker.daemon, true, far, None).await;
    assert!(
        matches!(refused, Err(pool::PoolError::NotLan(_))),
        "{refused:?}"
    );
    assert!(!pool::status(&worker.daemon).unwrap().enabled);
}

/// Waits until `primary` holds a report of what its one worker has.
async fn reported(primary: &Computer) {
    let pool = pool::of(&primary.daemon).unwrap();
    let limit = Instant::now() + Duration::from_secs(60);
    while pool
        .workers()
        .first()
        .and_then(|w| w.report.as_ref())
        .is_none()
    {
        assert!(Instant::now() < limit, "no report: {:?}", pool.workers());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_pairing_leads_to_the_listener_that_reports() {
    for on_first in [false, true] {
        let (worker, primary) = (Computer::new(), Computer::new());
        if on_first {
            worker.turn_on().await;
        }
        pair(&worker, &primary).await;
        if !on_first {
            worker.turn_on().await;
        }
        reported(&primary).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_address_that_is_taken_does_not_keep_worker_mode_off() {
    let worker = Computer::new();
    let saved = worker.turn_on().await;
    worker.turn_off().await;
    let _holder = loop {
        // The old listener may take a moment to let go of its port.
        match std::net::TcpListener::bind(saved) {
            Ok(holder) => break holder,
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };
    let explicit = pool::enable(&worker.daemon, true, Some(saved), Some(true)).await;
    assert!(explicit.is_err(), "{explicit:?}");
    let on = pool::enable(&worker.daemon, true, None, Some(true))
        .await
        .unwrap();
    assert!(on.enabled, "{on:?}");
    assert_ne!(on.addresses[0].parse::<SocketAddr>().unwrap(), saved);
}
