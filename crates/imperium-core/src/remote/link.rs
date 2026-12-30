//! The daemon's end of the relay: one outbound WebSocket, registered with the relay key, and one
//! Noise session per phone the relay forwards. It runs only while remote access is on; turning
//! it off, or signing out of Imperium Cloud, closes it and every session on it. The relay is
//! not trusted: it sees only ciphertext, and a phone is admitted by its Noise key alone.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::extract::ws::Message as RpcMessage;
use futures_util::{SinkExt, StreamExt};
use imperium_api::encoding::hex;
use imperium_remote_proto::control::{Control, LinkMessage, Register, RelayHost};
use imperium_remote_proto::frame::{CREDIT_WINDOW, CloseReason, PeerKind, RelayMessage};
use imperium_remote_proto::keys::{Addr, PairingSecret, RelaySigningKey};
use imperium_remote_proto::limits::{IDLE_TIMEOUT_SECS, MAX_LINK_MESSAGE};
use imperium_remote_proto::ticket::Ticket;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::DaemonState;
use crate::phone::noise::{Frames, Relayed, serve_relayed};

const CONNECT: Duration = Duration::from_secs(15);
const BEAT: Duration = Duration::from_secs(30);
/// How often an idle link looks again whether it may connect.
const RECHECK: Duration = Duration::from_secs(60);
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(60);
/// Phones served at once; the relay's further ones are closed.
const MAX_PEERS: usize = 16;
/// Messages a session may have waiting before it is dropped.
const INBOUND: usize = 128;
const OUTBOUND: usize = 32;

pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type Socket = WebSocketStream<Box<dyn Io>>;

/// Starts the link's task. It holds the state weakly, so it ends with the daemon.
pub(crate) fn start(state: &Arc<DaemonState>) {
    tokio::spawn(run(Arc::downgrade(state)));
}

/// The key that signs tickets, only while remote access is on.
pub(crate) fn ticket_key(state: &DaemonState) -> Option<RelaySigningKey> {
    if !super::enabled(state) {
        return None;
    }
    super::relay_key(state.secrets().as_ref(), false)
        .ok()
        .flatten()
}

/// What a pairing link carries for the relay.
pub(crate) struct Offer {
    pub(crate) addr: String,
    pub(crate) host: String,
    pub(crate) ticket: String,
}

/// The relay part of a pairing link for the secret `secret_hex`; `None` while remote access is
/// off or no account is signed in, since nothing then answers at the relay.
pub(crate) fn pairing_offer(state: &DaemonState, secret_hex: &str) -> Option<Offer> {
    let key = ticket_key(state)?;
    crate::cloud::device_key(state)?;
    let secret = PairingSecret::from_bytes(&super::unhex32(secret_hex)?);
    let addr = Addr::of_daemon(&key.public());
    let (_, proof) = secret.derive(&addr);
    Some(Offer {
        addr: hex(&addr.0),
        host: state.remote().relay().0,
        ticket: hex(&Ticket::pairing(&key, &proof, super::now()).encode()),
    })
}

/// What one registration needs; `None` while the link may not exist.
struct Wanted {
    key: RelaySigningKey,
    host: String,
    url: String,
    bearer: String,
}

fn wanted(state: &DaemonState) -> Option<Wanted> {
    let key = ticket_key(state)?;
    let bearer = crate::cloud::device_key(state)?;
    let (host, url) = state.remote().relay();
    Some(Wanted {
        key,
        host,
        url,
        bearer,
    })
}

async fn run(state: Weak<DaemonState>) {
    let mut retry = FIRST_RETRY;
    loop {
        let Some(daemon) = state.upgrade() else {
            return;
        };
        // Registered before the look, so a change between the two is not missed.
        let changed = Arc::clone(&daemon.remote().changed).notified_owned();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let pause = match wanted(&daemon) {
            None => RECHECK,
            Some(wanted) => match connect(&wanted).await {
                Ok(socket) => {
                    retry = FIRST_RETRY;
                    serve(&daemon, &wanted, socket).await;
                    FIRST_RETRY
                }
                Err(why) => {
                    tracing::warn!(%why, "the relay could not be reached");
                    let pause = retry;
                    retry = (retry * 2).min(LAST_RETRY);
                    pause
                }
            },
        };
        // A waiting link does not keep the daemon's state alive.
        drop(daemon);
        let _ = timeout(pause, changed).await;
    }
}

