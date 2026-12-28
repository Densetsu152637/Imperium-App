//! An in-process fake of the remote relay, for tests. Not shipped.
//!
//! It speaks the wire protocol of `imperium-remote-proto` over [`Link`]s, which stand in for
//! WebSocket connections: each [`Link::send`] is one binary message, and the relay processes it
//! at once, so tests are deterministic and need no runtime. It implements the relay's checks
//! that R0 can express:
//!
//! - a fake account check: [`FakeRelay::open`] refuses an unknown account token;
//! - daemon registration against a fresh challenge, and refusal of a daemon relay key already
//!   registered under another account;
//! - phone connect: the daemon must be registered under the phone's account, the ticket must
//!   verify, a pairing ticket is admitted once, and a revoked phone key is refused;
//! - frame forwarding by peer id, with the relay rewriting the peer id of everything a phone
//!   sends, so a phone can reach only its own peer;
//! - signed revocations and push requests from the daemon.
//!
//! Every refusal answers [`Control::Refused`] and closes the link, with no reason, as the real
//! relay does. Credit frames are forwarded unchanged; data beyond the granted credit closes the
//! peer only after [`FakeRelay::enforce_credit`]. Timeouts and rate limits are not modelled.
//!
//! [`FakeRelay::set_tamper`] turns it into a tampering relay that flips, drops, replays or swaps
//! `data` frames, and [`FakeRelay::recorded`] returns every byte it forwarded, for tests that
//! the relay sees no content.

#![warn(unreachable_pub)]

mod server;

pub use server::Server;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use imperium_remote_proto::control::{Control, LinkMessage, PushRequest, RelayHost};
use imperium_remote_proto::frame::{CloseReason, Frame, RelayMessage};
use imperium_remote_proto::keys::{Addr, KEY_LEN, RelayPublicKey};
use imperium_remote_proto::random_bytes;
use imperium_remote_proto::ticket::{TICKET_ID_LEN, TicketBody};

/// Which relay endpoint a link opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// `/v1/daemon`.
    Daemon,
    /// `/v1/connect`.
    Phone,
    /// Another computer of the account, connecting for the machine pool.
    Computer,
}

/// The direction of a forwarded `data` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Phone to daemon.
    PhoneToDaemon,
    /// Daemon to phone.
    DaemonToPhone,
}

/// What a tampering relay does to the `nth` (from 0) `data` frame in one direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tamper {
    /// Forward faithfully.
    None,
    /// Flip one bit of the frame body.
    Flip(Direction, u64),
    /// Drop the frame.
    Drop(Direction, u64),
    /// Deliver the frame twice.
    Replay(Direction, u64),
    /// Hold the frame and deliver it after the next one in the same direction.
    Swap(Direction, u64),
}

/// The fake account check refused the token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownAccount;

/// The link is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkClosed;

enum Phase {
    Challenged([u8; 32]),
    Daemon { key: RelayPublicKey },
    Phone { peer_id: u32 },
}

struct LinkState {
    account: u64,
    endpoint: Endpoint,
    phase: Phase,
    inbox: VecDeque<Vec<u8>>,
    closed: bool,
}

struct DaemonEntry {
    account: u64,
    link: u64,
}

struct Peer {
    daemon_link: u64,
    phone_link: u64,
    addr: Addr,
    phone_key: Option<[u8; KEY_LEN]>,
    /// Bytes that may still go to the daemon and to the phone.
    credit: [u64; 2],
}

struct State {
    pool_capped: bool,
    credit_enforced: bool,
    host: RelayHost,
    now: u64,
    accounts: HashMap<String, u64>,
    links: HashMap<u64, LinkState>,
    next_link: u64,
    daemons: HashMap<Addr, DaemonEntry>,
    key_owner: HashMap<[u8; KEY_LEN], u64>,
    peers: HashMap<u32, Peer>,
    next_peer: u32,
    used_pairing: HashSet<[u8; TICKET_ID_LEN]>,
    revoked: HashSet<(Addr, [u8; KEY_LEN])>,
    tamper: Tamper,
    data_seen: [u64; 2],
    held: Option<(Direction, u64, Vec<u8>)>,
    recorded: Vec<Vec<u8>>,
    pushes: Vec<PushRequest>,
    /// Push handles a phone registered, with the computer they are for.
    push_handles: HashMap<[u8; 16], Addr>,
}

