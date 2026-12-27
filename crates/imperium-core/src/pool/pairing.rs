//! Pairing two computers with a one-time code, on the local network only.
//!
//! The computer that will take work makes the code ([`begin`]) and listens until it is used or
//! [`CODE_LIFETIME`] is over. The code holds what the other one needs to reach and recognise it:
//! its Noise public key, the pin of its TLS key (the remote listener's own, `crate::remote_tls`),
//! its addresses, and a secret made for this code. The other computer ([`accept`]) connects to
//! the pinned key and the two run the pairing handshake of `imperium_remote_proto`
//! (`Noise_IKpsk1`), which fails unless both hold the secret and the key the code names. The
//! code is used up, once, by the first computer to prove that; only then is anything recorded.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use imperium_protocol::methods::{PoolPeer, PoolRight};
use imperium_remote_proto::keys::{
    Addr, KEY_LEN, NoiseKeypair, NoisePublicKey, PairingSecret, Psk,
};
use imperium_remote_proto::limits::MAX_NOISE_MESSAGE;
use imperium_remote_proto::noise::{Initiator, Mode, Responder};
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;
use tokio::time::timeout;

use super::audit::Event;
use super::channel::{Frames, Link, Message};
use super::client::{HANDSHAKE, PATH, connect};
use super::peers::Reach;
use super::{Pool, PoolError, about, bind_lan, is_lan, lock, plain};
use crate::DaemonState;
use crate::tls_listener::{self, TlsServer};

/// How long a code can be used.
pub const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// Connections that may be proving themselves at once.
const MAX_ATTEMPTS: usize = 8;
/// Refused connections written to the audit log for one code, so that a flood of them cannot
/// push out the older lines.
pub(super) const MAX_AUDITED_REFUSALS: u32 = 5;
/// Addresses a code may hold, and a paired computer's record.
pub(super) const MAX_ADDRESSES: usize = 8;

/// What a code starts with, its format's version included.
const PREFIX: &str = "imperium-pool-1:";
const PIN_PREFIX: &str = "sha256/";

/// A pairing code. Its text form is a secret until the code is used or expires; `Debug` leaves
/// the secret out.
#[derive(Debug)]
pub struct PairingCode {
    /// The Noise public key of the computer that made it.
    pub worker: NoisePublicKey,
    /// The SHA-256 of that computer's TLS public key.
    pub tls_key: [u8; KEY_LEN],
    pub secret: PairingSecret,
    pub addresses: Vec<SocketAddr>,
    /// How to reach that computer through the relay, when it pools through it.
    #[cfg(feature = "pool-relay")]
    pub(super) relay: Option<super::relay::RelayPart>,
}

impl PairingCode {
    fn tls_pin(&self) -> String {
        format!("{PIN_PREFIX}{}", STANDARD.encode(self.tls_key))
    }
}

impl fmt::Display for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut bytes = [self.worker.0, self.tls_key, *self.secret.to_bytes()].concat();
        for address in &self.addresses {
            match address.ip() {
                IpAddr::V4(ip) => {
                    bytes.push(4);
                    bytes.extend(ip.octets());
                }
                IpAddr::V6(ip) => {
                    bytes.push(6);
                    bytes.extend(ip.octets());
                }
            }
            bytes.extend(address.port().to_be_bytes());
        }
        // A zero family byte, which no address has, starts the relay part: the rest of the code.
        #[cfg(feature = "pool-relay")]
        if let Some(relay) = &self.relay {
            bytes.push(0);
            relay.encode(&mut bytes);
        }
        write!(f, "{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
    }
}

/// The address at the start of `bytes`, and what follows it.
fn read_address(bytes: &[u8]) -> Option<(SocketAddr, &[u8])> {
    let (family, rest) = bytes.split_first()?;
    let (ip, rest) = match family {
        4 => {
            let (ip, rest) = rest.split_first_chunk::<4>()?;
            (IpAddr::from(*ip), rest)
        }
        6 => {
            let (ip, rest) = rest.split_first_chunk::<16>()?;
            (IpAddr::from(*ip), rest)
        }
        _ => return None,
    };
    let (port, rest) = rest.split_first_chunk::<2>()?;
    Some((SocketAddr::new(ip, u16::from_be_bytes(*port)), rest))
}

