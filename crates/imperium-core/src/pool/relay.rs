//! The pool over the relay (cargo feature `pool-relay`, off by default): the channel between two
//! paired computers carried by the relay link when they are not on one network. The relay carries
//! Noise frames only; addresses travel inside them.
//!
//! Nothing here runs until the user turned it on with `pool.relay.set`, a call only the user's
//! own command or app may make. The switch is kept in the signed `remote/state.json`, so no
//! setting, environment variable or edited file turns it on. The side that takes work also needs
//! remote access on (`remote.enable`), whose link it shares; the side that sends it connects to
//! `/v1/computer` with its own Cloud device key.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use imperium_api::encoding::hex;
use imperium_config::PoolCountsAsLocal;
use imperium_protocol::jsonrpc::ErrorObject;
use imperium_protocol::methods::{PoolRelayState, PoolRight};
use imperium_remote_proto::control::{Connect, Control, LinkMessage};
use imperium_remote_proto::frame::{CREDIT_WINDOW, CloseReason, RelayMessage};
use imperium_remote_proto::keys::{
    ADDR_LEN, Addr, NoisePublicKey, PairingProof, PairingSecret, Psk, RelayPublicKey,
};
use imperium_remote_proto::noise::{Initiator, Mode, Responder};
use imperium_remote_proto::ticket::Ticket;
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as Ws;

use super::audit::Event;
use super::channel::{Frames, Link, Message};
use super::client::{self, HANDSHAKE};
use super::desk::Desk;
use super::peers::Peer;
use super::{Pool, PoolError, lock};
use crate::DaemonState;
use crate::remote::link;

/// How often a relayed channel looks for the other computer on the local network.
const UPGRADE: Duration = Duration::from_secs(30);
const COMPUTER_PATH: &str = "/v1/computer";

/// The relay part of a pairing code.
#[derive(Debug, Clone)]
pub(super) struct RelayPart {
    pub(super) addr: Addr,
    pub(super) ticket: Vec<u8>,
}

impl RelayPart {
    /// The bytes after the marker in a code.
    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.addr.0);
        out.extend_from_slice(&self.ticket);
    }

    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let (addr, ticket) = bytes.split_first_chunk::<ADDR_LEN>()?;
        Ticket::decode(ticket).ok()?;
        Some(RelayPart {
            addr: Addr(*addr),
            ticket: ticket.to_vec(),
        })
    }
}

/// What the computer that sends work keeps of a peer to reach it through the relay.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    addr: String,
    ticket: String,
}

/// The open code, as a relayed pairing sees it.
struct Offer {
    number: u64,
    psk: Psk,
    expires: Instant,
}

/// What the pool holds for the relay.
pub(super) struct State {
    on: AtomicBool,
    /// Whether the relay last said the month's pool bytes are used up.
    capped: AtomicBool,
    records: PathBuf,
    writing: Mutex<()>,
    offer: Mutex<Option<Offer>>,
    /// The channels that run over the relay, by their number.
    channels: Mutex<HashSet<u64>>,
}

impl State {
    pub(super) fn new(dir: &Path, on: bool) -> Self {
        State {
            on: AtomicBool::new(on),
            capped: AtomicBool::new(false),
            records: dir.join("relay.json"),
            writing: Mutex::new(()),
            offer: Mutex::new(None),
            channels: Mutex::new(HashSet::new()),
        }
    }

    fn read(&self) -> HashMap<String, Record> {
        std::fs::read(&self.records)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    fn keep(&self, peer: &str, record: Record) {
        let _writing = lock(&self.writing);
        let mut records = self.read();
        records.insert(peer.to_string(), record);
        let saved = serde_json::to_vec(&records)
            .map_err(std::io::Error::from)
            .and_then(|text| {
                if let Some(dir) = self.records.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&self.records, text)
            });
        if let Err(error) = saved {
            tracing::warn!(%error, "the way to a paired computer through the relay was not saved");
        }
    }
}

