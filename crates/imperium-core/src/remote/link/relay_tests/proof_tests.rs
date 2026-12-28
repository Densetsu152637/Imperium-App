//! The daemon's own link, driven by phones through the fake relay: what a phone without the
//! pairing secret gets, what a replayed message gets, what the relay can read or change, and
//! when the daemon reaches the relay at all.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use imperium_api::encoding::hex;
use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
use imperium_relay_fake::{Direction, Endpoint, FakeRelay, Link, Server, Tamper};
use imperium_remote_proto::control::{Connect, Control, LinkMessage, NONCE_LEN};
use imperium_remote_proto::frame::{CREDIT_WINDOW, CloseReason, RelayMessage};
use imperium_remote_proto::keys::{
    Addr, NoiseKeypair, PairingProof, PairingSecret, RelaySigningKey,
};
use imperium_remote_proto::noise::{Channel, Initiator, Mode};
use imperium_remote_proto::ticket::Ticket;
use serde_json::{Value, json};

use super::{DEVICE_KEY, next, send};
use crate::DaemonState;

const HOST: &str = "relay.test";

/// A signed-in daemon beside a fake relay.
struct Computer {
    state: Arc<DaemonState>,
    _home: tempfile::TempDir,
}

fn computer(relay_url: &str) -> Computer {
    let home = tempfile::tempdir().unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
        .store(CloudSecret::Key, DEVICE_KEY)
        .unwrap();
    let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
        .settings()
        .unwrap();
    let state = DaemonState::with_secrets(Paths::under(home.path()), settings, None, secrets);
    state.remote().set_relay_for_tests(HOST, relay_url);
    Computer { state, _home: home }
}

fn fake_relay() -> FakeRelay {
    let relay = FakeRelay::new(HOST);
    relay.add_account(DEVICE_KEY);
    relay.enforce_credit();
    relay.set_now(crate::remote::now());
    relay
}

/// Waits until the relay has accepted the daemon's registration.
async fn registered(relay: &FakeRelay) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let accepted = relay.recorded().iter().any(|bytes| {
                matches!(
                    LinkMessage::decode(bytes),
                    Ok(LinkMessage::Control(control)) if *control == Control::Accepted
                )
            });
            if accepted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the daemon registers");
}

/// A daemon with remote access on and registered.
struct Rig {
    relay: FakeRelay,
    computer: Computer,
    key: RelaySigningKey,
    addr: Addr,
    _server: Server,
}

async fn rig() -> Rig {
    let relay = fake_relay();
    let server = Server::start(relay.clone()).await.unwrap();
    let computer = computer(&server.daemon_url());
    let state = &computer.state;
    let store = state.secrets().as_ref();
    let key = crate::remote::relay_key(store, true).unwrap().unwrap();
    crate::remote::write_state(state.data_dir(), store, true, HOST).unwrap();
    crate::remote::link::start(state);
    registered(&relay).await;
    let addr = Addr::of_daemon(&key.public());
    Rig {
        relay,
        computer,
        key,
        addr,
        _server: server,
    }
}

struct PhoneKeys {
    noise: NoiseKeypair,
    relay: RelaySigningKey,
}

fn phone_keys() -> PhoneKeys {
    PhoneKeys {
        noise: NoiseKeypair::generate(),
        relay: RelaySigningKey::generate(),
    }
}

/// The next message of the session, or why the relay closed it.
async fn data_or_close(link: &Link) -> Result<Vec<u8>, CloseReason> {
    loop {
        match RelayMessage::decode(&next(link).await) {
            Ok(RelayMessage::Data { message, .. }) => return Ok(message),
            Ok(RelayMessage::Close { reason, .. }) => return Err(reason),
            _ => {}
        }
    }
}

/// Grants the computer its window and waits for the computer's own.
async fn open_window(link: &Link) {
    let window = RelayMessage::Credit {
        peer_id: 0,
        bytes: CREDIT_WINDOW,
    };
    link.send(&window.encode().unwrap()).unwrap();
    while !matches!(
        RelayMessage::decode(&next(link).await),
        Ok(RelayMessage::Credit { .. })
    ) {}
}

/// A paired phone's session.
struct Session {
    link: Link,
    channel: Channel,
}

impl Session {
    fn request(&mut self, id: &str, method: &str, params: &Value) -> Vec<Vec<u8>> {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let parts = self.channel.seal(request.to_string().as_bytes()).unwrap();
        for part in &parts {
            send(&self.link, part.clone());
        }
        parts
    }

