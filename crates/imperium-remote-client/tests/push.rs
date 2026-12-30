//! Push over the fake relay: registration, the computer's key, sealed titles. A proxy between the
//! phone and the relay stands for a relay that says what it was not asked.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use imperium_config::seal_push;
use imperium_phone_link::{
    Credential, CredentialError, Duplex, MemoryCredential, Token, Transport,
};
use imperium_relay_fake::{Endpoint, FakeRelay, Link, Server};
use imperium_remote_client::{
    NoPushToken, Push, PushPlatform, PushToken, PushTransport, RelayRoute, RelayTransport,
    encode_hex, forget_push,
};
use imperium_remote_proto::control::{Control, LinkMessage, Register};
use imperium_remote_proto::frame::{CREDIT_WINDOW, RelayMessage};
use imperium_remote_proto::keys::{Addr, NoiseKeypair, RelaySigningKey};
use imperium_remote_proto::noise::{Channel, Mode, Responder};
use imperium_remote_proto::ticket::Ticket;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

const ACCOUNT: &str = "phone-account-key";
const KEY: [u8; 32] = [5; 32];
const PUSH_TOKEN: &[u8] = b"platform-token-secret";

struct Given(bool);

impl PushToken for Given {
    fn current(&self) -> Option<(PushPlatform, Vec<u8>)> {
        Some((PushPlatform::Fcm, PUSH_TOKEN.to_vec()))
    }

    fn titles(&self) -> bool {
        self.0
    }
}

async fn next(link: &Link) -> Vec<u8> {
    loop {
        if let Some(bytes) = link.recv() {
            return bytes;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// What the computer read from the channel.
type Seen = Arc<Mutex<Vec<String>>>;

/// Sends its push key to each phone, echoes requests and notes all it reads.
async fn computer(link: Link, noise: NoiseKeypair, addr: Addr, seen: Seen) {
    let mut channels: HashMap<u32, Option<Channel>> = HashMap::new();
    loop {
        let bytes = next(&link).await;
        let Ok(message) = RelayMessage::decode(&bytes) else {
            continue;
        };
        let send = |peer_id, message| {
            let data = RelayMessage::Data { peer_id, message };
            link.send(&data.encode().unwrap()).unwrap();
        };
        let grant = |peer_id, bytes| {
            let credit = RelayMessage::Credit { peer_id, bytes };
            link.send(&credit.encode().unwrap()).unwrap();
        };
        match message {
            RelayMessage::Open { peer_id, .. } => {
                channels.insert(peer_id, None);
                grant(peer_id, CREDIT_WINDOW);
            }
            RelayMessage::Data { peer_id, message } => {
                grant(peer_id, message.len() as u32);
                let slot = channels.get_mut(&peer_id).unwrap();
                let mut out = VecDeque::new();
                if let Some(channel) = slot {
                    let Some(text) = channel.open(&message).unwrap() else {
                        continue;
                    };
                    let text = String::from_utf8(text).unwrap();
                    seen.lock().unwrap().push(text.clone());
                    if !text.contains("relay.push_handle") {
                        out.extend(channel.seal(text.as_bytes()).unwrap());
                    }
                } else {
                    let responder =
                        Responder::read(Mode::Bound, &noise, Some(&addr), &message).unwrap();
                    let (mut channel, reply) = responder.accept().unwrap();
                    send(peer_id, reply);
                    let notice = serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": "relay.push_key",
                        "params": { "key": encode_hex(&KEY) },
                    });
                    out.extend(channel.seal(notice.to_string().as_bytes()).unwrap());
                    *slot = Some(channel);
                }
                // The phone's window is far larger than what a test sends.
                for part in out {
                    send(peer_id, part);
                }
            }
            _ => {}
        }
    }
}

/// What the proxy adds before the next message of the relay.
type Injected = Arc<Mutex<VecDeque<Vec<u8>>>>;

/// A relay in front of the fake one that can say anything to the phone.
async fn proxy(upstream: String, injected: Injected) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/connect", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let authorization = Arc::new(Mutex::new(None));
            let seen = Arc::clone(&authorization);
            #[allow(clippy::result_large_err)]
            let read =
                move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
                    *seen.lock().unwrap() = request.headers().get("authorization").cloned();
                    Ok(response)
                };
            let mut phone = tokio_tungstenite::accept_hdr_async(stream, read)
                .await
                .unwrap();
            let mut request = upstream.as_str().into_client_request().unwrap();
            let value = authorization.lock().unwrap().clone().unwrap();
            request.headers_mut().insert("authorization", value);
            let host = request.uri().authority().unwrap().to_string();
            let tcp = tokio::net::TcpStream::connect(host).await.unwrap();
            let (mut relay, _) = tokio_tungstenite::client_async(request, tcp).await.unwrap();
            let injected = Arc::clone(&injected);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        message = phone.next() => {
                            let Some(Ok(message)) = message else { return };
                            if relay.send(message).await.is_err() {
                                return;
                            }
                        }
                        message = relay.next() => {
                            let Some(Ok(message)) = message else { return };
                            let added: Vec<_> = injected.lock().unwrap().drain(..).collect();
                            for bytes in added {
                                if phone.send(Message::Binary(bytes.into())).await.is_err() {
                                    return;
                                }
                            }
                            if phone.send(message).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    url
}

