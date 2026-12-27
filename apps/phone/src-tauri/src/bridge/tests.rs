//! The command layer over the in-memory transport of `imperium-phone-link`: pairing, calls,
//! notifications, losing a computer, revocation and a changed key.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use imperium_phone_link::fake::{self, FakeLink, FakeListener, FakeTransport};
use imperium_phone_link::{Credential, LinkError, MemoryCredential, Paired, Token, Transport};
use imperium_protocol::jsonrpc::{ErrorObject, Notification, Request, Response};
use imperium_protocol::{PROTOCOL_VERSION, ProtocolVersion};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::*;
use crate::lock::{AuthError, Authenticator};

/// Answers each authentication with the value it holds; waits while it holds none.
pub(super) struct FakeAuth {
    pub(super) answer: watch::Sender<Option<Result<(), AuthError>>>,
    pub(super) asked: AtomicUsize,
}

impl Default for FakeAuth {
    fn default() -> Self {
        FakeAuth {
            answer: watch::Sender::new(Some(Ok(()))),
            asked: AtomicUsize::new(0),
        }
    }
}

impl Authenticator for FakeAuth {
    fn authenticate(&self) -> BoxFuture<'_, Result<(), AuthError>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let mut answer = self.answer.subscribe();
        Box::pin(async move {
            let answer = answer.wait_for(Option::is_some).await.unwrap();
            answer.unwrap()
        })
    }
}

pub(super) const NOW: u64 = 1_800_000_000;
pub(super) const HOST: &str = "10.0.0.5";

pub(super) fn entry(host: &str, pin_byte: &str) -> PairingEntry {
    PairingEntry::Link {
        uri: format!(
            "imperium-pair:2?u=wss://{host}:7681/noise&k={}&n={}&s={}&e={}",
            pin_byte.repeat(32),
            "cd".repeat(32),
            "02".repeat(32),
            NOW + 60
        ),
    }
}

/// Hands out one in-memory transport per address and scripted answers to pairings.
#[derive(Default)]
pub(super) struct FakeDialer {
    transports: Mutex<HashMap<String, Arc<FakeTransport>>>,
    pairings: Mutex<Vec<Result<Paired, LinkError>>>,
    /// The key each link was opened with, in order.
    pub(super) pins: Mutex<Vec<String>>,
}

impl FakeDialer {
    /// A computer at `host`; its side of the links comes back.
    pub(super) fn computer(&self, host: &str) -> (Arc<FakeTransport>, FakeListener) {
        let (transport, listener) = fake::pair();
        let transport = Arc::new(transport);
        self.transports
            .lock()
            .unwrap()
            .insert(format!("wss://{host}:7681/rpc"), Arc::clone(&transport));
        (transport, listener)
    }

    pub(super) fn answer_pairing(&self, answer: Result<&str, LinkError>) {
        self.pairings
            .lock()
            .unwrap()
            .push(answer.map(|token| Paired {
                device_id: "device".into(),
                token: Token::new(token),
            }));
    }
}

impl Dialer for FakeDialer {
    fn transport(&self, computer: &Computer) -> Result<Arc<dyn Transport>, LinkError> {
        self.pins.lock().unwrap().push(computer.pin.clone());
        let transports = self.transports.lock().unwrap();
        let transport = transports.get(&computer.url).expect("a known computer");
        Ok(Arc::clone(transport) as Arc<dyn Transport>)
    }

    fn pair<'a>(
        &'a self,
        _request: &'a PairRequest,
        _device: &'a str,
    ) -> BoxFuture<'a, Result<Paired, LinkError>> {
        let answer = self.pairings.lock().unwrap().remove(0);
        Box::pin(async move { answer })
    }
}

/// A bridge over fakes, with everything it emitted.
pub(super) struct Fixture {
    pub(super) bridge: Bridge,
    pub(super) dialer: Arc<FakeDialer>,
    pub(super) credentials: Arc<MemoryCredential>,
    pub(super) events: Arc<Mutex<Vec<BridgeEvent>>>,
    pub(super) auth: Arc<FakeAuth>,
    _dir: tempfile::TempDir,
}

pub(super) fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let dialer = Arc::new(FakeDialer::default());
    let credentials = Arc::new(MemoryCredential::new());
    let auth = Arc::new(FakeAuth::default());
    let bridge = Bridge::new(
        Arc::clone(&dialer) as Arc<dyn Dialer>,
        Arc::clone(&credentials) as Arc<dyn Credential>,
        ComputerStore::open(dir.path()).unwrap(),
        Arc::new(AppLock::open(dir.path(), auth.clone())),
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    bridge.subscribe(Box::new(move |event| sink.lock().unwrap().push(event)));
    Fixture {
        bridge,
        dialer,
        credentials,
        events,
        auth,
        _dir: dir,
    }
}