fn read_code(text: &str) -> Option<PairingCode> {
    // A terminal may have broken the line it was copied from.
    let text: String = text.split_whitespace().collect();
    let bytes = URL_SAFE_NO_PAD.decode(text.strip_prefix(PREFIX)?).ok()?;
    let (worker, rest) = bytes.split_first_chunk::<KEY_LEN>()?;
    let (tls_key, rest) = rest.split_first_chunk::<KEY_LEN>()?;
    let (secret, mut rest) = rest.split_first_chunk::<KEY_LEN>()?;
    let mut addresses = Vec::new();
    #[cfg(feature = "pool-relay")]
    let mut relay = None;
    while !rest.is_empty() {
        #[cfg(feature = "pool-relay")]
        if let Some((0, part)) = rest.split_first() {
            relay = Some(super::relay::RelayPart::decode(part)?);
            break;
        }
        let (address, after) = read_address(rest)?;
        addresses.push(address);
        rest = after;
    }
    (1..=MAX_ADDRESSES)
        .contains(&addresses.len())
        .then(|| PairingCode {
            worker: NoisePublicKey(*worker),
            tls_key: *tls_key,
            secret: PairingSecret::from_bytes(secret),
            addresses,
            #[cfg(feature = "pool-relay")]
            relay,
        })
}

impl FromStr for PairingCode {
    type Err = PoolError;

    fn from_str(text: &str) -> Result<Self, PoolError> {
        read_code(text).ok_or(PoolError::NotACode)
    }
}

/// The code that waits to be used, as the pool keeps it.
pub(super) struct OpenOffer {
    number: u64,
    expires: Instant,
    listener: AbortHandle,
}

impl Drop for OpenOffer {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

/// The code that waits to be used, as its listener sees it.
struct Offer {
    pool: Arc<Pool>,
    number: u64,
    key: Arc<NoiseKeypair>,
    psk: Psk,
    attempts: Arc<Semaphore>,
    refused: AtomicU32,
}

impl Offer {
    fn refuse(&self, from: SocketAddr) {
        if self.refused.fetch_add(1, Ordering::Relaxed) < MAX_AUDITED_REFUSALS {
            let note = format!("from {}", from.ip().to_canonical());
            self.pool
                .audit
                .record(Event::PairingRefused, None, Some(&note));
        }
    }
}

impl Pool {
    /// Whether a code of this computer still waits to be used.
    pub fn pairing_open(&self) -> bool {
        lock(&self.offer)
            .as_ref()
            .is_some_and(|offer| Instant::now() < offer.expires)
    }

    /// Uses up the code `number`: `true` for one caller only, and only while it is the newest
    /// code and has not expired. Its listener stops with it.
    pub(super) fn claim(&self, number: u64) -> bool {
        lock(&self.offer)
            .take_if(|offer| offer.number == number)
            .is_some_and(|offer| Instant::now() < offer.expires)
    }