struct World {
    relay: FakeRelay,
    _server: Server,
    url: String,
    injected: Injected,
    seen: Seen,
    store: Arc<MemoryCredential>,
    daemon: [u8; 32],
    addr: Addr,
    seed: [u8; 32],
    ticket: Vec<u8>,
    noise_token: Token,
}

impl World {
    async fn new() -> World {
        let relay = FakeRelay::new("relay.test");
        relay.add_account(ACCOUNT);
        let server = Server::start(relay.clone()).await.unwrap();
        let key = RelaySigningKey::generate();
        let noise = NoiseKeypair::generate();
        let daemon = noise.public().0;
        let link = relay.open(Endpoint::Daemon, ACCOUNT).unwrap();
        let LinkMessage::Control(challenge) = LinkMessage::decode(&next(&link).await).unwrap()
        else {
            panic!("no challenge");
        };
        let Control::Challenge(challenge) = *challenge else {
            panic!("no challenge");
        };
        let register = Register::sign(&key, &challenge, &relay.host());
        link.send(&Control::Register(register).encode()).unwrap();
        let addr = Addr::of_daemon(&key.public());
        let phone = RelaySigningKey::generate();
        let ticket = Ticket::bound(&key, phone.public(), relay.now() + 3600).encode();
        let seen = Seen::default();
        tokio::spawn(computer(link, noise, addr, Arc::clone(&seen)));
        let injected = Injected::default();
        let upstream = server.daemon_url().replace("/v1/daemon", "/v1/connect");
        let url = proxy(upstream, Arc::clone(&injected)).await;
        World {
            relay,
            _server: server,
            url,
            injected,
            seen,
            store: Arc::new(MemoryCredential::new()),
            daemon,
            addr,
            seed: phone.to_seed().as_slice().try_into().unwrap(),
            ticket,
            noise_token: Token::new(encode_hex(&*NoiseKeypair::generate().private_bytes())),
        }
    }

    /// A `Push` as after a restart of the app: all it knows is in the store.
    fn push(&self, token: Arc<dyn PushToken>) -> Arc<Push> {
        let store = Arc::clone(&self.store) as Arc<dyn Credential>;
        Arc::new(Push::new(store, "c", token, || true))
    }

    fn transport(&self, account: &str, push: Arc<Push>) -> PushTransport {
        let route = RelayRoute {
            url: self.url.clone(),
            host: "relay.test".into(),
            addr: self.addr.0,
        };
        let relay = RelayTransport::new(
            route,
            self.daemon,
            Token::new(account),
            RelaySigningKey::from_seed(&self.seed),
            Arc::new(Mutex::new(self.ticket.clone())),
        )
        .with_push(Arc::clone(&push));
        PushTransport::new(Arc::new(relay), push)
    }

    /// A session on which two requests were answered, so the computer has read all before them.
    async fn session(&self, token: Arc<dyn PushToken>) -> Box<dyn Duplex> {
        self.session_of(self.push(token)).await
    }

    /// [`World::session`] with a `Push` of the test's own.
    async fn session_of(&self, push: Arc<Push>) -> Box<dyn Duplex> {
        let transport = self.transport(ACCOUNT, push);
        let mut link = transport.connect(&self.noise_token).await.unwrap();
        echo(&mut *link, "ping").await;
        echo(&mut *link, "pong").await;
        link
    }

