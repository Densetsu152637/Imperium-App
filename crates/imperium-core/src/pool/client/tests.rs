//! The client against a worker made here: the listener a daemon that takes work will have, with
//! the test at its end of the channel.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::get;
use imperium_config::{Config, Layer, MemorySecrets, Paths};
use imperium_protocol::methods::PoolWorkerState;
use imperium_remote_proto::noise::Responder;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::super::channel::Message;
use super::super::peers::Reach;
use super::*;
use crate::tls_listener::TlsServer;

/// Longer than a few attempts take, waits between them included.
const SOON: Duration = Duration::from_secs(20);

struct Worker {
    key: Arc<NoiseKeypair>,
    tls: Arc<TlsServer>,
    _dir: tempfile::TempDir,
}

/// One address of a worker; it is gone when this is dropped.
struct Listening {
    address: SocketAddr,
    /// Requests to upgrade that arrived, whatever came of them.
    requests: Arc<AtomicUsize>,
    links: mpsc::UnboundedReceiver<Link<WebSocket>>,
    serving: JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

#[derive(Clone)]
struct Door {
    key: Arc<NoiseKeypair>,
    requests: Arc<AtomicUsize>,
    links: mpsc::UnboundedSender<Link<WebSocket>>,
}

async fn upgrade(State(door): State<Door>, ws: WebSocketUpgrade) -> Response {
    door.requests.fetch_add(1, Ordering::SeqCst);
    ws.on_upgrade(move |mut socket| async move {
        let Some(first) = socket.next_frame().await else {
            return;
        };
        let Ok(read) = Responder::read(Mode::Bound, &door.key, None, &first) else {
            return;
        };
        let (noise, reply) = read.accept().unwrap();
        if socket.send_frame(reply).await {
            let _ = door.links.send(Link { socket, noise });
        }
    })
}

impl Worker {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let tls = TlsServer::open(dir.path().join("tls"), vec!["localhost".into()]).unwrap();
        Worker {
            key: Arc::new(NoiseKeypair::generate()),
            tls: Arc::new(tls),
            _dir: dir,
        }
    }

    async fn listen(&self) -> Listening {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let (links, arrived) = mpsc::unbounded_channel();
        let app = Router::new().route(PATH, get(upgrade)).with_state(Door {
            key: Arc::clone(&self.key),
            requests: Arc::clone(&requests),
            links,
        });
        let tls = Arc::clone(&self.tls);
        let serving = tokio::spawn(async move {
            let _ = tls_listener::serve(listener, tls, app).await;
        });
        Listening {
            address,
            requests,
            links: arrived,
            serving,
        }
    }
}

impl Listening {
    async fn next(&mut self) -> Link<WebSocket> {
        timeout(SOON, self.links.recv())
            .await
            .expect("a channel in time")
            .expect("the listener runs")
    }
}

/// A daemon that was paired with `worker` as one to send work to, under the TLS pin `pin`.
struct Prompter {
    daemon: Arc<DaemonState>,
    pool: Arc<Pool>,
    _home: tempfile::TempDir,
}

impl Prompter {
    fn new(worker: &Worker, pin: String, address: SocketAddr) -> Self {
        let home = tempfile::tempdir().unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let daemon = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        let pool = super::super::of(&daemon).unwrap();
        let reach = Reach {
            tls_pin: pin,
            addresses: vec![address],
        };
        pool.peers
            .grant(&worker.key.public(), "worker", PoolRight::Uses, Some(reach))
            .unwrap();
        start(&daemon).unwrap();
        Prompter {
            daemon,
            pool,
            _home: home,
        }
    }