/// The fake relay. Cloning shares the same relay.
#[derive(Clone)]
pub struct FakeRelay {
    state: Arc<Mutex<State>>,
}

impl FakeRelay {
    /// A relay at `host` with no accounts, at Unix time 1 800 000 000.
    ///
    /// # Panics
    ///
    /// Panics if `host` is not a valid relay host.
    #[must_use]
    pub fn new(host: &str) -> Self {
        let state = State {
            host: RelayHost::new(host).expect("valid relay host"),
            now: 1_800_000_000,
            accounts: HashMap::new(),
            links: HashMap::new(),
            next_link: 1,
            daemons: HashMap::new(),
            key_owner: HashMap::new(),
            peers: HashMap::new(),
            next_peer: 1,
            used_pairing: HashSet::new(),
            revoked: HashSet::new(),
            tamper: Tamper::None,
            data_seen: [0; 2],
            pool_capped: false,
            credit_enforced: false,
            held: None,
            recorded: Vec::new(),
            pushes: Vec::new(),
            push_handles: HashMap::new(),
        };
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("fake relay lock")
    }

    /// The relay host both ends sign.
    #[must_use]
    pub fn host(&self) -> RelayHost {
        self.lock().host.clone()
    }

    /// Adds an account that `token` authenticates.
    pub fn add_account(&self, token: &str) {
        let mut state = self.lock();
        let id = state.accounts.len() as u64 + 1;
        state.accounts.entry(token.to_owned()).or_insert(id);
    }

    /// The relay's clock, in Unix seconds.
    #[must_use]
    pub fn now(&self) -> u64 {
        self.lock().now
    }

    /// Sets the relay's clock.
    pub fn set_now(&self, now: u64) {
        self.lock().now = now;
    }

    /// Sets the tampering mode and resets its frame counters.
    pub fn set_tamper(&self, tamper: Tamper) {
        let mut state = self.lock();
        state.tamper = tamper;
        state.data_seen = [0; 2];
    }

    /// Every message the relay delivered to any link, in order.
    #[must_use]
    pub fn recorded(&self) -> Vec<Vec<u8>> {
        self.lock().recorded.clone()
    }

    /// The verified push requests daemons sent.
    #[must_use]
    pub fn pushes(&self) -> Vec<PushRequest> {
        self.lock().pushes.clone()
    }

    /// The push handles phones have registered and not removed.
    #[must_use]
    pub fn push_handles(&self) -> Vec<[u8; 16]> {
        self.lock().push_handles.keys().copied().collect()
    }

    /// Opens a link to `endpoint` as the account `token` authenticates. The relay's challenge
    /// is waiting in the link's inbox.
    /// Makes every later pool connect answer that the monthly cap is used up.
    /// Refuses data beyond the granted credit, as the relay does.
    pub fn enforce_credit(&self) {
        self.lock().credit_enforced = true;
    }

    pub fn set_pool_capped(&self, capped: bool) {
        self.lock().pool_capped = capped;
    }

    /// Opens a link as `endpoint` for the account of `token`.
    pub fn open(&self, endpoint: Endpoint, token: &str) -> Result<Link, UnknownAccount> {
        let mut state = self.lock();
        let account = *state.accounts.get(token).ok_or(UnknownAccount)?;
        let id = state.next_link;
        state.next_link += 1;
        let challenge = random_bytes();
        state.links.insert(
            id,
            LinkState {
                account,
                endpoint,
                phase: Phase::Challenged(challenge),
                inbox: VecDeque::new(),
                closed: false,
            },
        );
        state.deliver(id, Control::Challenge(challenge).encode());
        Ok(Link {
            id,
            relay: self.clone(),
        })
    }
}

/// One client's connection to the relay.
pub struct Link {
    id: u64,
    relay: FakeRelay,
}

impl Link {
    /// Sends one binary message to the relay, which processes it at once.
    pub fn send(&self, bytes: &[u8]) -> Result<(), LinkClosed> {
        let mut state = self.relay.lock();
        if state.links.get(&self.id).is_none_or(|l| l.closed) {
            return Err(LinkClosed);
        }
        state.receive(self.id, bytes);
        Ok(())
    }