/// Splits a relay URL into TLS or not, host and port. Plain `ws` is for loopback only.
fn target(url: &str) -> Option<(bool, String, u16)> {
    let (tls, rest) = match url.split_once("://")? {
        ("wss", rest) => (true, rest),
        ("ws", rest) => (false, rest),
        _ => return None,
    };
    let authority = rest.split('/').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port.parse().ok()?),
        _ => (authority, if tls { 443 } else { 80 }),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = host
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    (!host.is_empty() && (tls || loopback)).then(|| (tls, host.to_string(), port))
}

async fn transport(tls: bool, host: String, port: u16) -> Result<Box<dyn Io>, String> {
    let tcp = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|error| error.to_string())?;
    if !tls {
        return Ok(Box::new(tcp));
    }
    use rustls_platform_verifier::BuilderVerifierExt;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .and_then(BuilderVerifierExt::with_platform_verifier)
        .map_err(|error| error.to_string())?
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from(host).map_err(|error| error.to_string())?;
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|error| error.to_string())?;
    Ok(Box::new(stream))
}

async fn binary(socket: &mut Socket) -> Result<Vec<u8>, String> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Binary(bytes))) => return Ok(bytes.to_vec()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(_)) | None => return Err("the relay closed the link".to_string()),
            Some(Err(error)) => return Err(error.to_string()),
        }
    }
}

pub(crate) async fn control(socket: &mut Socket) -> Result<Control, String> {
    match LinkMessage::decode(&binary(socket).await?).map_err(|error| error.to_string())? {
        LinkMessage::Control(control) => Ok(*control),
        LinkMessage::Frame(_) => Err("the relay sent a frame before registration".to_string()),
    }
}

/// A WebSocket to the relay at `url`, whose signed name is `host`, with the device key in the
/// `Authorization` header only; it is in no error.
pub(crate) async fn open(
    url: &str,
    host: &str,
    bearer: &str,
) -> Result<(Socket, RelayHost), String> {
    let (tls, name, port) = target(url).ok_or("the relay's address is not usable")?;
    let mut request = url
        .into_client_request()
        .map_err(|error| error.to_string())?;
    let mut bearer = HeaderValue::from_str(&format!("Bearer {bearer}"))
        .map_err(|_| "the device key is not a header value")?;
    bearer.set_sensitive(true);
    request.headers_mut().insert(header::AUTHORIZATION, bearer);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_LINK_MESSAGE))
        .max_frame_size(Some(MAX_LINK_MESSAGE));
    let stream = transport(tls, name, port).await?;
    let (socket, _) = tokio_tungstenite::client_async_with_config(request, stream, Some(config))
        .await
        .map_err(|error| error.to_string())?;
    let host = RelayHost::new(host).map_err(|error| error.to_string())?;
    Ok((socket, host))
}

/// Connects and registers.
async fn connect(wanted: &Wanted) -> Result<Socket, String> {
    let registration = async {
        let (mut socket, relay) = open(&wanted.url, &wanted.host, &wanted.bearer).await?;
        let Control::Challenge(challenge) = control(&mut socket).await? else {
            return Err("the relay sent no challenge".to_string());
        };
        let register = Control::Register(Register::sign(&wanted.key, &challenge, &relay));
        socket
            .send(Message::Binary(register.encode().into()))
            .await
            .map_err(|error| error.to_string())?;
        match control(&mut socket).await? {
            Control::Accepted => Ok(socket),
            _ => Err("the relay refused the registration".to_string()),
        }
    };
    timeout(CONNECT, registration)
        .await
        .map_err(|_| "the relay did not answer in time".to_string())?
}

/// Sends every revocation the relay may still need.
async fn revoke(daemon: &DaemonState, key: &RelaySigningKey, socket: &mut Socket) -> bool {
    for revocation in super::revocations(daemon.data_dir(), key) {
        let message = Control::Revoke(revocation).encode();
        if socket.send(Message::Binary(message.into())).await.is_err() {
            return false;
        }
    }
    true
}

fn encoded(message: &RelayMessage) -> Option<Message> {
    message
        .encode()
        .ok()
        .map(|bytes| Message::Binary(bytes.into()))
}