impl Fixture {
    pub(super) fn status(&self, id: &str) -> LinkStatus {
        self.view(id).status
    }

    pub(super) fn view(&self, id: &str) -> ComputerView {
        self.bridge
            .computers()
            .into_iter()
            .find(|computer| computer.id == id)
            .expect("a paired computer")
    }

    pub(super) async fn wait_for(&self, id: &str, status: LinkStatus) {
        tokio::time::timeout(Duration::from_secs(120), async {
            while self.status(id) != status {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{id} never became {status:?}: {:?}", self.view(id)));
    }

    /// Pairs with the computer at `host` and waits for its link.
    pub(super) async fn pair(&self, host: &str, pin_byte: &str, token: &str) -> String {
        self.dialer.answer_pairing(Ok(token));
        let paired = self.bridge.pair(entry(host, pin_byte), "Phone", NOW).await;
        let id = paired.unwrap().id;
        self.wait_for(&id, LinkStatus::Connected).await;
        id
    }

    async fn call(&self, id: &str, method: &str) -> Result<Value, BridgeError> {
        self.bridge.call(id, method.into(), json!({})).await
    }
}

/// A daemon that names itself in every answer.
fn named(name: &'static str) -> impl Fn(&str, Value) -> Result<Value, ErrorObject> + Send + Sync {
    move |method, _| match method {
        "denied" => Err(ErrorObject::new(-32005, "not allowed")),
        _ => Ok(json!({"computer": name, "method": method})),
    }
}

#[tokio::test(start_paused = true)]
async fn each_computer_has_its_own_link_and_calls_reach_the_one_they_name() {
    let f = fixture();
    let (_a, listener) = f.dialer.computer("10.0.0.5");
    fake::serve_daemon(listener, PROTOCOL_VERSION, named("a"));
    let (_b, listener) = f.dialer.computer("10.0.0.6");
    fake::serve_daemon(listener, PROTOCOL_VERSION, named("b"));
    let a = f.pair("10.0.0.5", "aa", "token-a").await;
    let b = f.pair("10.0.0.6", "bb", "token-b").await;
    assert_ne!(a, b);
    assert_eq!(f.call(&a, "session.list").await.unwrap()["computer"], "a");
    assert_eq!(f.call(&b, "session.list").await.unwrap()["computer"], "b");

    let denied = f.call(&a, "denied").await.unwrap_err();
    assert_eq!(denied.kind, ErrorKind::Rpc);
    assert_eq!(denied.rpc.unwrap().code, -32005);
    assert_eq!(f.status(&a), LinkStatus::Connected, "an error is an answer");

    f.bridge.unpair(&a).unwrap();
    assert_eq!(f.bridge.computers().len(), 1);
    assert!(f.credentials.load(&a).unwrap().is_none());
    assert!(f.credentials.load(&b).unwrap().is_some());
    assert_eq!(
        f.call(&a, "session.list").await.unwrap_err().kind,
        ErrorKind::Unpaired
    );
}

#[tokio::test(start_paused = true)]
async fn a_queued_approval_arrives_and_is_answered() {
    let f = fixture();
    let (_transport, mut listener) = f.dialer.computer(HOST);
    let answers = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&answers);
    tokio::spawn(async move {
        let mut link = listener.accept().await.unwrap();
        while let Some(frame) = link.recv().await {
            let request: Request = serde_json::from_str(&frame).unwrap();
            let result = match request.method.as_str() {
                "system.handshake" => json!({
                    "daemon": {"name": "d", "version": "0"},
                    "protocol": PROTOCOL_VERSION,
                    "server": false,
                }),
                method => {
                    log.lock()
                        .unwrap()
                        .push((method.to_string(), request.params));
                    json!({"found": true})
                }
            };
            link.send(serde_json::to_string(&Response::success(request.id, result)).unwrap());
            if request.method == "system.handshake" {
                let note = Notification::new("approval.requested", json!({"id": 7}));
                link.send(serde_json::to_string(&note).unwrap());
            }
        }
    });
    let id = f.pair(HOST, "aa", "token").await;
    let expected = BridgeEvent::Notification {
        computer: id.clone(),
        method: "approval.requested".into(),
        params: json!({"id": 7}),
    };
    while !f.events.lock().unwrap().contains(&expected) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let params = json!({"id": 7, "approve": true});
    f.bridge
        .call(&id, "approvals.respond".into(), params.clone())
        .await
        .unwrap();
    assert_eq!(
        *answers.lock().unwrap(),
        [("approvals.respond".to_string(), Some(params))]
    );
}

/// A computer that completes each handshake and hands over its side of the link; dropping that
/// closes the link, as the computer does when it stops or revokes the phone.
fn handed_over(mut listener: FakeListener) -> mpsc::UnboundedReceiver<FakeLink> {
    let (ready, links) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(mut link) = listener.accept().await {
            let request: Request = serde_json::from_str(&link.recv().await.unwrap()).unwrap();
            let result = json!({
                "daemon": {"name": "d", "version": "0"},
                "protocol": PROTOCOL_VERSION,
                "server": false,
            });
            link.send(serde_json::to_string(&Response::success(request.id, result)).unwrap());
            if ready.send(link).is_err() {
                return;
            }
        }
    });
    links
}