impl Pool {
    /// Turns the relay on or off in this process only; what a restart reads is written by
    /// [`switch`].
    pub fn set_relay(&self, on: bool) {
        let _ = self.turn_relay(on);
    }

    /// As [`Self::set_relay`]; the computers this one sends work to whose relayed channel it
    /// ended.
    fn turn_relay(&self, on: bool) -> Vec<String> {
        self.relay.on.store(on, Ordering::SeqCst);
        if on {
            return Vec::new();
        }
        // The list of channels is held first, as where a channel is opened, so none slips in.
        let mut channels = lock(&self.channels);
        let relayed = std::mem::take(&mut *lock(&self.relay.channels));
        let ended = channels
            .iter()
            .filter(|channel| channel.right == PoolRight::Uses)
            .filter(|channel| relayed.contains(&channel.number))
            .map(|channel| channel.peer.clone())
            .collect();
        // Dropping a channel's `close` ends it.
        channels.retain(|channel| !relayed.contains(&channel.number));
        ended
    }

    /// A relayed channel that was not listed because the relay is off. A computer this one sends
    /// work to is looked for on the local network, as the switch does for the channels it ends.
    pub(super) fn dropped_relayed(self: &Arc<Self>, peer: &str, right: PoolRight) {
        if right == PoolRight::Uses {
            client::keep(self, peer.to_string());
        }
    }

    pub fn relay_on(&self) -> bool {
        self.relay.on.load(Ordering::SeqCst)
    }

    /// Whether the relay refused the last pool connection because the month's bytes are used up.
    pub fn relay_capped(&self) -> bool {
        self.relay.capped.load(Ordering::SeqCst)
    }

    /// Whether the channel of `peer` for `right` runs over the relay now.
    pub fn over_relay(&self, peer: &str, right: PoolRight) -> bool {
        let number = lock(&self.channels)
            .iter()
            .find(|channel| channel.peer == peer && channel.right == right)
            .map(|channel| channel.number);
        number.is_some_and(|number| lock(&self.relay.channels).contains(&number))
    }

    /// Whether a conversation confined to local models may use the worker `peer`: never over the
    /// relay, whatever `pool.counts_as_local` says.
    pub fn counts_as_local(&self, peer: &str, setting: PoolCountsAsLocal) -> bool {
        setting == PoolCountsAsLocal::Lan && !self.over_relay(peer, PoolRight::Uses)
    }

    pub(super) fn is_relayed(&self, number: u64) -> bool {
        lock(&self.relay.channels).contains(&number)
    }

    /// Remembers that the channel `number` runs over the relay.
    pub(super) fn mark_relayed(&self, number: u64) {
        lock(&self.relay.channels).insert(number);
    }
}

/// What `pool.relay.status` answers.
pub(crate) fn state_of(daemon: &DaemonState, pool: &Pool) -> PoolRelayState {
    PoolRelayState {
        on: pool.relay_on(),
        remote_access: crate::remote::enabled(daemon),
        capped: pool.relay_capped(),
    }
}

/// `pool.relay.set`, whose caller the gate already admitted. Turning it off ends the relayed
/// channels at once; a computer it sends work to is then looked for on the local network.
pub(crate) fn switch(
    daemon: &DaemonState,
    pool: &Arc<Pool>,
    on: bool,
) -> Result<PoolRelayState, ErrorObject> {
    let ended = crate::remote::set_pool_relay(daemon, on, |on| pool.turn_relay(on))?;
    for id in ended {
        client::keep(pool, id);
    }
    Ok(state_of(daemon, pool))
}