/// Runs a registered link until it breaks or may no longer exist. Its sessions end with it.
async fn serve(daemon: &Arc<DaemonState>, wanted: &Wanted, mut socket: Socket) {
    let mut revocations = daemon.devices().watch_revocations();
    if !revoke(daemon, &wanted.key, &mut socket).await {
        return;
    }
    let addr = Addr::of_daemon(&wanted.key.public());
    let (outbound, mut queued) = mpsc::channel::<RelayMessage>(OUTBOUND);
    let mut peers: HashMap<u32, PeerLink> = HashMap::new();
    let mut sessions = JoinSet::new();
    let mut beat = tokio::time::interval(BEAT);
    let mut announced = daemon.announcements();
    let mut heard = Instant::now();
    loop {
        let changed = daemon.remote().changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let reply = tokio::select! {
            incoming = socket.next() => {
                let Some(Ok(message)) = incoming else { return };
                heard = Instant::now();
                match message {
                    Message::Binary(bytes) => match RelayMessage::decode(&bytes) {
                        Ok(message) => on_frame(
                            daemon, addr, message, &mut peers, &mut sessions, &outbound,
                        ),
                        Err(_) => return,
                    },
                    Message::Close(_) => return,
                    _ => None,
                }
            }
            Some(message) = queued.recv() => {
                if let RelayMessage::Close { peer_id, .. } = &message {
                    peers.remove(peer_id);
                }
                Some(message)
            }
            Some(_) = sessions.join_next() => None,
            // A lagged receiver only misses pushes; the phone still sees the approval.
            announcement = announced.recv() => {
                if let Ok(announcement) = announcement {
                    for request in super::push::requests(daemon, &wanted.key, &announcement) {
                        if let Some(message) = encoded(&RelayMessage::Push(request))
                            && socket.send(message).await.is_err()
                        {
                            return;
                        }
                    }
                }
                None
            }
            result = revocations.changed() => {
                if result.is_err() || !revoke(daemon, &wanted.key, &mut socket).await {
                    return;
                }
                None
            }
            () = &mut changed => {
                if !still_wanted(daemon, wanted) {
                    return;
                }
                None
            }
            _ = beat.tick() => {
                if heard.elapsed() > Duration::from_secs(IDLE_TIMEOUT_SECS)
                    || !still_wanted(daemon, wanted)
                    || socket.send(Message::Ping(Default::default())).await.is_err()
                {
                    return;
                }
                Some(RelayMessage::Ping { peer_id: 0 })
            }
        };
        if let Some(message) = reply.as_ref().and_then(encoded)
            && socket.send(message).await.is_err()
        {
            return;
        }
    }
}

fn still_wanted(daemon: &DaemonState, current: &Wanted) -> bool {
    wanted(daemon).is_some_and(|now| now.url == current.url && now.bearer == current.bearer)
}

/// Handles one frame from the relay, and returns what to send back at once.
fn on_frame(
    daemon: &Arc<DaemonState>,
    addr: Addr,
    message: RelayMessage,
    peers: &mut HashMap<u32, PeerLink>,
    sessions: &mut JoinSet<()>,
    outbound: &mpsc::Sender<RelayMessage>,
) -> Option<RelayMessage> {
    let close = |peer_id| {
        Some(RelayMessage::Close {
            peer_id,
            reason: CloseReason::Error,
        })
    };
    match message {
        RelayMessage::Open { peer_id, kind } => {
            // Another computer is never served as a phone: without the pool's relay it is closed.
            #[cfg(not(feature = "pool-relay"))]
            if kind == PeerKind::Computer {
                return close(peer_id);
            }
            if peers.len() >= MAX_PEERS || peers.contains_key(&peer_id) {
                return close(peer_id);
            }
            let Ok(unfinished) = daemon.devices().handshakes().try_acquire_owned() else {
                return close(peer_id);
            };
            let (inbound, frames) = mpsc::channel(INBOUND);
            let credit = Arc::new(Semaphore::new(0));
            peers.insert(
                peer_id,
                PeerLink {
                    inbound,
                    credit: Arc::clone(&credit),
                },
            );
            // Without this grant the other end may not send its first handshake message.
            let window = Some(RelayMessage::Credit {
                peer_id,
                bytes: CREDIT_WINDOW,
            });
            #[cfg(feature = "pool-relay")]
            if kind == PeerKind::Computer {
                let socket = crate::pool::relay::Relayed {
                    id: peer_id,
                    frames,
                    outbound: outbound.clone(),
                    credit,
                };
                let daemon = Arc::clone(daemon);
                sessions.spawn(async move {
                    let _unfinished = unfinished;
                    crate::pool::relay::accept(&daemon, addr, socket).await;
                });
                return window;
            }
            let session = Peer {
                id: peer_id,
                frames,
                outbound: outbound.clone(),
                credit,
            };
            let daemon = Arc::clone(daemon);
            let relayed = Relayed {
                addr,
                pairing: kind == PeerKind::Pairing,
            };
            sessions.spawn(async move {
                serve_relayed(session, daemon, unfinished, relayed).await;
            });
            window
        }
        RelayMessage::Data { peer_id, message } => {
            let bytes = u32::try_from(message.len()).ok()?;
            let peer = peers.get(&peer_id)?;
            if peer.inbound.try_send(message).is_err() {
                peers.remove(&peer_id);
                return close(peer_id);
            }
            Some(RelayMessage::Credit { peer_id, bytes })
        }
        RelayMessage::Close { peer_id, .. } => {
            // The session's queue ends, and with it the session.
            peers.remove(&peer_id);
            None
        }
        RelayMessage::Credit { peer_id, bytes } => {
            if let Some(peer) = peers.get(&peer_id) {
                let room = Semaphore::MAX_PERMITS - peer.credit.available_permits();
                peer.credit.add_permits((bytes as usize).min(room));
            }
            None
        }
        _ => None,
    }
}