    /// The next message the relay sent this link, if any.
    #[must_use]
    pub fn recv(&self) -> Option<Vec<u8>> {
        self.relay
            .lock()
            .links
            .get_mut(&self.id)
            .and_then(|l| l.inbox.pop_front())
    }

    /// Whether the relay closed this link.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.relay
            .lock()
            .links
            .get(&self.id)
            .is_none_or(|l| l.closed)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Ok(mut state) = self.relay.state.lock() {
            state.close_link(self.id);
        }
    }
}

impl State {
    fn deliver(&mut self, link: u64, bytes: Vec<u8>) {
        if let Some(state) = self.links.get_mut(&link).filter(|l| !l.closed) {
            self.recorded.push(bytes.clone());
            state.inbox.push_back(bytes);
        }
    }

    fn deliver_frame(&mut self, link: u64, message: &RelayMessage) {
        if let Ok(bytes) = message.encode() {
            self.deliver(link, bytes);
        }
    }

    fn refuse(&mut self, link: u64) {
        self.deliver(link, Control::Refused.encode());
        self.close_link(link);
    }

    /// Closes a link and every peer that runs over it.
    fn close_link(&mut self, link: u64) {
        let Some(state) = self.links.get_mut(&link) else {
            return;
        };
        if state.closed {
            return;
        }
        state.closed = true;
        let affected: Vec<u32> = self
            .peers
            .iter()
            .filter(|(_, p)| p.daemon_link == link || p.phone_link == link)
            .map(|(id, _)| *id)
            .collect();
        for peer_id in affected {
            self.close_peer(peer_id, CloseReason::Normal);
        }
        self.daemons.retain(|_, d| d.link != link);
    }

    fn close_peer(&mut self, peer_id: u32, reason: CloseReason) {
        let Some(peer) = self.peers.remove(&peer_id) else {
            return;
        };
        let close = RelayMessage::Close { peer_id, reason };
        self.deliver_frame(peer.daemon_link, &close);
        self.deliver_frame(peer.phone_link, &close);
        if let Some(phone) = self.links.get_mut(&peer.phone_link) {
            phone.closed = true;
        }
    }

    fn receive(&mut self, link: u64, bytes: &[u8]) {
        let (control, frame) = match LinkMessage::decode(bytes) {
            Ok(LinkMessage::Control(control)) => (Some(*control), None),
            Ok(LinkMessage::Frame(frame)) => (None, Some(frame)),
            Err(_) => return self.refuse(link),
        };
        let Some(state) = self.links.get(&link) else {
            return;
        };
        match (&state.phase, state.endpoint, control, frame) {
            (
                Phase::Challenged(challenge),
                Endpoint::Daemon,
                Some(Control::Register(register)),
                None,
            ) => {
                let challenge = *challenge;
                self.register(link, &register, &challenge);
            }
            (
                Phase::Challenged(challenge),
                Endpoint::Phone | Endpoint::Computer,
                Some(Control::Connect(connect)),
                None,
            ) => {
                let challenge = *challenge;
                self.connect(link, &connect, &challenge);
            }
            (Phase::Daemon { key, .. }, _, Some(Control::Revoke(revoke)), None) => {
                if revoke.verify(key) {
                    self.revoked.insert((revoke.addr, revoke.phone.to_bytes()));
                    let affected: Vec<u32> = self
                        .peers
                        .iter()
                        .filter(|(_, p)| {
                            p.addr == revoke.addr && p.phone_key == Some(revoke.phone.to_bytes())
                        })
                        .map(|(id, _)| *id)
                        .collect();
                    for peer_id in affected {
                        self.close_peer(peer_id, CloseReason::Revoked);
                    }
                } else {
                    self.refuse(link);
                }
            }
            (Phase::Daemon { key, .. }, _, None, Some(frame)) => {
                let key = *key;
                self.on_daemon_frame(link, &key, &frame);
            }
            (Phase::Phone { peer_id }, _, Some(control), None) => {
                let peer = self.peers.get(peer_id);
                // Only a paired phone, which a bound ticket names, may register.
                let addr = peer.filter(|p| p.phone_key.is_some()).map(|p| p.addr);
                match (addr, control) {
                    (Some(addr), Control::PushRegister { .. }) => {
                        let handle: [u8; 16] = random_bytes();
                        self.push_handles.insert(handle, addr);
                        self.deliver(link, Control::PushRegistered { handle }.encode());
                    }
                    (Some(addr), Control::PushUnregister { handle }) => {
                        if self.push_handles.get(&handle) == Some(&addr) {
                            self.push_handles.remove(&handle);
                        }
                    }
                    _ => self.refuse(link),
                }
            }
            (Phase::Phone { peer_id }, _, None, Some(frame)) => {
                let peer_id = *peer_id;
                self.on_phone_frame(link, peer_id, frame);
            }
            _ => self.refuse(link),
        }
    }

