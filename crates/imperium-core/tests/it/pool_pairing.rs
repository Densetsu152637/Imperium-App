//! Pairing two computers (`imperium_core::pool`) with two daemons in one process, over loopback:
//! what each side records, the codes that fail, what a revocation on either side does and how
//! soon, and the audit log. Who may make the calls is tested in `rpc.rs`
//! (`access_calls_are_answered_only_to_the_users_own_process`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_config::{MemorySecrets, Paths};
use imperium_core::pool::{self, CODE_LIFETIME, PairingCode, PoolError};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::Outcome;
use imperium_protocol::methods::{PoolPeer, PoolRight};
use serde_json::{Value, json};

struct Computer {
    daemon: Arc<DaemonState>,
    home: tempfile::TempDir,
}

impl Computer {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let settings = crate::common::config::default_settings();
        let daemon = DaemonState::with_secrets(
            Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        Computer { daemon, home }
    }

    async fn code(&self, lifetime: Duration) -> PairingCode {
        pool::begin(&self.daemon, Some("127.0.0.1:0".parse().unwrap()), lifetime)
            .await
            .unwrap()
    }

    async fn enter(&self, code: &PairingCode) -> Result<PoolPeer, PoolError> {
        pool::accept(&self.daemon, &code.to_string()).await
    }

    fn peers(&self) -> Vec<PoolPeer> {
        pool::of(&self.daemon).unwrap().peers()
    }

    /// The one computer this one is paired with.
    fn peer(&self) -> PoolPeer {
        let mut peers = self.peers();
        assert_eq!(peers.len(), 1, "{peers:?}");
        peers.remove(0)
    }

    async fn revoke(&self, right: Option<PoolRight>) -> pool::Revoked {
        let id = self.peer().id;
        pool::of(&self.daemon)
            .unwrap()
            .revoke(&id, right)
            .await
            .unwrap()
    }

    fn file(&self, name: &str) -> String {
        let paths = Paths::under(self.home.path());
        std::fs::read_to_string(paths.data_dir().join("pool").join(name)).unwrap_or_default()
    }

    /// The audit log's lines as `event right`.
    fn audited(&self) -> Vec<String> {
        self.file("audit.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .map(|line| {
                assert!(line["at"].is_string(), "{line}");
                let right = line["right"].as_str().unwrap_or("-");
                format!("{} {right}", line["event"].as_str().unwrap())
            })
            .collect()
    }
}