/// What the link loop keeps of one peer.
struct PeerLink {
    inbound: mpsc::Sender<Vec<u8>>,
    /// The bytes the other end has granted. Each peer has its own, so one slow phone does not
    /// hold the shared outbound queue.
    credit: Arc<Semaphore>,
}

impl Drop for PeerLink {
    fn drop(&mut self) {
        // A sender that waits for a gone peer stops waiting.
        self.credit.close();
    }
}

/// Waits until `bytes` are granted and takes them; false when the peer is gone.
pub(crate) async fn spend(credit: &Semaphore, bytes: usize) -> bool {
    let Ok(bytes) = u32::try_from(bytes) else {
        return false;
    };
    match credit.acquire_many(bytes).await {
        Ok(permits) => {
            permits.forget();
            true
        }
        Err(_) => false,
    }
}

/// One phone's frames on the link. Dropping it closes the peer at the relay.
struct Peer {
    id: u32,
    frames: mpsc::Receiver<Vec<u8>>,
    outbound: mpsc::Sender<RelayMessage>,
    credit: Arc<Semaphore>,
}

impl Peer {
    async fn end(&mut self, reason: CloseReason) {
        let peer_id = self.id;
        let _ = self
            .outbound
            .send(RelayMessage::Close { peer_id, reason })
            .await;
    }
}

impl Frames for Peer {
    async fn frame(&mut self) -> Option<Vec<u8>> {
        self.frames.recv().await
    }

    async fn send(&mut self, frame: Vec<u8>) -> Option<()> {
        if !spend(&self.credit, frame.len()).await {
            return None;
        }
        let data = RelayMessage::Data {
            peer_id: self.id,
            message: frame,
        };
        self.outbound.send(data).await.ok()
    }

    async fn control(&mut self, _message: RpcMessage) -> bool {
        // The relay link has its own keepalive.
        true
    }

    async fn refuse(&mut self) {
        self.end(CloseReason::Revoked).await;
    }

    async fn close(&mut self) {
        self.end(CloseReason::Normal).await;
    }
}