/// The relay part of a code numbered `number`; `None` while the relay is off.
pub(super) fn offer(
    daemon: &DaemonState,
    pool: &Pool,
    number: u64,
    secret: &PairingSecret,
    lifetime: Duration,
) -> Option<RelayPart> {
    *lock(&pool.relay.offer) = None;
    if !pool.relay_on() {
        return None;
    }
    let key = crate::remote::link::ticket_key(daemon)?;
    let addr = Addr::of_daemon(&key.public());
    let (psk, proof) = secret.derive(&addr);
    let ticket = Ticket::pool_pairing(&key, &proof, crate::remote::now()).encode();
    *lock(&pool.relay.offer) = Some(Offer {
        number,
        psk,
        expires: Instant::now() + lifetime,
    });
    Some(RelayPart { addr, ticket })
}

/// This computer's relay key, to tell the computer that takes work; `None` while the relay is off.
pub(super) fn own_relay_key(daemon: &DaemonState, pool: &Pool) -> Option<String> {
    if !pool.relay_on() {
        return None;
    }
    let key = crate::remote::relay_key(daemon.secrets().as_ref(), true)
        .ok()
        .flatten()?;
    Some(hex(&key.public().to_bytes()))
}

/// A ticket for the computer whose relay key is `computer`, hex; `None` while the relay is off.
pub(super) fn ticket_for(pool: &Pool, computer: Option<&str>) -> Option<String> {
    let daemon = pool.owner.upgrade()?;
    if !pool.relay_on() {
        return None;
    }
    let computer = crate::remote::unhex32(computer?)?;
    let computer = RelayPublicKey::from_bytes(&computer).ok()?;
    let key = crate::remote::link::ticket_key(&daemon)?;
    Some(hex(
        &Ticket::pool(&key, computer, crate::remote::now()).encode()
    ))
}