    fn read(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }

    /// The `relay.push_handle` parameters the computer read.
    fn answers(&self) -> Vec<serde_json::Value> {
        self.read()
            .iter()
            .filter_map(|text| serde_json::from_str::<serde_json::Value>(text).ok())
            .filter(|value| value["method"] == "relay.push_handle")
            .map(|value| value["params"].clone())
            .collect()
    }

    fn record(&self) -> String {
        let stored = self.store.load("relay-push-c").unwrap();
        stored.map_or_else(String::new, |text| text.expose().to_string())
    }
}

/// The key notice must never come out of `recv`: the next frame is the echo.
async fn echo(link: &mut dyn Duplex, text: &str) {
    link.send(text.into()).await.unwrap();
    assert_eq!(link.recv().await.unwrap().unwrap(), text);
}

#[tokio::test]
async fn a_bound_session_registers_the_token_and_tells_the_computer_the_handle() {
    let world = World::new().await;
    let _link = world.session(Arc::new(Given(true))).await;
    let handles = world.relay.push_handles();
    assert_eq!(handles.len(), 1);
    assert_eq!(
        world.answers(),
        [serde_json::json!({ "handle": encode_hex(&handles[0]), "titles": true })]
    );
}

#[tokio::test]
async fn a_sealed_title_opens_once_also_after_a_restart() {
    let world = World::new().await;
    let _link = world.session(Arc::new(Given(true))).await;
    let handle = world.relay.push_handles()[0];
    let seal = |handle: &[u8; 16], counter| seal_push(&KEY, handle, counter, "Run it").unwrap();
    let push = || world.push(Arc::new(Given(true)));
    let first = seal(&handle, 7);
    assert_eq!(push().open_title(&first).unwrap().text(), "Run it");
    assert!(push().open_title(&first).is_none(), "the same blob");
    assert!(push().open_title(&seal(&handle, 6)).is_none(), "lower");
    let mut changed = seal(&handle, 8);
    *changed.last_mut().unwrap() ^= 1;
    assert!(push().open_title(&changed).is_none(), "changed");
    assert!(push().open_title(&seal(&[1; 16], 8)).is_none(), "handle");
    assert!(push().open_title(&seal(&handle, 8)).is_some());
    let kept = world.record();
    assert!(kept.contains(&encode_hex(&KEY)) && kept.contains(&encode_hex(&handle)));
    assert!(kept.contains("\"counter\":8"), "{kept}");
}

#[tokio::test]
async fn without_a_token_nothing_is_registered_and_nothing_is_sent() {
    let world = World::new().await;
    let _link = world.session(Arc::new(NoPushToken)).await;
    assert!(world.relay.push_handles().is_empty());
    assert_eq!(world.read(), ["ping", "pong"]);
    assert!(
        world.record().contains(&encode_hex(&KEY)),
        "the key is kept"
    );
}

#[tokio::test]
async fn titles_are_off_unless_asked_and_a_withdrawn_token_is_unregistered() {
    let world = World::new().await;
    drop(world.session(Arc::new(Given(false))).await);
    let answers = world.answers();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["titles"], false);
    assert_eq!(world.relay.push_handles().len(), 1);

    drop(world.session(Arc::new(NoPushToken)).await);
    assert!(world.relay.push_handles().is_empty(), "PushUnregister");
    assert_eq!(
        world.answers(),
        [serde_json::json!({ "handle": null, "titles": false })]
    );
    // Told once: a later session says nothing.
    drop(world.session(Arc::new(NoPushToken)).await);
    assert!(world.answers().is_empty());
}