#[cfg(all(test, feature = "test-hooks"))]
mod relay_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
    use imperium_relay_fake::{Endpoint, FakeRelay, Link, Server};
    use imperium_remote_proto::control::{Connect, Control, LinkMessage};
    use imperium_remote_proto::frame::RelayMessage;
    use imperium_remote_proto::keys::{Addr, NoiseKeypair, PairingSecret, RelaySigningKey};
    use imperium_remote_proto::noise::{Initiator, Mode};
    use imperium_remote_proto::ticket::Ticket;

    use crate::DaemonState;

    mod proof_tests;

    const DEVICE_KEY: &str = "test-device-key";

    async fn next(link: &Link) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(bytes) = link.recv() {
                    return bytes;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a message within 10 s")
    }

    async fn data(link: &Link) -> Vec<u8> {
        loop {
            if let Ok(RelayMessage::Data { message, .. }) = RelayMessage::decode(&next(link).await)
            {
                return message;
            }
        }
    }

    fn send(link: &Link, message: Vec<u8>) {
        let data = RelayMessage::Data {
            peer_id: 0,
            message,
        };
        link.send(&data.encode().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn a_phone_pairs_through_the_relay_and_gets_a_bound_ticket() {
        let relay = FakeRelay::new("relay.test");
        relay.add_account(DEVICE_KEY);
        relay.enforce_credit();
        relay.set_now(super::super::now());
        let server = Server::start(relay.clone()).await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::new());
        CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, DEVICE_KEY)
            .unwrap();
        let paths = Paths::under(home.path());
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::with_secrets(paths, settings, None, secrets);
        state
            .remote()
            .set_relay_for_tests("relay.test", &server.daemon_url());
        assert!(super::ticket_key(&state).is_none(), "off by default");
        let store = state.secrets().as_ref();
        let key = super::super::relay_key(store, true).unwrap().unwrap();
        super::super::write_state(state.data_dir(), store, true, "relay.test").unwrap();
        super::start(&state);

        state.devices().new_code();
        let secret_hex = state.devices().new_secret();
        let secret = PairingSecret::from_bytes(&super::super::unhex32(&secret_hex).unwrap());
        let addr = Addr::of_daemon(&key.public());
        let (psk, proof) = secret.derive(&addr);
        let ticket = Ticket::pairing(&key, &proof, super::super::now());

        // The daemon registers on its own; the phone tries until it has.
        let phone = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let link = relay.open(Endpoint::Phone, DEVICE_KEY).unwrap();
                next(&link).await;
                let connect = Connect::pairing(
                    addr,
                    ticket.clone(),
                    imperium_remote_proto::keys::PairingProof::from_bytes(&proof.to_bytes()),
                );
                link.send(&Control::Connect(connect).encode()).unwrap();
                let reply = next(&link).await;
                if matches!(
                    LinkMessage::decode(&reply),
                    Ok(LinkMessage::Control(control)) if *control == Control::Accepted
                ) {
                    return link;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the daemon registers");

        let noise = NoiseKeypair::generate();
        let daemon = state.devices().noise_key(state.secrets().as_ref()).unwrap();
        let (initiator, first) =
            Initiator::start(Mode::Pairing(&psk), &noise, &daemon.public(), Some(&addr)).unwrap();
        let window = RelayMessage::Credit {
            peer_id: 0,
            bytes: imperium_remote_proto::frame::CREDIT_WINDOW,
        };
        phone.send(&window.encode().unwrap()).unwrap();
        // The computer's own grant, without which the relay would close this peer.
        loop {
            if let Ok(RelayMessage::Credit { .. }) = RelayMessage::decode(&next(&phone).await) {
                break;
            }
        }
        send(&phone, first);
        let mut channel = initiator.finish(&data(&phone).await).unwrap();
        let relay_key: String = RelaySigningKey::generate()
            .public()
            .to_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let hello = serde_json::json!({ "name": "Phone", "relay_key": relay_key }).to_string();
        for part in channel.seal(hello.as_bytes()).unwrap() {
            send(&phone, part);
        }
        let answer = channel.open(&data(&phone).await).unwrap().unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        assert!(answer["ticket"].as_str().is_some(), "{answer}");
        let devices = state.devices().list();
        assert_eq!(devices.len(), 1);
        // Revoking it queues the revocation the relay is told.
        state.devices().revoke(&devices[0].id).unwrap();
        assert_eq!(
            super::super::revocations(state.data_dir(), &key).len(),
            1,
            "queued"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::target;

    #[test]
    fn plain_websocket_is_for_loopback_only() {
        assert_eq!(
            target("wss://relay.example/v1/daemon"),
            Some((true, "relay.example".to_string(), 443))
        );
        assert_eq!(
            target("ws://127.0.0.1:9/v1/daemon"),
            Some((false, "127.0.0.1".to_string(), 9))
        );
        assert_eq!(target("ws://[::1]:9"), Some((false, "::1".to_string(), 9)));
        assert_eq!(target("ws://relay.example/v1/daemon"), None);
        assert_eq!(target("https://relay.example"), None);
    }
}