/// Keeps the ticket the computer that takes work issued for this one.
pub(super) fn keep_ticket(pool: &Pool, peer: &str, addr: Addr, ticket: &str) {
    if unhex(ticket).is_some_and(|bytes| Ticket::decode(&bytes).is_ok()) {
        pool.relay.keep(
            peer,
            Record {
                addr: hex(&addr.0),
                ticket: ticket.to_string(),
            },
        );
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) || text.len() > 1024 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// The WebSocket of the side that sends work, with the pool's frames as relay data.
pub(super) struct Socket {
    socket: link::Socket,
    /// Messages read and not yet granted back and handed out.
    pending: VecDeque<Vec<u8>>,
    /// What the computer that takes work lets this side send before it grants more.
    credit: u64,
}

impl Socket {
    /// Reads until a message or a grant arrived; false when the link ended.
    async fn read_one(&mut self) -> bool {
        loop {
            match self.socket.next().await {
                Some(Ok(Ws::Binary(bytes))) => match RelayMessage::decode(&bytes) {
                    Ok(RelayMessage::Data { message, .. }) => {
                        self.pending.push_back(message);
                        return true;
                    }
                    Ok(RelayMessage::Credit { bytes, .. }) => {
                        self.credit += u64::from(bytes);
                        return true;
                    }
                    Ok(RelayMessage::Close { .. }) | Err(_) => return false,
                    Ok(_) => {}
                },
                Some(Ok(Ws::Ping(_) | Ws::Pong(_))) => {}
                _ => return false,
            }
        }
    }

    async fn grant(&mut self, bytes: u32) -> bool {
        match (RelayMessage::Credit { peer_id: 0, bytes }).encode() {
            Ok(credit) => self.socket.send(Ws::Binary(credit.into())).await.is_ok(),
            Err(_) => false,
        }
    }
}

impl Frames for Socket {
    const OVER_RELAY: bool = true;
    async fn send_frame(&mut self, frame: Vec<u8>) -> bool {
        while self.credit < frame.len() as u64 {
            if !self.read_one().await {
                return false;
            }
        }
        self.credit -= frame.len() as u64;
        let data = RelayMessage::Data {
            peer_id: 0,
            message: frame,
        };
        match data.encode() {
            Ok(bytes) => self.socket.send(Ws::Binary(bytes.into())).await.is_ok(),
            Err(_) => false,
        }
    }

    async fn next_frame(&mut self) -> Option<Vec<u8>> {
        // A frame is kept until its credit is sent, so a cancelled call loses nothing.
        while self.pending.is_empty() {
            if !self.read_one().await {
                return None;
            }
        }
        let bytes = u32::try_from(self.pending.front()?.len()).ok()?;
        if !self.grant(bytes).await {
            return None;
        }
        self.pending.pop_front()
    }
}

/// What proves this computer to the relay.
enum Proof<'a> {
    Pairing(PairingProof),
    Computer(&'a imperium_remote_proto::keys::RelaySigningKey),
}

/// Connects to the relay for the daemon at `addr`. The device key is in no error.
async fn connect(
    daemon: &DaemonState,
    pool: &Pool,
    addr: Addr,
    ticket: Ticket,
    proof: Proof<'_>,
) -> Result<Socket, String> {
    let bearer = crate::cloud::device_key(daemon).ok_or("this computer is not signed in")?;
    let (host, url) = daemon.remote().relay();
    let url = url
        .strip_suffix("/v1/daemon")
        .map(|base| format!("{base}{COMPUTER_PATH}"))
        .ok_or("the relay's address is not usable")?;
    let registration = async {
        let (mut socket, host) = link::open(&url, &host, &bearer).await?;
        let Control::Challenge(challenge) = link::control(&mut socket).await? else {
            return Err("the relay sent no challenge".to_string());
        };
        let connect = match proof {
            Proof::Pairing(proof) => Connect::pairing(addr, ticket, proof),
            Proof::Computer(key) => Connect::computer(key, addr, ticket, &challenge, &host),
        };
        socket
            .send(Ws::Binary(Control::Connect(connect).encode().into()))
            .await
            .map_err(|error| error.to_string())?;
        let reply = socket.next().await;
        let Some(Ok(Ws::Binary(reply))) = reply else {
            return Err("the relay closed the link".to_string());
        };
        match LinkMessage::decode(&reply) {
            Ok(LinkMessage::Control(control)) if *control == Control::Accepted => {
                pool.relay.capped.store(false, Ordering::SeqCst);
                let mut socket = Socket {
                    socket,
                    pending: VecDeque::new(),
                    credit: 0,
                };
                if !socket.grant(CREDIT_WINDOW).await {
                    return Err("the relay closed the link".to_string());
                }
                Ok(socket)
            }
            Ok(LinkMessage::Control(control)) if *control == Control::PoolCapped => {
                let note = "the relay's monthly pool limit is used up; \
                            the pool still works on the local network";
                if !pool.relay.capped.swap(true, Ordering::SeqCst) {
                    tracing::warn!("{note}");
                    pool.audit
                        .record(Event::ConnectionRefused, None, Some(note));
                }
                Err(note.to_string())
            }
            _ => Err("the relay refused the connection".to_string()),
        }
    };
    timeout(HANDSHAKE, registration)
        .await
        .map_err(|_| "the relay did not answer in time".to_string())?
}

/// The pairing handshake through the relay, after the local network did not reach the computer
/// that made the code.
pub(super) async fn pairing_socket(
    daemon: &DaemonState,
    pool: &Pool,
    part: &RelayPart,
    secret: &PairingSecret,
) -> Result<(Socket, Psk), PoolError> {
    let failed = |why: String| PoolError::Unreachable(why);
    if !pool.relay_on() {
        return Err(failed("pooling through the relay is off".into()));
    }
    let ticket = Ticket::decode(&part.ticket).map_err(|error| failed(error.to_string()))?;
    let (psk, proof) = secret.derive(&part.addr);
    let socket = connect(daemon, pool, part.addr, ticket, Proof::Pairing(proof))
        .await
        .map_err(failed)?;
    Ok((socket, psk))
}

/// A channel to `peer` through the relay.
pub(super) async fn reach(pool: &Arc<Pool>, peer: &Peer) -> Result<Link<Socket>, String> {
    if !pool.relay_on() {
        return Err("pooling through the relay is off".into());
    }
    let record = pool
        .relay
        .read()
        .remove(&peer.id)
        .ok_or("it was not paired for the relay")?;
    let daemon = pool.owner.upgrade().ok_or("this daemon is stopping")?;
    let key = pool
        .own_key(&daemon)
        .await
        .map_err(|error| error.to_string())?;
    let addr = Addr(
        unhex(&record.addr)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("its relay record is not usable")?,
    );
    let ticket = unhex(&record.ticket)
        .and_then(|bytes| Ticket::decode(&bytes).ok())
        .ok_or("its relay record is not usable")?;
    let relay_key = crate::remote::relay_key(daemon.secrets().as_ref(), false)?
        .ok_or("this computer has no relay key")?;
    let mut socket = connect(&daemon, pool, addr, ticket, Proof::Computer(&relay_key)).await?;
    let worker: NoisePublicKey = peer.noise_key().ok_or("its record has no key")?;
    let proven = async {
        let (handshake, first) = Initiator::start(Mode::Bound, &key, &worker, Some(&addr)).ok()?;
        if !socket.send_frame(first).await {
            return None;
        }
        let reply = socket.next_frame().await?;
        let noise = handshake.finish(&reply).ok()?;
        Some(Link { socket, noise })
    };
    timeout(HANDSHAKE, proven)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "it did not prove that it is the paired computer".to_string())
}