    fn register(
        &mut self,
        link: u64,
        register: &imperium_remote_proto::control::Register,
        challenge: &[u8; 32],
    ) {
        let Some(addr) = register.verify(challenge, &self.host) else {
            return self.refuse(link);
        };
        let account = self.links[&link].account;
        let key_bytes = register.daemon.to_bytes();
        if self
            .key_owner
            .get(&key_bytes)
            .is_some_and(|owner| *owner != account)
        {
            return self.refuse(link);
        }
        self.key_owner.insert(key_bytes, account);
        if let Some(old) = self.daemons.get(&addr).map(|d| d.link) {
            self.close_link(old);
        }
        self.daemons.insert(addr, DaemonEntry { account, link });
        if let Some(state) = self.links.get_mut(&link) {
            state.phase = Phase::Daemon {
                key: register.daemon,
            };
        }
        self.deliver(link, Control::Accepted.encode());
    }

    fn connect(
        &mut self,
        link: u64,
        connect: &imperium_remote_proto::control::Connect,
        challenge: &[u8; 32],
    ) {
        let account = self.links[&link].account;
        // Pool tickets open only the computer endpoint, and no other ticket does.
        if connect.is_pool() != (self.links[&link].endpoint == Endpoint::Computer) {
            return self.refuse(link);
        }
        let Some((daemon_link, daemon_account)) =
            self.daemons.get(&connect.addr).map(|d| (d.link, d.account))
        else {
            return self.refuse(link);
        };
        let daemon_key = self.links.get(&daemon_link).and_then(|l| match l.phase {
            Phase::Daemon { key, .. } => Some(key),
            _ => None,
        });
        let Some(key) = daemon_key.filter(|_| daemon_account == account) else {
            return self.refuse(link);
        };
        let Ok(kind) = connect.verify(&key, challenge, &self.host, self.now) else {
            return self.refuse(link);
        };
        if self.pool_capped && self.links[&link].endpoint == Endpoint::Computer {
            self.deliver(link, Control::PoolCapped.encode());
            return self.close_link(link);
        }
        let phone_key = match &connect.ticket.body {
            TicketBody::Pairing { .. } | TicketBody::PoolPairing { .. } => {
                if !self.used_pairing.insert(connect.ticket.ticket_id) {
                    return self.refuse(link);
                }
                None
            }
            TicketBody::Bound { phone } | TicketBody::Pool { computer: phone } => {
                if self.revoked.contains(&(connect.addr, phone.to_bytes())) {
                    return self.refuse(link);
                }
                Some(phone.to_bytes())
            }
        };
        let peer_id = self.next_peer;
        self.next_peer += 1;
        self.peers.insert(
            peer_id,
            Peer {
                daemon_link,
                phone_link: link,
                addr: connect.addr,
                phone_key,
                credit: [0; 2],
            },
        );
        if let Some(state) = self.links.get_mut(&link) {
            state.phase = Phase::Phone { peer_id };
        }
        self.deliver(link, Control::Accepted.encode());
        self.deliver_frame(daemon_link, &RelayMessage::Open { peer_id, kind });
    }