#[tokio::test]
async fn a_handle_the_relay_was_not_asked_for_changes_nothing() {
    let world = World::new().await;
    let registered = |byte| Control::PushRegistered { handle: [byte; 16] }.encode();
    let inject = |byte| {
        let mut injected = world.injected.lock().unwrap();
        injected.push_back(registered(byte));
        injected.push_back(registered(byte));
    };

    // Nobody asked: there is no token.
    let mut link = world.session(Arc::new(NoPushToken)).await;
    inject(8);
    echo(&mut *link, "more").await;
    echo(&mut *link, "still").await;
    assert_eq!(world.read(), ["ping", "pong", "more", "still"]);
    assert!(!world.record().contains(&"08".repeat(16)));
    drop(link);

    // Asked and answered: what follows is repeated, in the middle of the session.
    let mut link = world.session(Arc::new(Given(true))).await;
    let handle = encode_hex(&world.relay.push_handles()[0]);
    assert_eq!(world.answers().len(), 1);
    inject(9);
    echo(&mut *link, "more").await;
    echo(&mut *link, "still").await;
    assert_eq!(world.read(), ["more", "still"]);
    assert!(world.record().contains(&handle));
    assert!(!world.record().contains(&"09".repeat(16)));
}

#[tokio::test]
async fn neither_token_key_nor_title_shows_in_debug_text_or_errors() {
    let world = World::new().await;
    let _link = world.session(Arc::new(Given(true))).await;
    let push = world.push(Arc::new(Given(true)));
    let handle = world.relay.push_handles()[0];
    let sealed = seal_push(&KEY, &handle, 1, "private title").unwrap();
    let title = push.open_title(&sealed).unwrap();
    let error = world
        .transport("no-such-account", Arc::clone(&push))
        .connect(&world.noise_token)
        .await
        .err()
        .unwrap();
    let text = format!("{push:?} {title:?} {error:?} {error}");
    for secret in [
        "private title",
        "platform-token-secret",
        &encode_hex(PUSH_TOKEN),
        &encode_hex(&KEY),
        "5, 5, 5",
    ] {
        assert!(!text.contains(secret), "{text}");
    }
}

#[tokio::test]
async fn a_link_that_outlives_a_sign_out_writes_no_push_record_and_tells_no_handle() {
    let kept = |world: &World, keep: &Arc<AtomicBool>| {
        let store = Arc::clone(&world.store) as Arc<dyn Credential>;
        let keep = Arc::clone(keep);
        Arc::new(Push::new(store, "c", Arc::new(Given(true)), move || {
            keep.load(Ordering::SeqCst)
        }))
    };
    let world = World::new().await;
    let keep = Arc::new(AtomicBool::new(true));
    let push = kept(&world, &keep);
    drop(world.session_of(Arc::clone(&push)).await);
    assert_eq!(world.answers().len(), 1);

    // Signed out, the record not yet removed: the handle is not told again.
    keep.store(false, Ordering::SeqCst);
    drop(world.session_of(Arc::clone(&push)).await);
    assert!(world.answers().is_empty());

    // Removed: the computer's key, which arrives again, does not bring it back.
    forget_push(&*world.store, "c").unwrap();
    drop(world.session_of(push).await);
    assert_eq!(world.record(), "");
    assert!(world.answers().is_empty());

    // Signed out before the link opened: nothing is registered at the relay.
    let world = World::new().await;
    let _link = world.session_of(kept(&world, &keep)).await;
    assert!(world.relay.push_handles().is_empty());
    assert_eq!(world.record(), "");
}

/// Counts the reads of the store below it.
struct Counting {
    inner: MemoryCredential,
    loads: AtomicUsize,
}

impl Credential for Counting {
    fn store(&self, computer: &str, token: Token) -> Result<(), CredentialError> {
        self.inner.store(computer, token)
    }

    fn load(&self, computer: &str) -> Result<Option<Token>, CredentialError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.inner.load(computer)
    }

    fn delete(&self, computer: &str) -> Result<(), CredentialError> {
        self.inner.delete(computer)
    }
}

#[tokio::test]
async fn frames_after_the_key_notice_read_the_store_no_more() {
    let world = World::new().await;
    let store = Arc::new(Counting {
        inner: MemoryCredential::new(),
        loads: AtomicUsize::new(0),
    });
    let shared = Arc::clone(&store) as Arc<dyn Credential>;
    let push = Arc::new(Push::new(shared, "c", Arc::new(NoPushToken), || true));
    let mut link = world.session_of(push).await;
    let loads = store.loads.load(Ordering::SeqCst);
    assert!(
        store.inner.load("relay-push-c").unwrap().is_some(),
        "the key notice was read"
    );
    for text in ["one", "two", "three"] {
        echo(&mut *link, text).await;
    }
    assert_eq!(store.loads.load(Ordering::SeqCst), loads);
}