/// Opens the relayed channel to `peer` and looks for the direct way while it lasts.
pub(super) fn keep_relayed(pool: &Arc<Pool>, peer: Peer, link: Link<Socket>) {
    let id = peer.id.clone();
    pool.open_channel(peer, PoolRight::Uses, link, None);
    watch_for_lan(pool, id);
}

/// Looks for the direct way to `id` while its channel is relayed.
pub(super) fn watch_for_lan(pool: &Arc<Pool>, id: String) {
    tokio::spawn(upgrade(Arc::downgrade(pool), id));
}

/// Moves the channel to the local network once the two computers see each other there; the relayed
/// one is replaced and so closed.
async fn upgrade(pool: Weak<Pool>, id: String) {
    loop {
        tokio::time::sleep(UPGRADE).await;
        let Some(pool) = pool.upgrade() else {
            return;
        };
        if !pool.over_relay(&id, PoolRight::Uses) {
            return;
        }
        let Some(peer) = pool.peers.with(&id, PoolRight::Uses) else {
            return;
        };
        if let Ok(link) = client::reach(&pool, &peer).await {
            pool.open_channel(peer, PoolRight::Uses, link, None);
            return;
        }
    }
}

/// One computer's frames on the daemon's relay link. Dropping it closes the peer at the relay.
pub(crate) struct Relayed {
    pub(crate) id: u32,
    pub(crate) frames: mpsc::Receiver<Vec<u8>>,
    pub(crate) outbound: mpsc::Sender<RelayMessage>,
    pub(crate) credit: Arc<Semaphore>,
}

impl Frames for Relayed {
    const OVER_RELAY: bool = true;
    async fn send_frame(&mut self, frame: Vec<u8>) -> bool {
        if !crate::remote::link::spend(&self.credit, frame.len()).await {
            return false;
        }
        let data = RelayMessage::Data {
            peer_id: self.id,
            message: frame,
        };
        self.outbound.send(data).await.is_ok()
    }

    async fn next_frame(&mut self) -> Option<Vec<u8>> {
        self.frames.recv().await
    }
}

impl Drop for Relayed {
    fn drop(&mut self) {
        let _ = self.outbound.try_send(RelayMessage::Close {
            peer_id: self.id,
            reason: CloseReason::Normal,
        });
    }
}