    /// This computer's key; the secret store may ask the system's, so not on this thread.
    pub(super) async fn own_key(
        self: &Arc<Self>,
        daemon: &DaemonState,
    ) -> Result<Arc<NoiseKeypair>, PoolError> {
        let (pool, secrets) = (Arc::clone(self), Arc::clone(daemon.secrets()));
        tokio::task::spawn_blocking(move || pool.key(secrets.as_ref()))
            .await
            .unwrap_or_else(|error| Err(PoolError::Key(error.to_string())))
    }
}

/// Makes a code for `lifetime` and listens for the computer that enters it, on `listen` or on
/// every network interface and a free port. It replaces a code made before.
pub async fn begin(
    daemon: &Arc<DaemonState>,
    listen: Option<SocketAddr>,
    lifetime: Duration,
) -> Result<PairingCode, PoolError> {
    let address = listen.unwrap_or(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
    let (listener, bound) = bind_lan(address).await?;
    let addresses = lan_addresses(bound);
    if addresses.is_empty() {
        return Err(PoolError::NoLanAddress);
    }
    let pool = super::of(daemon)?;
    let key = pool.own_key(daemon).await?;
    let tls = own_tls(daemon)?;
    let tls_key: [u8; KEY_LEN] = tls
        .spki_pin()
        .strip_prefix(PIN_PREFIX)
        .and_then(|pin| STANDARD.decode(pin).ok())
        .and_then(|pin| pin.try_into().ok())
        .ok_or_else(|| PoolError::Key("the TLS key has no usable pin".into()))?;

    let secret = PairingSecret::generate();
    let number = pool.next_number();
    let code = PairingCode {
        worker: key.public(),
        tls_key,
        #[cfg(feature = "pool-relay")]
        relay: super::relay::offer(daemon, &pool, number, &secret, lifetime),
        secret,
        addresses,
    };
    let app = Router::new()
        .route(PATH, get(upgrade))
        .with_state(Arc::new(Offer {
            pool: Arc::clone(&pool),
            number,
            key,
            psk: code.secret.derive_direct(),
            attempts: Arc::new(Semaphore::new(MAX_ATTEMPTS)),
            refused: AtomicU32::new(0),
        }));
    let serving = tokio::spawn(async move {
        let serving = tls_listener::serve(listener, Arc::new(tls), app);
        // Over at the latest when the code is; earlier once it is used or replaced.
        let _ = timeout(lifetime, serving).await;
    });
    *lock(&pool.offer) = Some(OpenOffer {
        number,
        expires: Instant::now() + lifetime,
        listener: serving.abort_handle(),
    });
    pool.audit.record(Event::CodeMade, None, None);
    Ok(code)
}

/// The remote listener's generated certificate and key under `<data>/tls/`, made when there are
/// none, so this computer has one TLS pin.
pub(super) fn own_tls(daemon: &DaemonState) -> Result<TlsServer, PoolError> {
    // The certificate names the remote listener's address, so that opening it here does not make
    // it again for other names.
    let settings = daemon.settings();
    let address = settings
        .remote
        .tls
        .listen
        .as_deref()
        .and_then(|listen| listen.trim().parse().ok())
        .unwrap_or(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
    Ok(crate::phone::open_tls(
        daemon.data_dir().join("tls"),
        address,
    )?)
}

/// Where another computer on the local network finds a listener on `bound`.
pub(super) fn lan_addresses(bound: SocketAddr) -> Vec<SocketAddr> {
    if !bound.ip().is_unspecified() {
        return vec![bound];
    }
    let Ok(networks) = sysinfo::Networks::new_with_refreshed_list() else {
        return Vec::new();
    };
    let mut ips: Vec<IpAddr> = networks
        .values()
        .flat_map(sysinfo::NetworkData::ip_networks)
        .map(|network| network.addr)
        .filter(|ip| {
            let reachable = match ip {
                IpAddr::V4(_) => bound.is_ipv4(),
                // A link-local address means nothing without this computer's interface number.
                IpAddr::V6(ip) => bound.is_ipv6() && !ip.is_unicast_link_local(),
            };
            reachable && is_lan(*ip) && !ip.is_loopback()
        })
        .collect();
    // Self-assigned addresses last: they rarely lead anywhere.
    ips.sort_by_key(|ip| (matches!(ip, IpAddr::V4(ip) if ip.is_link_local()), *ip));
    ips.dedup();
    ips.truncate(MAX_ADDRESSES);
    ips.into_iter()
        .map(|ip| SocketAddr::new(ip, bound.port()))
        .collect()
}

async fn upgrade(
    State(offer): State<Arc<Offer>>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    ws: WebSocketUpgrade,
) -> Response {
    if !is_lan(from.ip()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(attempt) = Arc::clone(&offer.attempts).try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.max_message_size(MAX_NOISE_MESSAGE)
        .max_frame_size(MAX_NOISE_MESSAGE)
        .on_upgrade(move |socket| async move {
            let proven = timeout(HANDSHAKE, prove(&offer, socket)).await;
            drop(attempt);
            match proven {
                Ok(Some((name, relay_key, link))) if offer.pool.claim(offer.number) => {
                    record(&offer.pool, &name, relay_key.as_deref(), link).await;
                }
                _ => offer.refuse(from),
            }
        })
}

/// The handshake on the side that made the code: the name the other computer gives and the
/// link to it, once it has proven that it holds the code. Nothing is said to one that has not.
async fn prove(offer: &Offer, mut socket: WebSocket) -> Option<Proven> {
    let first = socket.next_frame().await?;
    let (noise, reply) = Responder::read(Mode::Pairing(&offer.psk), &offer.key, None, &first)
        .ok()?
        .accept()
        .ok()?;
    if noise.remote_static() == offer.key.public() || !socket.send_frame(reply).await {
        return None;
    }
    let mut link = Link { socket, noise };
    // The first handshake message can be a replay; only a message under the session's own keys
    // shows that the other computer is there.
    match link.hear().await? {
        Message::Hello { name, relay_key } if link.noise.is_confirmed() => {
            Some((tidy(&name), relay_key, link))
        }
        _ => None,
    }
}

/// Records the computer that used the code as one that may send work here, and tells it so.
pub(super) async fn record<S: Frames>(
    pool: &Arc<Pool>,
    name: &str,
    relay_key: Option<&str>,
    mut link: Link<S>,
) {
    let right = PoolRight::Serves;
    let peer = match pool
        .peers
        .grant(&link.noise.remote_static(), name, right, None)
    {
        Ok(peer) => peer,
        Err(error) => {
            tracing::error!(%error, "a computer entered the pairing code but could not be recorded");
            return;
        }
    };
    pool.audit
        .record(Event::Paired, Some(about(&peer, right)), None);
    #[cfg(feature = "pool-relay")]
    let relay_ticket = super::relay::ticket_for(pool, relay_key);
    #[cfg(not(feature = "pool-relay"))]
    let relay_ticket = {
        let _ = relay_key;
        None
    };
    let paired = Message::Paired {
        name: own_name(),
        relay_ticket,
    };
    if link.say(&paired).await {
        pool.open_channel(peer, right, link, None);
        return;
    }
    // It never heard that it is paired, so it is not.
    let (_, saved) = pool.peers.clear(&peer.id, Some(right));
    if let Err(error) = saved {
        tracing::error!(%error, "a pairing that did not finish could not be taken back");
    }
    let note = Some("the other computer left before the pairing was finished");
    pool.audit
        .record(Event::Revoked, Some(about(&peer, right)), note);
}

/// Pairs this computer with the one that made `code`, as one this computer may send work to.
pub async fn accept(daemon: &Arc<DaemonState>, code: &str) -> Result<PoolPeer, PoolError> {
    let code: PairingCode = code.parse()?;
    if let Some(far) = code.addresses.iter().find(|address| !is_lan(address.ip())) {
        return Err(PoolError::NotLan(far.ip()));
    }
    let pool = super::of(daemon)?;
    let key = pool.own_key(daemon).await?;
    if key.public() == code.worker {
        return Err(PoolError::OwnCode);
    }
    let relay_key = None::<String>;
    #[cfg(feature = "pool-relay")]
    let relay_key = super::relay::own_relay_key(daemon, &pool).or(relay_key);
    let reached = connect(&code.tls_pin(), &code.addresses).await;
    match reached {
        Ok(socket) => {
            let psk = code.secret.derive_direct();
            let met = timeout(
                HANDSHAKE,
                introduce(&key, &code.worker, &psk, None, relay_key, socket),
            );
            let met = met.await.ok().flatten().ok_or(PoolError::Refused)?;
            finish(&pool, code, met).await
        }
        Err(why) => {
            #[cfg(feature = "pool-relay")]
            if let Some(part) = code.relay.clone() {
                let (socket, psk) =
                    super::relay::pairing_socket(daemon, &pool, &part, &code.secret).await?;
                let met = timeout(
                    HANDSHAKE,
                    introduce(
                        &key,
                        &code.worker,
                        &psk,
                        Some(&part.addr),
                        relay_key,
                        socket,
                    ),
                );
                let met = met.await.ok().flatten().ok_or(PoolError::Refused)?;
                return finish(&pool, code, met).await;
            }
            Err(PoolError::Unreachable(why))
        }
    }
}

/// Records the computer that answered the code as one this computer may send work to.
async fn finish<S: Frames>(
    pool: &Arc<Pool>,
    code: PairingCode,
    (name, relay_ticket, mut link): (String, Option<String>, Link<S>),
) -> Result<PoolPeer, PoolError> {
    let right = PoolRight::Uses;
    #[cfg(feature = "pool-relay")]
    let code_relay = code.relay.clone();
    let reach = Reach {
        tls_pin: code.tls_pin(),
        addresses: code.addresses,
    };
    let granted = pool.peers.grant(&code.worker, &name, right, Some(reach));
    let peer = match granted {
        Ok(peer) => peer,
        Err(error) => {
            // The other computer has recorded this one: let it drop that again.
            link.say(&Message::Revoked).await;
            return Err(error);
        }
    };
    pool.audit
        .record(Event::Paired, Some(about(&peer, right)), None);
    pool.forget_failures(&peer.id);
    #[cfg(feature = "pool-relay")]
    if let (Some(part), Some(ticket)) = (&code_relay, &relay_ticket) {
        super::relay::keep_ticket(pool, &peer.id, part.addr, ticket);
    }
    #[cfg(not(feature = "pool-relay"))]
    let _ = relay_ticket;
    pool.open_pairing_channel(peer.clone(), right, link);
    #[cfg(feature = "pool-relay")]
    if S::OVER_RELAY {
        super::relay::watch_for_lan(pool, peer.id.clone());
    }
    Ok(pool.describe(&peer))
}

/// What [`prove`] found: the name, the relay key and the link.
type Proven = (String, Option<String>, Link<WebSocket>);

/// The handshake on the side that entered the code: the name the other computer gives and the
/// link to it, once that one has recorded the pairing.
async fn introduce<S: Frames>(
    key: &NoiseKeypair,
    worker: &NoisePublicKey,
    psk: &Psk,
    addr: Option<&Addr>,
    relay_key: Option<String>,
    mut socket: S,
) -> Option<(String, Option<String>, Link<S>)> {
    let (handshake, first) = Initiator::start(Mode::Pairing(psk), key, worker, addr).ok()?;
    if !socket.send_frame(first).await {
        return None;
    }
    let reply = socket.next_frame().await?;
    let noise = handshake.finish(&reply).ok()?;
    let mut link = Link { socket, noise };
    let hello = Message::Hello {
        name: own_name(),
        relay_key,
    };
    if !link.say(&hello).await {
        return None;
    }
    match link.hear().await? {
        Message::Paired { name, relay_ticket } => Some((tidy(&name), relay_ticket, link)),
        _ => None,
    }
}

/// What this computer calls itself.
pub(super) fn own_name() -> String {
    tidy(&sysinfo::System::host_name().unwrap_or_default())
}

/// A computer's name as it is kept and shown: short, and without control characters, since it is
/// printed to a terminal and may come from the other side.
pub(super) fn tidy(name: &str) -> String {
    let name = plain(name, 64);
    if name.is_empty() {
        return "unnamed computer".to_string();
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(addresses: &[&str]) -> PairingCode {
        PairingCode {
            worker: NoisePublicKey([1; KEY_LEN]),
            tls_key: [2; KEY_LEN],
            secret: PairingSecret::from_bytes(&[3; KEY_LEN]),
            addresses: addresses.iter().map(|text| text.parse().unwrap()).collect(),
            #[cfg(feature = "pool-relay")]
            relay: None,
        }
    }

    #[test]
    fn a_code_reads_back_even_when_a_terminal_broke_its_line() {
        let made = code(&["192.168.1.20:7000", "[fd00::2]:7001"]);
        let text = made.to_string();
        let (start, end) = text.split_at(60);
        for text in [text.clone(), format!(" {start}\r\n  {end}\n")] {
            let read: PairingCode = text.parse().unwrap();
            assert_eq!(read.worker, made.worker);
            assert_eq!(read.tls_key, made.tls_key);
            assert_eq!(*read.secret.to_bytes(), *made.secret.to_bytes());
            assert_eq!(read.addresses, made.addresses);
        }
        assert!(!format!("{made:?}").contains("3, 3, 3"));
    }

    #[test]
    fn anything_else_is_not_a_code() {
        let text = code(&["192.168.1.20:7000"]).to_string();
        let nine: Vec<String> = (1..=9).map(|n| format!("10.0.0.{n}:1")).collect();
        let nine: Vec<&str> = nine.iter().map(String::as_str).collect();
        for bad in [
            String::new(),
            "12345678".into(),
            text[PREFIX.len()..].to_string(),
            text[..text.len() - 2].to_string(),
            text.replace("pool-1", "pool-2"),
            code(&[]).to_string(),
            code(&nine).to_string(),
        ] {
            assert!(
                matches!(bad.parse::<PairingCode>(), Err(PoolError::NotACode)),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_name_from_the_other_side_cannot_steer_a_terminal() {
        assert_eq!(tidy("desk\u{1b}[2J\n"), "desk[2J");
        assert_eq!(tidy(" \u{7} "), "unnamed computer");
        assert_eq!(tidy(&"x".repeat(200)).len(), 64);
    }
}