    fn on_daemon_frame(&mut self, link: u64, key: &RelayPublicKey, frame: &Frame) {
        let Ok(message) = RelayMessage::from_frame(frame) else {
            return self.refuse(link);
        };
        match message {
            RelayMessage::Push(request) => {
                if request.verify(key) {
                    self.pushes.push(request);
                } else {
                    self.refuse(link);
                }
            }
            RelayMessage::Open { .. } => self.refuse(link),
            RelayMessage::Ping { peer_id: 0 } => {}
            RelayMessage::Data { peer_id, .. }
            | RelayMessage::Close { peer_id, .. }
            | RelayMessage::Credit { peer_id, .. }
            | RelayMessage::Ping { peer_id } => {
                let Some(peer) = self.peers.get(&peer_id).filter(|p| p.daemon_link == link) else {
                    return;
                };
                let phone_link = peer.phone_link;
                if let RelayMessage::Close { reason, .. } = message {
                    return self.close_peer(peer_id, reason);
                }
                if !self.spend(peer_id, Direction::DaemonToPhone, &message) {
                    return self.close_peer(peer_id, CloseReason::Error);
                }
                self.forward(Direction::DaemonToPhone, phone_link, frame.encode());
            }
        }
    }

    /// Counts a frame going `direction`: a grant adds to the other direction, and data beyond
    /// what was granted is refused when credit is enforced.
    fn spend(&mut self, peer_id: u32, direction: Direction, message: &RelayMessage) -> bool {
        let enforced = self.credit_enforced;
        let Some(peer) = self.peers.get_mut(&peer_id) else {
            return true;
        };
        let (own, other) = match direction {
            Direction::PhoneToDaemon => (0, 1),
            Direction::DaemonToPhone => (1, 0),
        };
        match message {
            RelayMessage::Credit { bytes, .. } => peer.credit[other] += u64::from(*bytes),
            RelayMessage::Data { message, .. } if enforced => {
                let Some(left) = peer.credit[own].checked_sub(message.len() as u64) else {
                    return false;
                };
                peer.credit[own] = left;
            }
            _ => {}
        }
        true
    }

    fn on_phone_frame(&mut self, link: u64, peer_id: u32, frame: Frame) {
        let frame = frame.with_peer_id(peer_id);
        let Ok(message) = RelayMessage::from_frame(&frame) else {
            return self.refuse(link);
        };
        let Some(daemon_link) = self.peers.get(&peer_id).map(|p| p.daemon_link) else {
            return self.refuse(link);
        };
        match message {
            RelayMessage::Data { .. } | RelayMessage::Credit { .. } | RelayMessage::Ping { .. } => {
                if !self.spend(peer_id, Direction::PhoneToDaemon, &message) {
                    return self.close_peer(peer_id, CloseReason::Error);
                }
                self.forward(Direction::PhoneToDaemon, daemon_link, frame.encode());
            }
            RelayMessage::Close { reason, .. } => self.close_peer(peer_id, reason),
            RelayMessage::Open { .. } | RelayMessage::Push(_) => self.refuse(link),
        }
    }

    /// Forwards one frame, applying the tamper mode to `data` frames.
    fn forward(&mut self, direction: Direction, to: u64, mut bytes: Vec<u8>) {
        let is_data = bytes.first() == Some(&2);
        if !is_data {
            return self.deliver(to, bytes);
        }
        let slot = usize::from(direction == Direction::DaemonToPhone);
        let n = self.data_seen[slot];
        self.data_seen[slot] += 1;
        let hit = |d: Direction, nth: u64| d == direction && nth == n;
        match self.tamper {
            Tamper::Flip(d, nth) if hit(d, nth) => {
                let last = bytes.len() - 1;
                bytes[last] ^= 0x01;
                self.deliver(to, bytes);
            }
            Tamper::Drop(d, nth) if hit(d, nth) => {}
            Tamper::Replay(d, nth) if hit(d, nth) => {
                self.deliver(to, bytes.clone());
                self.deliver(to, bytes);
            }
            Tamper::Swap(d, nth) if hit(d, nth) => self.held = Some((direction, to, bytes)),
            _ => {
                self.deliver(to, bytes);
                if self.held.as_ref().is_some_and(|(d, _, _)| *d == direction)
                    && let Some((_, held_to, held)) = self.held.take()
                {
                    self.deliver(held_to, held);
                }
            }
        }
    }
}