    async fn becomes(&self, state: PoolWorkerState) {
        let started = Instant::now();
        while self.pool.workers()[0].state != state {
            assert!(started.elapsed() < SOON, "not {state:?} in time");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_with_another_tls_key_is_refused_before_the_upgrade() {
    let (worker, other) = (Worker::new(), Worker::new());
    let mut listening = worker.listen().await;

    let refusing = Prompter::new(&worker, other.tls.spki_pin(), listening.address);
    refusing.becomes(PoolWorkerState::Lost).await;
    let why = connect(&other.tls.spki_pin(), &[listening.address])
        .await
        .err()
        .expect("refused");
    assert!(why.contains("not the pinned one"), "{why}");
    assert_eq!(listening.requests.load(Ordering::SeqCst), 0);

    // With the right pin the same listener gets the request, so the count above means something.
    let prompter = Prompter::new(&worker, worker.tls.spki_pin(), listening.address);
    let _link = listening.next().await;
    prompter.becomes(PoolWorkerState::Connected).await;
    assert_eq!(listening.requests.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_with_another_noise_key_is_refused() {
    let (paired, mut impostor) = (Worker::new(), Worker::new());
    impostor.tls = Arc::clone(&paired.tls);
    let mut listening = impostor.listen().await;
    let prompter = Prompter::new(&paired, paired.tls.spki_pin(), listening.address);
    prompter.becomes(PoolWorkerState::Lost).await;
    assert!(listening.links.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_reports_a_new_address_is_reached_there() {
    let worker = Worker::new();
    let mut old = worker.listen().await;
    let mut new = worker.listen().await;
    let prompter = Prompter::new(&worker, worker.tls.spki_pin(), old.address);
    let mut link = old.next().await;
    let moved = Message::Addresses {
        addresses: vec![new.address],
    };
    assert!(link.say(&moved).await);
    let started = Instant::now();
    let known = || prompter.pool.peers.list()[0].addresses.clone();
    while known() != [new.address, old.address] {
        assert!(started.elapsed() < SOON, "{:?}", known());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // It leaves the old address.
    drop((old, link));
    let mut link = new.next().await;
    prompter.becomes(PoolWorkerState::Connected).await;
    assert_eq!(link.hear().await, Some(Message::Beat { seq: 1 }));
    // A daemon started again reads the new address too. It is written by a task of its own.
    let file = prompter.daemon.data_dir().join("pool/peers.json");
    let kept = || std::fs::read_to_string(&file).unwrap_or_default();
    let started = Instant::now();
    while !kept().contains(&new.address.to_string()) {
        assert!(started.elapsed() < SOON, "{}", kept());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The prompter's side has no dispatcher: a call that a worker sends is not a message of the
/// channel, so it is neither made nor answered and the channel ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_the_worker_is_not_made() {
    let worker = Worker::new();
    let mut listening = worker.listen().await;
    let prompter = Prompter::new(&worker, worker.tls.spki_pin(), listening.address);
    let id = prompter.pool.workers()[0].id.clone();
    let config = prompter.daemon.paths().user_config_file();
    let before = std::fs::read_to_string(&config).ok();

    for (method, params) in [
        ("pool.revoke", json!({"id": id})),
        ("config.set", json!({"key": "load.settle_s", "value": 1})),
    ] {
        let mut link = listening.next().await;
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        for frame in link.noise.seal(call.to_string().as_bytes()).unwrap() {
            assert!(link.socket.send_frame(frame).await);
        }
        let ended = async {
            while let Some(heard) = link.hear().await {
                assert!(matches!(heard, Message::Beat { .. }), "{method}: {heard:?}");
            }
        };
        timeout(SOON, ended).await.expect("the channel ends");
        // `hear` stops at anything that is not a message too, such as an answer.
        assert!(link.socket.next_frame().await.is_none(), "{method}");
    }

    assert!(prompter.pool.peers.with(&id, PoolRight::Uses).is_some());
    assert_eq!(std::fs::read_to_string(&config).ok(), before);
    assert!(prompter.daemon.sessions().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_worker_is_not_reached_again() {
    let worker = Worker::new();
    let mut listening = worker.listen().await;
    let prompter = Prompter::new(&worker, worker.tls.spki_pin(), listening.address);
    let mut link = listening.next().await;
    prompter.becomes(PoolWorkerState::Connected).await;
    // The worker takes its half back.
    assert!(link.say(&Message::Revoked).await);
    let started = Instant::now();
    while !prompter.pool.workers().is_empty() {
        assert!(started.elapsed() < SOON);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(link);
    assert!(
        timeout(Duration::from_secs(2), listening.links.recv())
            .await
            .is_err()
    );
}