    /// The reply to `id`, past the computer's notices.
    async fn reply(&mut self, id: &str) -> Value {
        loop {
            let part = data_or_close(&self.link)
                .await
                .expect("the session is open");
            let Some(message) = self.channel.open(&part).unwrap() else {
                continue;
            };
            let message: Value = serde_json::from_slice(&message).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    }
}

fn hello(name: &str) -> Value {
    json!({
        "client": {"name": name, "version": "0"},
        "protocol": imperium_protocol::PROTOCOL_VERSION,
    })
}

impl Rig {
    /// A link the relay admitted with `connect`, made from the relay's challenge; `None` when
    /// the relay refused it.
    async fn dial(&self, connect: impl FnOnce([u8; NONCE_LEN]) -> Connect) -> Option<Link> {
        let link = self.relay.open(Endpoint::Phone, DEVICE_KEY).unwrap();
        let challenge = match LinkMessage::decode(&next(&link).await) {
            Ok(LinkMessage::Control(control)) => match *control {
                Control::Challenge(challenge) => challenge,
                other => panic!("no challenge: {other:?}"),
            },
            other => panic!("no challenge: {other:?}"),
        };
        link.send(&Control::Connect(connect(challenge)).encode())
            .unwrap();
        let reply = next(&link).await;
        match LinkMessage::decode(&reply) {
            Ok(LinkMessage::Control(control)) if *control == Control::Accepted => Some(link),
            _ => None,
        }
    }

    /// A pairing ticket for `secret` and the proof that goes with it: what a QR link carries.
    fn pairing_ticket(&self, secret: &PairingSecret) -> (Ticket, [u8; 32]) {
        let (_, proof) = secret.derive(&self.addr);
        let ticket = Ticket::pairing(&self.key, &proof, crate::remote::now());
        (ticket, *proof.to_bytes())
    }

    async fn dial_pairing(&self, ticket: &Ticket, proof: [u8; 32]) -> Option<Link> {
        let connect = Connect::pairing(self.addr, ticket.clone(), PairingProof::from_bytes(&proof));
        self.dial(|_| connect).await
    }

    /// The pairing handshake on an admitted link, with the secret the phone believes in. The
    /// computer's answer, or why it closed.
    async fn pair_on(
        &self,
        link: &Link,
        keys: &PhoneKeys,
        believed: &PairingSecret,
    ) -> Result<Value, CloseReason> {
        let state = &self.computer.state;
        let daemon = state.devices().noise_key(state.secrets().as_ref()).unwrap();
        let (psk, _) = believed.derive(&self.addr);
        let (initiator, first) = Initiator::start(
            Mode::Pairing(&psk),
            &keys.noise,
            &daemon.public(),
            Some(&self.addr),
        )
        .unwrap();
        open_window(link).await;
        send(link, first);
        let mut channel = initiator.finish(&data_or_close(link).await?).unwrap();
        let hello = json!({"name": "Phone", "relay_key": hex(&keys.relay.public().to_bytes())});
        for part in channel.seal(hello.to_string().as_bytes()).unwrap() {
            send(link, part);
        }
        let answer = channel.open(&data_or_close(link).await?).unwrap().unwrap();
        Ok(serde_json::from_slice(&answer).unwrap())
    }

    /// A phone that holds the QR link of `shown` and believes its secret is `believed`.
    async fn pair(
        &self,
        keys: &PhoneKeys,
        shown: &PairingSecret,
        believed: &PairingSecret,
    ) -> Result<Value, CloseReason> {
        let (ticket, proof) = self.pairing_ticket(shown);
        let link = self
            .dial_pairing(&ticket, proof)
            .await
            .expect("the relay admits a fresh pairing ticket");
        self.pair_on(&link, keys, believed).await
    }

    /// A new QR link on the computer.
    fn show_qr(&self) -> PairingSecret {
        let devices = self.computer.state.devices();
        devices.new_code();
        let secret = devices.new_secret();
        PairingSecret::from_bytes(&crate::remote::unhex32(&secret).unwrap())
    }