/// Waits until `done`, and fails when that takes longer than `within`.
async fn eventually(what: &str, within: Duration, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < within, "not within {within:?}: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Pairs `primary` with `worker` by a code made on `worker`, and waits for the channel.
async fn pair(worker: &Computer, primary: &Computer) {
    let code = worker.code(CODE_LIFETIME).await;
    let peer = primary.enter(&code).await.unwrap();
    assert!(peer.uses && peer.connected, "{peer:?}");
    // The worker's side opens its end just after it has answered.
    eventually("the worker's end is open", Duration::from_secs(5), || {
        let peers = worker.peers();
        peers.iter().any(|peer| peer.serves && peer.connected)
    })
    .await;
}

fn rights(peer: &PoolPeer) -> (bool, bool) {
    (peer.serves, peer.uses)
}

#[tokio::test(flavor = "multi_thread")]
async fn one_pairing_sets_one_right_on_each_side_and_the_other_way_sets_the_other_pair() {
    let (worker, primary) = (Computer::new(), Computer::new());
    pair(&worker, &primary).await;
    assert_eq!(rights(&worker.peer()), (true, false));
    assert_eq!(rights(&primary.peer()), (false, true));
    assert!(!pool::of(&worker.daemon).unwrap().pairing_open());
    // As kept on disk, too.
    for (computer, serves) in [(&worker, true), (&primary, false)] {
        let kept: Value = serde_json::from_str(&computer.file("peers.json")).unwrap();
        assert_eq!(kept[0]["serves"], serves, "{kept}");
        assert_eq!(kept[0]["uses"], !serves, "{kept}");
        // Only the side that connects learns a TLS pin.
        assert_eq!(kept[0]["tls_pin"].is_string(), !serves, "{kept}");
    }

    pair(&primary, &worker).await;
    assert_eq!(rights(&worker.peer()), (true, true));
    assert_eq!(rights(&primary.peer()), (true, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_an_expired_a_reused_and_another_workers_code_fail() {
    let (worker, other, primary) = (Computer::new(), Computer::new(), Computer::new());

    // Wrong: everything right but the secret, so only the handshake can tell.
    let code = worker.code(CODE_LIFETIME).await;
    let others = other.code(CODE_LIFETIME).await;
    let mut wrong: PairingCode = code.to_string().parse().unwrap();
    wrong.secret = others.to_string().parse::<PairingCode>().unwrap().secret;
    let refused = primary.enter(&wrong).await;
    assert!(matches!(refused, Err(PoolError::Refused)), "{refused:?}");

    // Another worker's: its keys and secret, at this worker's address. The TLS pin refuses it;
    // with this worker's TLS key in it, the Noise key does.
    let mut elsewhere: PairingCode = others.to_string().parse().unwrap();
    elsewhere.addresses.clone_from(&code.addresses);
    let refused = primary.enter(&elsewhere).await;
    assert!(
        matches!(refused, Err(PoolError::Unreachable(_))),
        "{refused:?}"
    );
    elsewhere.tls_key = code.tls_key;
    let refused = primary.enter(&elsewhere).await;
    assert!(matches!(refused, Err(PoolError::Refused)), "{refused:?}");

    // Its own code, and one that leads off the local network.
    let own = worker.enter(&code).await;
    assert!(matches!(own, Err(PoolError::OwnCode)), "{own:?}");
    let mut far: PairingCode = code.to_string().parse().unwrap();
    far.addresses = vec!["203.0.113.7:7700".parse().unwrap()];
    let refused = primary.enter(&far).await;
    assert!(matches!(refused, Err(PoolError::NotLan(_))), "{refused:?}");

    // None of that recorded anything, or used the code up.
    for computer in [&worker, &other, &primary] {
        assert!(computer.peers().is_empty());
    }
    eventually("the refusals are logged", Duration::from_secs(5), || {
        worker.audited().contains(&"pairing_refused -".to_string())
    })
    .await;
    primary.enter(&code).await.unwrap();

    // Reused, by the same computer and by another.
    assert!(primary.enter(&code).await.is_err());
    assert!(other.enter(&code).await.is_err());
    assert_eq!(worker.peers().len(), 1);
    assert!(other.peers().is_empty());

    // Expired.
    let short = Duration::from_millis(100);
    let code = other.code(short).await;
    tokio::time::sleep(short * 3).await;
    assert!(!pool::of(&other.daemon).unwrap().pairing_open());
    assert!(primary.enter(&code).await.is_err());
    assert!(other.peers().is_empty());
    assert_eq!(primary.peers().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_entered_twice_at_once_pairs_one_computer() {
    let (worker, one, two) = (Computer::new(), Computer::new(), Computer::new());
    let code = worker.code(CODE_LIFETIME).await;
    let (first, second) = tokio::join!(one.enter(&code), two.enter(&code));
    assert_ne!(first.is_ok(), second.is_ok(), "{first:?} {second:?}");
    assert_eq!(worker.peers().len(), 1);
    assert_eq!(one.peers().len() + two.peers().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_code_replaces_the_one_before() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let old = worker.code(CODE_LIFETIME).await;
    let new = worker.code(CODE_LIFETIME).await;
    assert!(primary.enter(&old).await.is_err());
    assert!(primary.enter(&new).await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revocation_on_either_side_closes_the_channel_on_both_within_a_second() {
    for worker_revokes in [true, false] {
        let (worker, primary) = (Computer::new(), Computer::new());
        pair(&worker, &primary).await;
        let (revoking, told) = if worker_revokes {
            (&worker, &primary)
        } else {
            (&primary, &worker)
        };
        let started = Instant::now();
        let revoked = revoking.revoke(None).await;
        // It returns once its own end is closed.
        assert!(revoked.found);
        eventually(
            "the other end is closed too",
            Duration::from_secs(1).saturating_sub(started.elapsed()),
            || told.peers().is_empty() && told.audited().contains(&closed(!worker_revokes)),
        )
        .await;
        assert!(revoking.peers().is_empty());
        eventually("this end is logged", Duration::from_secs(5), || {
            revoking.audited().contains(&closed(worker_revokes))
        })
        .await;
    }
}

/// The audit line of the channel's end on the worker, or on the primary.
fn closed(worker: bool) -> String {
    let right = if worker { "serves" } else { "uses" };
    format!("channel_closed {right}")
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_one_direction_leaves_the_other() {
    let (one, two) = (Computer::new(), Computer::new());
    pair(&one, &two).await;
    pair(&two, &one).await;
    assert!(one.revoke(Some(PoolRight::Serves)).await.found);
    assert_eq!(rights(&one.peer()), (false, true));
    eventually("the other half is gone", Duration::from_secs(1), || {
        rights(&two.peer()) == (true, false)
    })
    .await;
    assert!(one.peer().connected && two.peer().connected);
    // A right that is not there is not found.
    assert!(!one.revoke(Some(PoolRight::Serves)).await.found);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_sides_keep_an_audit_log_without_the_code() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let code = worker.code(CODE_LIFETIME).await;
    primary.enter(&code).await.unwrap();
    eventually("the channel is open", Duration::from_secs(5), || {
        worker.audited().len() == 3 && primary.audited().len() == 2
    })
    .await;
    worker.revoke(None).await;
    eventually("the channel is closed", Duration::from_secs(5), || {
        worker.audited().len() == 5 && primary.audited().len() == 4
    })
    .await;
    let mut lines = worker.audited();
    // The end of the channel and the revocation are written by two tasks.
    lines[3..].sort();
    assert_eq!(
        lines,
        [
            "code_made -",
            "paired serves",
            "channel_opened serves",
            "channel_closed serves",
            "revoked serves",
        ]
    );
    assert_eq!(
        primary.audited(),
        [
            "paired uses",
            "channel_opened uses",
            "revoked_by_peer uses",
            "channel_closed uses",
        ]
    );
    let secret = code.to_string();
    for text in [worker.file("audit.jsonl"), primary.file("audit.jsonl")] {
        assert!(!text.contains(&secret), "{text}");
    }
}

/// One `pool.*` call by the user, as the desktop app or the `imperium` command makes it.
async fn call(connection: &mut Connection, id: i64, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    let handled = connection.handle_text(&request.to_string());
    let response = match handled.deferred {
        Some(later) => later.await,
        None => handled.response.expect("a reply"),
    };
    match response.outcome {
        Outcome::Result(result) => result,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_pairs_lists_and_revokes_over_the_protocol() {
    let (worker, primary) = (Computer::new(), Computer::new());
    let user = |computer: &Computer| {
        Connection::new(Arc::clone(&computer.daemon)).as_desktop_app_for_tests()
    };
    let (mut there, mut here) = (user(&worker), user(&primary));
    let hello = json!({"client": {"name": "test", "version": "0"}, "protocol": PROTOCOL_VERSION});
    for connection in [&mut there, &mut here] {
        call(connection, 1, "system.handshake", hello.clone()).await;
    }
    let listen = json!({"listen": "127.0.0.1:0"});
    let offer = call(&mut there, 2, "pool.pair_begin", listen).await;
    assert_eq!(offer["expires_in_s"], 300);
    let open = call(&mut there, 3, "pool.peers", json!({})).await;
    assert_eq!(open, json!({"peers": [], "pairing_open": true}));

    let code = json!({"code": offer["code"]});
    let paired = call(&mut here, 2, "pool.pair_accept", code).await;
    assert_eq!(paired["peer"]["uses"], true, "{paired}");
    let listed = call(&mut there, 4, "pool.peers", json!({})).await;
    assert_eq!(listed["pairing_open"], false, "{listed}");
    assert_eq!(listed["peers"][0]["serves"], true, "{listed}");

    // Only the side that sends work has a worker, connected over the channel the pairing left.
    let status = call(&mut here, 5, "pool.status", json!({})).await;
    assert_eq!(status["workers"][0]["id"], paired["peer"]["id"], "{status}");
    assert_eq!(status["workers"][0]["state"], "connected", "{status}");
    let none = call(&mut there, 5, "pool.status", json!({})).await;
    // A build with the relay also reports its switch, which starts off.
    let mut idle = json!({"workers": []});
    if cfg!(feature = "pool-relay") {
        idle["relay"] = json!({"on": false, "remote_access": false, "capped": false});
    }
    assert_eq!(none, idle);

    let id = json!({"id": paired["peer"]["id"], "right": "uses"});
    let revoked = call(&mut here, 3, "pool.revoke", id).await;
    assert_eq!(revoked["found"], true, "{revoked}");
    let none = call(&mut here, 4, "pool.peers", json!({})).await;
    assert_eq!(none["peers"], json!([]));
}