/// Serves a computer that came through the relay link: a paired one, or one that entered the open
/// code. Anyone else is dropped without a word. While the relay is off this does nothing.
pub(crate) async fn accept(daemon: &Arc<DaemonState>, addr: Addr, mut socket: Relayed) {
    let Ok(pool) = super::of(daemon) else {
        return;
    };
    if !pool.relay_on() {
        return;
    }
    let Ok(key) = pool.own_key(daemon).await else {
        return;
    };
    let handshake =
        async {
            let first = socket.next_frame().await?;
            if let Ok(handshake) = Responder::read(Mode::Bound, &key, Some(&addr), &first)
                && let Some(peer) = pool.peers.serving(&handshake.remote_static())
            {
                let (noise, reply) = handshake.accept().ok()?;
                if !socket.send_frame(reply).await {
                    return None;
                }
                let mut link = Link { socket, noise };
                return match link.hear().await? {
                    Message::Beat { seq } if link.noise.is_confirmed() => link
                        .say(&Message::Ack { seq })
                        .await
                        .then(|| Arrived::Known(peer, link)),
                    _ => None,
                };
            }
            // Read under the lock, which is let go before anything is awaited.
            let (number, handshake) = {
                let offer = lock(&pool.relay.offer);
                let offer = offer
                    .as_ref()
                    .filter(|offer| Instant::now() < offer.expires)?;
                let mode = Mode::Pairing(&offer.psk);
                let read = Responder::read(mode, &key, Some(&addr), &first).ok()?;
                (offer.number, read)
            };
            let (noise, reply) = handshake.accept().ok()?;
            if noise.remote_static() == key.public() || !socket.send_frame(reply).await {
                return None;
            }
            let mut link = Link { socket, noise };
            match link.hear().await? {
                Message::Hello { name, relay_key } if link.noise.is_confirmed() => Some(
                    Arrived::New(number, super::pairing::tidy(&name), relay_key, link),
                ),
                _ => None,
            }
        };
    match timeout(HANDSHAKE, handshake).await.ok().flatten() {
        Some(Arrived::Known(peer, link)) => {
            let desk = Desk::new(
                Arc::downgrade(daemon),
                Arc::clone(&pool),
                None,
                peer.id.clone(),
            );
            pool.open_channel(peer, PoolRight::Serves, link, Some(desk));
        }
        // The code is used up here, once, whichever way the other computer came.
        Some(Arrived::New(number, name, relay_key, link)) if pool.claim(number) => {
            *lock(&pool.relay.offer) = None;
            super::pairing::record(&pool, &name, relay_key.as_deref(), link).await;
        }
        _ => {
            pool.audit
                .record(Event::ConnectionRefused, None, Some("through the relay"));
        }
    }
}

enum Arrived {
    Known(Peer, Link<Relayed>),
    New(u64, String, Option<String>, Link<Relayed>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_relay_is_off_until_turned_on() {
        let home = tempfile::tempdir().unwrap();
        let pool = Pool::load(home.path().to_path_buf(), Weak::new()).unwrap();
        assert!(!pool.relay_on());
        assert!(!pool.over_relay("x", PoolRight::Uses));
        assert!(pool.counts_as_local("x", PoolCountsAsLocal::Lan));
        assert!(!pool.counts_as_local("x", PoolCountsAsLocal::Never));
    }

    #[test]
    fn a_ticket_from_the_other_computer_is_read_strictly() {
        assert_eq!(unhex("00ff"), Some(vec![0, 255]));
        assert!(unhex("0").is_none());
        assert!(unhex("zz").is_none());
    }
}

#[cfg(all(test, feature = "test-hooks"))]
mod against_the_fake_relay {
    use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
    use imperium_relay_fake::{FakeRelay, Server};

    use super::*;

    const DEVICE_KEY: &str = "test-device-key";

    fn daemon(home: &Path, url: &str) -> Arc<DaemonState> {
        let secrets = Arc::new(MemorySecrets::new());
        CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, DEVICE_KEY)
            .unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::with_secrets(Paths::under(home), settings, None, secrets);
        state.remote().set_relay_for_tests("relay.test", url);
        state
    }