#[tokio::test(start_paused = true)]
async fn a_lost_computer_is_offline_and_connects_again() {
    let f = fixture();
    let (transport, listener) = f.dialer.computer(HOST);
    let mut links = handed_over(listener);
    let id = f.pair(HOST, "aa", "token").await;
    transport.fail_next(LinkError::Io("unreachable".into()));
    drop(links.recv().await.unwrap());
    f.wait_for(&id, LinkStatus::Offline).await;
    assert_eq!(
        f.call(&id, "session.list").await.unwrap_err().kind,
        ErrorKind::Offline
    );
    f.wait_for(&id, LinkStatus::Connected).await;
    assert_eq!(transport.attempts(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_computer_that_stops_answering_is_given_up_and_tried_again() {
    let f = fixture();
    let (transport, mut listener) = f.dialer.computer(HOST);
    tokio::spawn(async move {
        let mut links = Vec::new();
        while let Some(mut link) = listener.accept().await {
            let request: Request = serde_json::from_str(&link.recv().await.unwrap()).unwrap();
            let result = json!({
                "daemon": {"name": "d", "version": "0"},
                "protocol": PROTOCOL_VERSION,
                "server": false,
            });
            link.send(serde_json::to_string(&Response::success(request.id, result)).unwrap());
            // Kept open, and never answered again.
            links.push(link);
        }
    });
    let id = f.pair(HOST, "aa", "token").await;
    let lost = f.call(&id, "session.list").await.unwrap_err();
    assert_eq!(lost.kind, ErrorKind::Offline);
    while transport.attempts() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f.wait_for(&id, LinkStatus::Connected).await;
}

#[tokio::test(start_paused = true)]
async fn a_revoked_phone_is_shown_unpaired_and_its_token_is_deleted() {
    let f = fixture();
    let (transport, listener) = f.dialer.computer(HOST);
    let mut links = handed_over(listener);
    let id = f.pair(HOST, "aa", "old-token").await;
    // What `imperium phone revoke` does to a connected phone: its token is no longer accepted and
    // its link is closed. The app finds out by itself.
    transport.require_token(Token::new("new-token"));
    drop(links.recv().await.unwrap());
    f.wait_for(&id, LinkStatus::Unpaired).await;
    assert!(f.credentials.load(&id).unwrap().is_none());
    assert_eq!(
        f.call(&id, "session.list").await.unwrap_err().kind,
        ErrorKind::Unpaired
    );

    // Without a token there is nothing to try with.
    let attempts = transport.attempts();
    f.bridge.reconnect(&id).unwrap();
    f.wait_for(&id, LinkStatus::Unpaired).await;
    assert_eq!(transport.attempts(), attempts);

    // Pairing again brings the same computer back.
    assert_eq!(f.pair(HOST, "aa", "new-token").await, id);
}

#[tokio::test(start_paused = true)]
async fn a_changed_key_asks_to_pair_again_and_is_never_trusted() {
    let f = fixture();
    let (transport, listener) = f.dialer.computer(HOST);
    fake::serve_daemon(listener, PROTOCOL_VERSION, named("a"));
    let id = f.pair(HOST, "aa", "token").await;
    for _ in 0..2 {
        transport.fail_next(LinkError::PinMismatch);
        let attempts = transport.attempts();
        f.bridge.shared.registry().links.remove(&id);
        f.bridge.reconnect(&id).unwrap();
        f.wait_for(&id, LinkStatus::CertificateChanged).await;
        let message = f.view(&id).message.unwrap();
        assert!(message.contains("re-pair"), "{message}");
        // It does not try by itself, however long it waits.
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!(transport.attempts(), attempts + 1);
        assert_eq!(
            f.call(&id, "session.list").await.unwrap_err().kind,
            ErrorKind::CertificateChanged
        );
    }
    let old = "aa".repeat(32);
    assert!(f.dialer.pins.lock().unwrap().iter().all(|pin| *pin == old));

    // Only the user's new pairing changes the key.
    assert_eq!(f.pair(HOST, "bb", "token-2").await, id);
    assert_eq!(
        f.dialer.pins.lock().unwrap().last().unwrap(),
        &"bb".repeat(32)
    );
}

#[tokio::test(start_paused = true)]
async fn an_incompatible_computer_stops_the_link() {
    let f = fixture();
    let (transport, listener) = f.dialer.computer(HOST);
    let newer = ProtocolVersion {
        major: PROTOCOL_VERSION.major + 1,
        minor: 0,
    };
    fake::serve_daemon(listener, newer, named("a"));
    f.dialer.answer_pairing(Ok("token"));
    let paired = f.bridge.pair(entry(HOST, "aa"), "Phone", NOW).await;
    let id = paired.unwrap().id;
    f.wait_for(&id, LinkStatus::Stopped).await;
    assert_eq!(transport.attempts(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_pairing_leaves_nothing_behind() {
    let f = fixture();
    f.dialer
        .answer_pairing(Err(LinkError::PairingRefused("the code is wrong".into())));
    let refused = f.bridge.pair(entry(HOST, "aa"), "Phone", NOW).await;
    assert_eq!(refused.unwrap_err().kind, ErrorKind::PairingRefused);
    assert!(f.bridge.computers().is_empty());
    assert!(f.credentials.load("computer-0").unwrap().is_none());
}

/// The methods the computer at `HOST` received, the handshake and the link's own check that it
/// still answers (sent whenever the link was quiet) apart.
fn received(f: &Fixture) -> Arc<Mutex<Vec<String>>> {
    let methods = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&methods);
    let (_transport, listener) = f.dialer.computer(HOST);
    fake::serve_daemon(listener, PROTOCOL_VERSION, move |method, _| {
        if method != "system.ping" {
            log.lock().unwrap().push(method.to_string());
        }
        Ok(json!({}))
    });
    methods
}

#[tokio::test(start_paused = true)]
async fn with_the_lock_on_an_approval_is_not_sent_before_the_user_authenticates() {
    let f = fixture();
    let sent = received(&f);
    let id = f.pair(HOST, "aa", "token").await;
    f.auth.answer.send_replace(None);
    let call = f.call(&id, "approvals.respond");
    tokio::pin!(call);
    // Longer than a call may take: the prompt does not count against it.
    let early = tokio::time::timeout(Duration::from_secs(600), &mut call).await;
    assert!(early.is_err());
    assert!(sent.lock().unwrap().is_empty());
    f.auth.answer.send_replace(Some(Ok(())));
    call.await.unwrap();
    assert_eq!(*sent.lock().unwrap(), ["approvals.respond"]);
}

#[tokio::test(start_paused = true)]
async fn a_lock_that_cannot_be_opened_sends_nothing() {
    let f = fixture();
    let sent = received(&f);
    let id = f.pair(HOST, "aa", "token").await;
    for error in [AuthError::NotSetUp, AuthError::Refused] {
        f.auth.answer.send_replace(Some(Err(error)));
        let refused = f.call(&id, "approvals.respond").await.unwrap_err();
        assert_eq!(refused, BridgeError::from(error));
        assert_eq!(refused.kind, ErrorKind::Locked);
    }
    assert!(sent.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn with_the_lock_off_an_approval_is_sent_at_once() {
    let f = fixture();
    let sent = received(&f);
    let id = f.pair(HOST, "aa", "token").await;
    f.bridge.lock().set(false).await.unwrap();
    f.auth.answer.send_replace(None);
    let asked = f.auth.asked.load(Ordering::SeqCst);
    f.call(&id, "approvals.respond").await.unwrap();
    assert_eq!(f.auth.asked.load(Ordering::SeqCst), asked);
    assert_eq!(*sent.lock().unwrap(), ["approvals.respond"]);
}

#[tokio::test(start_paused = true)]
async fn agent_resume_and_suggestion_start_wait_for_the_authenticator() {
    let f = fixture();
    let sent = received(&f);
    let id = f.pair(HOST, "aa", "token").await;
    f.auth.answer.send_replace(Some(Err(AuthError::Refused)));
    for method in ["environments.agent_resume", "initiative.start"] {
        let refused = f.call(&id, method).await.unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Locked);
    }
    assert!(sent.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn restarting_the_links_makes_their_transport_again() {
    let f = fixture();
    let (_transport, listener) = f.dialer.computer(HOST);
    fake::serve_daemon(listener, PROTOCOL_VERSION, named("a"));
    let id = f.pair(HOST, "aa", "token").await;
    f.call(&id, "session.list").await.unwrap();
    f.bridge.restart_all();
    // A call to a link that is still connecting is refused as offline, so wait for it.
    f.wait_for(&id, LinkStatus::Connected).await;
    f.call(&id, "session.list").await.unwrap();
    assert_eq!(f.dialer.pins.lock().unwrap().len(), 2);
}