    /// Pairs a phone by a fresh QR link; its bound ticket from the computer.
    async fn paired(&self, keys: &PhoneKeys) -> Ticket {
        let secret = self.show_qr();
        let answer = self.pair(keys, &secret, &secret).await.expect("paired");
        let text = answer["ticket"].as_str().expect("a bound ticket");
        let bytes: Vec<u8> = (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect();
        Ticket::decode(&bytes).unwrap()
    }

    /// A link admitted with a bound ticket, its window open, and the handshake's first message.
    async fn bound(&self, keys: &PhoneKeys, ticket: &Ticket) -> (Link, Initiator, Vec<u8>) {
        let link = self
            .dial(|challenge| {
                Connect::bound(
                    &keys.relay,
                    self.addr,
                    ticket.clone(),
                    &challenge,
                    &self.relay.host(),
                )
            })
            .await
            .expect("the relay admits the bound ticket");
        let state = &self.computer.state;
        let daemon = state.devices().noise_key(state.secrets().as_ref()).unwrap();
        let (initiator, first) =
            Initiator::start(Mode::Bound, &keys.noise, &daemon.public(), Some(&self.addr)).unwrap();
        open_window(&link).await;
        (link, initiator, first)
    }

    /// A paired phone's session after its first served request.
    async fn session(&self, keys: &PhoneKeys, ticket: &Ticket, name: &str) -> Session {
        let (link, initiator, first) = self.bound(keys, ticket).await;
        send(&link, first);
        let channel = initiator
            .finish(&data_or_close(&link).await.expect("admitted"))
            .unwrap();
        let mut session = Session { link, channel };
        session.request("hello", "system.handshake", &hello(name));
        let reply = session.reply("hello").await;
        assert!(reply["result"].is_object(), "{reply}");
        session
    }

    fn devices_file(&self) -> Vec<u8> {
        std::fs::read(self.computer.state.data_dir().join("devices.json")).unwrap()
    }

    fn device_count(&self) -> usize {
        self.computer.state.devices().list().len()
    }
}

/// T2: the right computer key with a wrong pairing secret.
#[tokio::test]
async fn a_wrong_secret_changes_nothing_and_leaves_the_key_unpaired() {
    let rig = rig().await;
    let first = phone_keys();
    let first_ticket = rig.paired(&first).await;
    let secret = rig.show_qr();
    let before = rig.devices_file();

    let stranger = phone_keys();
    let refused = rig
        .pair(&stranger, &secret, &PairingSecret::generate())
        .await
        .expect_err("a wrong secret pairs nothing");
    assert_eq!(refused, CloseReason::Revoked);
    assert_eq!(rig.devices_file(), before);

    // Its key is no paired phone's: a bound connect with it is refused, where the paired
    // phone's is served.
    let ticket = Ticket::bound(
        &rig.key,
        stranger.relay.public(),
        crate::remote::now() + 3600,
    );
    let (link, _, message) = rig.bound(&stranger, &ticket).await;
    send(&link, message);
    assert_eq!(data_or_close(&link).await, Err(CloseReason::Revoked));
    rig.session(&first, &first_ticket, "paired").await;
    assert_eq!(rig.devices_file(), before);

    // The pairing is still open.
    rig.pair(&phone_keys(), &secret, &secret)
        .await
        .expect("the right secret still pairs");
    assert_eq!(rig.device_count(), 2);
}

/// Five wrong secrets void the QR link, and a QR link pairs once.
#[tokio::test]
async fn five_failed_pairings_void_the_qr_and_a_used_qr_is_refused() {
    let rig = rig().await;
    let secret = rig.show_qr();
    for _ in 0..crate::phone::MAX_PAIR_FAILURES {
        let refused = rig
            .pair(&phone_keys(), &secret, &PairingSecret::generate())
            .await;
        assert_eq!(refused.unwrap_err(), CloseReason::Revoked);
    }
    let refused = rig.pair(&phone_keys(), &secret, &secret).await;
    assert_eq!(refused.unwrap_err(), CloseReason::Revoked, "voided");
    assert_eq!(rig.device_count(), 0);

    let secret = rig.show_qr();
    rig.pair(&phone_keys(), &secret, &secret)
        .await
        .expect("a fresh QR pairs");
    let refused = rig.pair(&phone_keys(), &secret, &secret).await;
    assert_eq!(refused.unwrap_err(), CloseReason::Revoked, "used");
    assert_eq!(rig.device_count(), 1);
}

/// T13: the ticket and the proof without the secret, and a pairing ticket a second time.
#[tokio::test]
async fn a_pairing_ticket_without_the_secret_pairs_nobody_and_is_spent_once() {
    let rig = rig().await;
    let secret = rig.show_qr();
    let (ticket, proof) = rig.pairing_ticket(&secret);

    // It holds what the relay sees, and guesses the secret.
    let thief = rig
        .dial_pairing(&ticket, proof)
        .await
        .expect("the relay admits the ticket and proof");
    let guess = PairingSecret::from_bytes(&proof);
    let refused = rig.pair_on(&thief, &phone_keys(), &guess).await;
    assert_eq!(refused.unwrap_err(), CloseReason::Revoked);
    assert_eq!(rig.device_count(), 0);
    drop(thief);
    // The relay has spent the ticket.
    assert!(rig.dial_pairing(&ticket, proof).await.is_none());

    rig.pair(&phone_keys(), &secret, &secret)
        .await
        .expect("the secret's holder pairs");
    // A relay that lets a spent ticket's proof through again still gets nothing: the computer's
    // secret is used up.
    let refused = rig.pair(&phone_keys(), &secret, &secret).await;
    assert_eq!(refused.unwrap_err(), CloseReason::Revoked);
    assert_eq!(rig.device_count(), 1);
}

/// T3: a recorded first message, and a recorded request, sent again.
#[tokio::test]
async fn a_replayed_first_message_gets_no_request_served() {
    let rig = rig().await;
    let keys = phone_keys();
    let ticket = rig.paired(&keys).await;

    let (link, initiator, first) = rig.bound(&keys, &ticket).await;
    send(&link, first.clone());
    let channel = initiator
        .finish(&data_or_close(&link).await.expect("admitted"))
        .unwrap();
    let mut session = Session { link, channel };
    let recorded = session.request("hello", "system.handshake", &hello("phone"));
    assert!(session.reply("hello").await["result"].is_object());
    drop(session);

    let (link, _, _) = rig.bound(&keys, &ticket).await;
    send(&link, first);
    // The computer answers the handshake, as it cannot tell yet.
    data_or_close(&link).await.expect("a handshake reply");
    for part in recorded {
        send(&link, part);
    }
    // Nothing but the close follows: no notice and no reply.
    assert!(data_or_close(&link).await.is_err());
}

/// G1: the relay reads no content, and a frame it changes ends the session.
#[tokio::test]
async fn the_relay_reads_nothing_and_a_tampered_frame_ends_the_session() {
    const UP: &str = "canary-up-7f3a9c51d2";
    const DOWN: &str = "canary-down-4e8b1a06c9";
    let rig = rig().await;
    let keys = phone_keys();
    let ticket = rig.paired(&keys).await;
    let state = &rig.computer.state;
    let _waiting = state.approvals().request(state, "test", DOWN.to_string());

    let mut session = rig.session(&keys, &ticket, UP).await;
    session.request("list", "approvals.list", &json!({}));
    let list = session.reply("list").await;
    assert!(list.to_string().contains(DOWN), "{list}");
    drop(session);
    let recorded = rig.relay.recorded();
    assert!(!recorded.is_empty());
    for canary in [UP, DOWN] {
        assert!(
            !recorded.iter().any(|bytes| bytes
                .windows(canary.len())
                .any(|window| window == canary.as_bytes())),
            "the relay saw {canary}"
        );
    }

    for direction in [Direction::PhoneToDaemon, Direction::DaemonToPhone] {
        for tamper in [
            Tamper::Flip(direction, 0),
            Tamper::Drop(direction, 0),
            Tamper::Swap(direction, 0),
            Tamper::Replay(direction, 0),
        ] {
            let mut session = rig.session(&keys, &ticket, "phone").await;
            rig.relay.set_tamper(tamper);
            session.request("a", "approvals.list", &json!({}));
            session.request("b", "approvals.list", &json!({}));
            // Until the computer closes, or the phone cannot open what came.
            let mut answered = Vec::new();
            loop {
                let Ok(part) = data_or_close(&session.link).await else {
                    break;
                };
                match session.channel.open(&part) {
                    Ok(Some(message)) => {
                        let message: Value = serde_json::from_slice(&message).unwrap();
                        if let Some(id) = message["id"].as_str() {
                            answered.push(id.to_string());
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        assert_eq!(direction, Direction::DaemonToPhone, "{tamper:?}");
                        break;
                    }
                }
                assert!(!answered.iter().any(|id| id == "b"), "{tamper:?}");
            }
            // Only a replayed frame's first copy is genuine.
            if matches!(tamper, Tamper::Replay(..)) {
                assert!(answered.len() <= 1, "{tamper:?}: {answered:?}");
            } else {
                assert!(answered.is_empty(), "{tamper:?}: {answered:?}");
            }
            rig.relay.set_tamper(Tamper::None);
        }
    }
}

/// A listening address in front of the fake relay that counts the connections to it.
#[derive(Default)]
struct Counted {
    opened: AtomicUsize,
    open: AtomicUsize,
}

async fn counted(relay: &Server) -> (String, Arc<Counted>, tokio::task::JoinHandle<()>) {
    let behind = relay
        .daemon_url()
        .trim_start_matches("ws://")
        .trim_end_matches("/v1/daemon")
        .to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/daemon", listener.local_addr().unwrap());
    let count = Arc::new(Counted::default());
    let counting = Arc::clone(&count);
    let task = tokio::spawn(async move {
        while let Ok((near, _)) = listener.accept().await {
            counting.opened.fetch_add(1, Ordering::SeqCst);
            counting.open.fetch_add(1, Ordering::SeqCst);
            let count = Arc::clone(&counting);
            let behind = behind.clone();
            tokio::spawn(async move {
                let far = tokio::net::TcpStream::connect(behind).await.unwrap();
                let (mut near_in, mut near_out) = near.into_split();
                let (mut far_in, mut far_out) = far.into_split();
                // Either end closing ends the connection.
                tokio::select! {
                    _ = tokio::io::copy(&mut near_in, &mut far_out) => {}
                    _ = tokio::io::copy(&mut far_in, &mut near_out) => {}
                }
                count.open.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    (url, count, task)
}

/// A phone pairs over the local network, by the QR link's secret, and gets its device id.
async fn pair_on_the_local_network(state: &Arc<DaemonState>) -> String {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let listening = crate::phone::start(state, "127.0.0.1:0".parse().unwrap(), None)
        .await
        .unwrap();
    state.devices().new_code();
    let secret = state.devices().new_secret();
    let secret = PairingSecret::from_bytes(&crate::remote::unhex32(&secret).unwrap());
    let daemon = state.devices().noise_key(state.secrets().as_ref()).unwrap();
    let psk = secret.derive_direct();
    let keys = phone_keys();
    let (initiator, first) =
        Initiator::start(Mode::Pairing(&psk), &keys.noise, &daemon.public(), None).unwrap();
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{listening}/noise"))
        .await
        .unwrap();
    socket.send(Message::Binary(first.into())).await.unwrap();
    let reply = socket.next().await.unwrap().unwrap().into_data();
    let mut channel = initiator.finish(&reply).unwrap();
    let hello = json!({"name": "Phone", "relay_key": hex(&keys.relay.public().to_bytes())});
    for part in channel.seal(hello.to_string().as_bytes()).unwrap() {
        socket.send(Message::Binary(part.into())).await.unwrap();
    }
    let answer = socket.next().await.unwrap().unwrap().into_data();
    let answer = channel.open(&answer).unwrap().unwrap();
    let answer: Value = serde_json::from_slice(&answer).unwrap();
    assert!(answer["ticket"].is_null(), "no relay ticket while off");
    answer["device_id"].as_str().unwrap().to_string()
}

/// G2: with the account signed in and remote access off, nothing connects to the relay.
#[tokio::test]
async fn nothing_reaches_the_relay_while_remote_access_is_off() {
    let relay = fake_relay();
    let server = Server::start(relay.clone()).await.unwrap();
    let (url, count, proxy) = counted(&server).await;
    let computer = computer(&url);
    let state = &computer.state;
    // Off, with the relay key that an earlier use left behind.
    let store = state.secrets().as_ref();
    crate::remote::relay_key(store, true).unwrap().unwrap();
    crate::remote::write_state(state.data_dir(), store, false, HOST).unwrap();
    crate::remote::link::start(state);

    let device = pair_on_the_local_network(state).await;
    assert!(state.devices().revoke(&device).unwrap());
    let _waiting = state
        .approvals()
        .request(state, "test", "Run it?".to_string());
    assert_eq!(state.approvals().list().len(), 1);
    // Time for a link that wrongly started to connect; the enabled case below shows that one
    // does so well within it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count.opened.load(Ordering::SeqCst), 0);

    crate::remote::enable(state).unwrap();
    registered(&relay).await;
    assert_eq!(count.opened.load(Ordering::SeqCst), 1);
    assert_eq!(count.open.load(Ordering::SeqCst), 1);

    crate::remote::disable(state).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while count.open.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("disabling ends the connection");
    // Longer than the link's first retry.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(count.opened.load(Ordering::SeqCst), 1);
    proxy.abort();
}