    /// The code of the computer that takes work, with a LAN address nothing answers at.
    async fn code_from(worker: &Arc<DaemonState>) -> String {
        let listen = Some(([127, 0, 0, 1], 0).into());
        let mut code = crate::pool::begin(worker, listen, Duration::from_secs(60))
            .await
            .unwrap();
        code.addresses = vec![([10, 255, 255, 1], 9).into()];
        code.to_string()
    }

    #[tokio::test]
    async fn two_computers_pair_and_work_through_the_relay() {
        let relay = FakeRelay::new("relay.test");
        relay.add_account(DEVICE_KEY);
        relay.enforce_credit();
        relay.set_now(crate::remote::now());
        let server = Server::start(relay.clone()).await.unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let worker = daemon(a.path(), &server.daemon_url());
        let sender = daemon(b.path(), &server.daemon_url());
        let store = worker.secrets().as_ref();
        crate::remote::relay_key(store, true).unwrap();
        crate::remote::write_state(worker.data_dir(), store, true, "relay.test").unwrap();
        crate::remote::link::start(&worker);
        let (worker_pool, sender_pool) = (
            crate::pool::of(&worker).unwrap(),
            crate::pool::of(&sender).unwrap(),
        );
        worker_pool.set_relay(true);

        // Off on the side that sends work: the relay is not asked.
        let code = code_from(&worker).await;
        assert!(crate::pool::accept(&sender, &code).await.is_err());
        sender_pool.set_relay(true);
        // The daemon registers on its own.
        tokio::time::sleep(Duration::from_millis(500)).await;

        relay.set_pool_capped(true);
        assert!(crate::pool::accept(&sender, &code).await.is_err());
        assert!(sender_pool.relay_capped());

        relay.set_pool_capped(false);
        let peer = crate::pool::accept(&sender, &code).await.unwrap();
        assert!(!sender_pool.relay_capped());
        assert!(sender_pool.over_relay(&peer.id, PoolRight::Uses));
        assert!(!sender_pool.counts_as_local(&peer.id, PoolCountsAsLocal::Lan));
        // A used code is refused.
        assert!(crate::pool::accept(&sender, &code).await.is_err());

        sender_pool.set_relay(false);
        assert!(!sender_pool.over_relay(&peer.id, PoolRight::Uses));
    }

    #[tokio::test]
    async fn a_relayed_channel_the_switch_drops_is_looked_for_on_the_local_network() {
        let relay = FakeRelay::new("relay.test");
        relay.add_account(DEVICE_KEY);
        relay.set_now(crate::remote::now());
        let server = Server::start(relay.clone()).await.unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let worker = daemon(a.path(), &server.daemon_url());
        let sender = daemon(b.path(), &server.daemon_url());
        let store = worker.secrets().as_ref();
        crate::remote::relay_key(store, true).unwrap();
        crate::remote::write_state(worker.data_dir(), store, true, "relay.test").unwrap();
        crate::remote::link::start(&worker);
        let (worker_pool, sender_pool) = (
            crate::pool::of(&worker).unwrap(),
            crate::pool::of(&sender).unwrap(),
        );
        worker_pool.set_relay(true);
        sender_pool.set_relay(true);
        let code = code_from(&worker).await;
        // The daemon registers on its own.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let id = crate::pool::accept(&sender, &code).await.unwrap().id;

        // Reached through the relay, and the switch goes off before the channel is kept.
        let peer = sender_pool.peers.with(&id, PoolRight::Uses).unwrap();
        let link = reach(&sender_pool, &peer).await.unwrap();
        sender_pool.set_relay(false);
        assert!(!lock(&sender_pool.reaching).contains(&id));
        keep_relayed(&sender_pool, peer, link);

        assert!(!sender_pool.over_relay(&id, PoolRight::Uses));
        assert!(lock(&sender_pool.reaching).contains(&id));
    }
}
