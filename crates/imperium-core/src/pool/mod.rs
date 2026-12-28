//! The machine pool: the user's own computers, paired on the local network. Behind the `pool`
//! feature, which no release build has.
//!
//! A pairing goes one way. The computer that will take work shows a one-time code and the one
//! that will send work enters it ([`pairing`]); the first then records the second with the right
//! `serves` and the second records the first with `uses`, and nothing else. The other direction
//! is a second pairing. Each computer is known by its Noise public key, never by an account or a
//! name, and what is agreed is kept in `<data>/pool/` ([`peers`], [`audit`]).
//!
//! The connection a pairing was made over stays open as its channel ([`channel`]) until either
//! side takes the right away, the network drops it or a daemon stops. No call of the daemon's
//! protocol can arrive on any channel, so a paired computer cannot act on this one through it.
//!
//! With worker mode on ([`worker`], off until the user turns it on) this computer listens for the
//! paired ones with the right `serves` ([`listener`]), answers their few `pool.*` requests
//! ([`desk`]) and says on each channel where it listens. The computer that sends work opens a
//! channel again ([`client`]) to each one the user paired it with as such, and to nothing else,
//! and keeps what those report ([`presence`]). Nothing goes past the local network ([`is_lan`]).

mod activity;
mod approvals;
mod audit;
mod availability;
mod cache;
mod channel;
mod client;
mod desk;
mod dispatch;
mod grants;
mod handoff;
mod import;
mod infer;
mod isolation;
mod lease;
mod listener;
mod pairing;
mod peers;
mod placement;
mod presence;
mod ratio_run;
#[cfg(feature = "pool-relay")]
pub(crate) mod relay;
mod requests;
#[cfg(feature = "pool-ratio-resume")]
mod resign;
mod result;
mod session;
mod snapshot;
mod walk;
mod worker;

use imperium_api::sync::lock;
pub(crate) use infer::register as register_models;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use imperium_config::{PoolCountsAsLocal, SecretStore};
use imperium_protocol::methods::{PoolPeer, PoolRight};
use imperium_remote_proto::keys::NoiseKeypair;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::DaemonState;
use crate::tls_listener::TlsError;
use audit::{About, Audit, Event};
pub use client::start;
use desk::Desk;
pub use pairing::{CODE_LIFETIME, PairingCode, accept, begin};
use peers::{Peer, Peers};
use presence::{AddressSaves, Live, Seen};
use tokio::sync::Semaphore;
pub use worker::{enable, pause, resume, status};

/// How long one message to a paired computer may take. Closing a channel takes at most two.
const TELL: Duration = Duration::from_millis(400);

/// Why a pool call failed. No variant holds a code or a key.
#[derive(Debug, thiserror::Error)]
pub enum PoolError {
    #[error("this is not a pairing code: copy all of what `imperium pool pair` shows")]
    NotACode,
    #[error("this code was made on this computer: enter it on the other one")]
    OwnCode,
    #[error("{0} is not an address on a local network, and the pool works only on one")]
    NotLan(IpAddr),
    #[error("this computer has no address on a local network")]
    NoLanAddress,
    #[error(
        "could not reach the computer that made the code, so it may have expired or been used already ({0})"
    )]
    Unreachable(String),
    #[error("the other computer refused the code: it is wrong, has expired or was used already")]
    Refused,
    #[error("could not listen on {address}: {source}")]
    Listen {
        address: SocketAddr,
        source: std::io::Error,
    },
    #[error("this computer's key, the secret `imperium.remote.noise`: {0}")]
    Key(String),
    #[error("worker mode could not be saved with the secret `imperium.pool.worker`: {0}")]
    Worker(String),
    #[error("the listener's certificate: {0}")]
    Certificate(#[from] TlsError),
    #[error("the pool's records in {path}: {source}")]
    Records {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl PoolError {
    /// Whether the caller can do something about it: another code, another address.
    pub(crate) fn is_the_callers(&self) -> bool {
        matches!(
            self,
            PoolError::NotACode
                | PoolError::OwnCode
                | PoolError::NotLan(_)
                | PoolError::NoLanAddress
                | PoolError::Unreachable(_)
                | PoolError::Refused
        )
    }
}

/// Whether `ip` is on a local network (or this computer): the private, link-local and loopback
/// ranges.
fn is_lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
    }
}

/// Listens on `address`, which must be on a local network (or every interface); also where.
async fn bind_lan(address: SocketAddr) -> Result<(TcpListener, SocketAddr), PoolError> {
    if !address.ip().is_unspecified() && !is_lan(address.ip()) {
        return Err(PoolError::NotLan(address.ip()));
    }
    let failed = |source| PoolError::Listen { address, source };
    let listener = TcpListener::bind(address).await.map_err(failed)?;
    let bound = listener.local_addr().map_err(failed)?;
    // Reachable on loopback too: keep sandboxed commands off it, as the other listeners do.
    imperium_tools::hide_loopback_port(bound.port());
    Ok((listener, bound))
}

/// Text from another computer as it is kept and shown: at most `max` characters, none of them a
/// control character, since it is printed to a terminal.
fn plain(text: &str, max: usize) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).take(max).collect();
    text.trim().to_string()
}

/// What [`Pool::revoke`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Revoked {
    pub found: bool,
    /// The other computer confirmed that it dropped its side of every right taken away.
    pub peer_told: bool,
}

/// An open channel: closed by sending on `close`, which answers whether the peer was told.
struct OpenChannel {
    number: u64,
    peer: String,
    right: PoolRight,
    /// It came in through the pool listener, so it ends with worker mode.
    through_listener: bool,
    close: oneshot::Sender<oneshot::Sender<bool>>,
    live: Live,
    /// Asks the other computer, on a channel to one that takes work.
    requester: Option<requests::Requester>,
}

/// One daemon's side of the pool.
pub struct Pool {
    /// The tasks sent to workers, and what lost workers are still owed.
    handoffs: Mutex<handoff::Handoffs>,
    /// Since when a task read back from disk counts as not heard of.
    started: tokio::time::Instant,
    owner: Weak<DaemonState>,
    /// The pool's folder in the data directory.
    dir: PathBuf,
    /// Pool calls this computer runs at once, sized on first use.
    infer_slots: OnceLock<Arc<Semaphore>>,
    peers: Peers,
    audit: Audit,
    key: Mutex<Option<Arc<NoiseKeypair>>>,
    /// The code that waits to be used; at most one.
    offer: Mutex<Option<pairing::OpenOffer>>,
    channels: Mutex<Vec<OpenChannel>>,
    last_number: Mutex<u64>,
    /// By computer, those this one sends work to. Locked after `channels`, as is `reaching`.
    seen: Mutex<HashMap<String, Seen>>,
    /// The computers a task is trying to reach now, so that each has one at most.
    reaching: Mutex<HashSet<String>>,
    /// When the addresses that computers reported were last written, and whether they are due.
    address_saves: Mutex<AddressSaves>,
    worker: worker::Worker,
    /// The sessions it runs for the computers that send it work.
    sessions: Arc<session::Sessions>,
    /// Set by a test only: see [`Pool::ratio_resume_on`].
    ratio_resume_off: AtomicBool,
    #[cfg(feature = "pool-relay")]
    relay: relay::State,
    /// Set by a test to have this pool behave as one built without the relay.
    relay_left_out: AtomicBool,
}

/// The pool of each daemon in this process: one, outside tests.
static POOLS: Mutex<Vec<(Weak<DaemonState>, Arc<Pool>)>> = Mutex::new(Vec::new());

/// The pool of `daemon`, read from its data folder on first use.
pub fn of(daemon: &Arc<DaemonState>) -> Result<Arc<Pool>, PoolError> {
    let mut pools = lock(&POOLS);
    pools.retain(|(owner, _)| owner.strong_count() > 0);
    let owner = Arc::downgrade(daemon);
    if let Some((_, pool)) = pools.iter().find(|(known, _)| known.ptr_eq(&owner)) {
        return Ok(Arc::clone(pool));
    }
    let dir = daemon.data_dir().join("pool");
    let pool = Arc::new(Pool::load(dir, owner.clone())?);
    pools.push((owner, Arc::clone(&pool)));
    Ok(pool)
}

impl Pool {
    fn load(dir: PathBuf, owner: Weak<DaemonState>) -> Result<Self, PoolError> {
        // Snapshot git folders of tasks a stopped daemon left behind.
        let _ = std::fs::remove_dir_all(dir.join("git"));
        #[cfg(feature = "pool-relay")]
        let relay_on = owner
            .upgrade()
            .is_some_and(|daemon| crate::remote::pool_relay_on(&daemon));
        Ok(Pool {
            owner,
            peers: Peers::load(dir.join("peers.json"))?,
            #[cfg(feature = "pool-relay")]
            relay: relay::State::new(&dir, relay_on),
            audit: Audit::new(dir.clone()),
            dir,
            infer_slots: OnceLock::new(),
            key: Mutex::new(None),
            offer: Mutex::new(None),
            channels: Mutex::new(Vec::new()),
            last_number: Mutex::new(0),
            worker: worker::Worker::default(),
            sessions: Arc::default(),
            ratio_resume_off: AtomicBool::new(false),
            relay_left_out: AtomicBool::new(false),
            handoffs: Mutex::default(),
            started: tokio::time::Instant::now(),
            seen: Mutex::new(HashMap::new()),
            reaching: Mutex::new(HashSet::new()),
            address_saves: Mutex::new(AddressSaves::default()),
        })
    }

    /// Whether an interrupted Ratio run may go on at another worker: the feature
    /// `pool-ratio-resume`, unless a test turned it off for this pool.
    pub fn ratio_resume_on(&self) -> bool {
        cfg!(feature = "pool-ratio-resume") && !self.ratio_resume_off.load(Ordering::Relaxed)
    }

    /// For tests: [`Pool::ratio_resume_on`] is false from now on, for this pool alone.
    #[cfg(any(test, feature = "testing"))]
    pub fn turn_ratio_resume_off(&self) {
        self.ratio_resume_off.store(true, Ordering::Relaxed);
    }

    /// Whether this pool was built with the relay.
    #[cfg_attr(not(feature = "pool-relay"), allow(dead_code))]
    pub(crate) fn relay_in_this_build(&self) -> bool {
        cfg!(feature = "pool-relay") && !self.relay_left_out.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn leave_out_the_relay(&self) {
        self.relay_left_out.store(true, Ordering::Relaxed);
    }

    /// Asks the computer `peer` over its open channel, if there is one for `right`.
    fn requester(&self, peer: &str, right: PoolRight) -> Option<requests::Requester> {
        lock(&self.channels)
            .iter()
            .find(|channel| channel.peer == peer && channel.right == right)?
            .requester
            .clone()
    }

    /// The notice to show before the first call is sent to `peer`; `None` once it was shown.
    fn first_use(&self, peer: &Peer) -> Option<String> {
        let file = self.dir.join("notices.json");
        // Held so that two sessions cannot both find it unshown.
        let _seen = lock(&self.seen);
        let mut shown: Vec<String> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if shown.contains(&peer.id) {
            return None;
        }
        shown.push(peer.id.clone());
        let saved = std::fs::create_dir_all(&self.dir)
            .and_then(|()| std::fs::write(&file, serde_json::to_vec(&shown)?));
        if let Err(error) = saved {
            tracing::warn!(%error, "the pool's first-use notice could not be remembered");
        }
        Some(format!(
            "This conversation is now sent to the pool worker \"{}\", which runs the model; \
             tools still run on this computer.",
            peer.name
        ))
    }

    /// Forgets what the user allowed for a computer work is no longer sent to: the projects
    /// approved for it and its first-use notice. Pairing it again asks again.
    fn drop_consent(&self, id: &str) {
        if let Err(error) = snapshot::forget_peer(&self.dir, id) {
            tracing::warn!(%error, "a revoked computer's approvals could not be removed");
        }
        let file = self.dir.join("notices.json");
        let _seen = lock(&self.seen);
        let Some(mut shown) = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
        else {
            return;
        };
        shown.retain(|shown| shown != id);
        let saved = serde_json::to_vec(&shown)
            .map_err(std::io::Error::from)
            .and_then(|body| std::fs::write(&file, body));
        if let Err(error) = saved {
            tracing::warn!(%error, "a revoked computer's notice could not be forgotten");
        }
    }

    pub fn peers(&self) -> Vec<PoolPeer> {
        self.peers
            .list()
            .iter()
            .map(|peer| self.describe(peer))
            .collect()
    }

    fn describe(&self, peer: &Peer) -> PoolPeer {
        PoolPeer {
            id: peer.id.clone(),
            name: peer.name.clone(),
            serves: peer.serves,
            uses: peer.uses,
            connected: lock(&self.channels)
                .iter()
                .any(|channel| channel.peer == peer.id),
            paired_at: peer.paired_at.clone(),
        }
    }

    /// Takes `right` (or, with `None`, both) from the computer `id` and closes the channels that
    /// stood for it, telling the other side to drop its half. The right is gone here whatever the
    /// other side does.
    pub async fn revoke(&self, id: &str, right: Option<PoolRight>) -> Result<Revoked, PoolError> {
        // The right first, then the channels: see `open_channel`.
        let (lost, saved) = self.peers.clear(id, right);
        let Some((peer, lost)) = lost else {
            return Ok(Revoked {
                found: false,
                peer_told: false,
            });
        };
        let answers: Vec<_> = lost
            .iter()
            .filter_map(|right| {
                let (answer, told) = oneshot::channel();
                let channel = self.take_channel(id, *right)?;
                channel.close.send(answer).ok().map(|()| told)
            })
            .collect();
        let mut told = 0;
        for answer in answers {
            told += usize::from(answer.await.unwrap_or(false));
        }
        // Only the right to have work run here ends the work that is running here.
        if lost.contains(&PoolRight::Serves) {
            self.sessions.forget(id, &every_task());
            let (dir, peer_id) = (self.dir.clone(), id.to_string());
            let removed = tokio::task::spawn_blocking(move || drop_uploads(&dir, &peer_id)).await;
            if removed.is_err() {
                tracing::warn!("a revoked computer's uploads could not be removed");
            }
        }
        if lost.contains(&PoolRight::Uses) {
            self.drop_consent(id);
        }
        for right in &lost {
            let about = about(&peer, *right);
            self.audit.record(Event::Revoked, Some(about), None);
        }
        saved?;
        Ok(Revoked {
            found: true,
            peer_told: told == lost.len(),
        })
    }

    /// Drops `right`, whose other half the other computer took back. Whether that was saved.
    fn revoked_by_peer(&self, peer: &Peer, right: PoolRight) -> bool {
        let (lost, saved) = self.peers.clear(&peer.id, Some(right));
        if lost.is_some() {
            if right == PoolRight::Serves {
                self.sessions.forget(&peer.id, &every_task());
                let (dir, id) = (self.dir.clone(), peer.id.clone());
                match tokio::runtime::Handle::try_current() {
                    Ok(runtime) => {
                        runtime.spawn_blocking(move || drop_uploads(&dir, &id));
                    }
                    Err(_) => drop_uploads(&dir, &id),
                }
            } else {
                self.drop_consent(&peer.id);
            }
            self.audit
                .record(Event::RevokedByPeer, Some(about(peer, right)), None);
        }
        if let Err(error) = &saved {
            tracing::error!(%error, "a paired computer revoked its pairing, which could not be saved");
        }
        saved.is_ok()
    }

    /// This computer's Noise key, made and stored on first use. One that is stored but is not a
    /// key is an error, never replaced: every paired computer knows this one by it.
    fn key(&self, secrets: &dyn SecretStore) -> Result<Arc<NoiseKeypair>, PoolError> {
        let mut held = lock(&self.key);
        if let Some(key) = &*held {
            return Ok(Arc::clone(key));
        }
        let key = crate::noise_key::load_or_create(secrets).map_err(PoolError::Key)?;
        let key = Arc::new(key);
        *held = Some(Arc::clone(&key));
        Ok(key)
    }

    /// A number no other offer or channel of this pool has.
    fn next_number(&self) -> u64 {
        let mut last = lock(&self.last_number);
        *last += 1;
        *last
    }

    fn take_channel(&self, peer: &str, right: PoolRight) -> Option<OpenChannel> {
        let mut channels = lock(&self.channels);
        let at = channels
            .iter()
            .position(|channel| channel.peer == peer && channel.right == right)?;
        Some(channels.swap_remove(at))
    }

    /// Closes the channels that came in through the pool listener.
    fn close_listeners_channels(&self) {
        // Dropping a channel's `close` ends it.
        lock(&self.channels).retain(|channel| !channel.through_listener);
    }

    /// Whether what goes to the worker `peer` stays local under `pool.counts_as_local`.
    pub(super) fn is_local_path(&self, peer: &str, setting: PoolCountsAsLocal) -> bool {
        #[cfg(feature = "pool-relay")]
        {
            self.counts_as_local(peer, setting)
        }
        #[cfg(not(feature = "pool-relay"))]
        {
            let _ = peer;
            imperium_engine::pool_counts_as_local(
                setting,
                imperium_protocol::methods::PoolPath::Lan,
            )
        }
    }

    /// Keeps `link` open as the channel of `peer` for `right`, in place of an earlier one. One
    /// from the pool listener has a `desk`, which answers its requests. When it is lost and this
    /// computer sends work to that one, it is opened again.
    ///
    /// The channel is listed before the right is looked at, and [`Pool::revoke`] takes the right
    /// before it looks at the list, so a revocation at the same moment always closes it. Turning
    /// worker mode off does the same.
    fn open_channel<S: channel::Frames>(
        self: &Arc<Self>,
        peer: Peer,
        right: PoolRight,
        link: channel::Link<S>,
        desk: Option<Desk>,
    ) {
        self.open_channel_on(peer, right, link, desk, false);
    }

    /// The connection a pairing was made over, kept on the side that sends work. The other side
    /// answers nothing on it, so it is left for the pool listener once that one is named.
    fn open_pairing_channel<S: channel::Frames>(
        self: &Arc<Self>,
        peer: Peer,
        right: PoolRight,
        link: channel::Link<S>,
    ) {
        let pairing = right == PoolRight::Uses && !S::OVER_RELAY;
        self.open_channel_on(peer, right, link, None, pairing);
    }

    fn open_channel_on<S: channel::Frames>(
        self: &Arc<Self>,
        peer: Peer,
        right: PoolRight,
        link: channel::Link<S>,
        desk: Option<Desk>,
        pairing: bool,
    ) {
        // One that connected while the relay was turned off replaces nothing.
        #[cfg(feature = "pool-relay")]
        if S::OVER_RELAY && !self.relay_on() {
            self.dropped_relayed(&peer.id, right);
            return;
        }
        let number = self.next_number();
        let (close, closing) = oneshot::channel();
        // Dropping the earlier one's `close` ends it without a word to the peer.
        drop(self.take_channel(&peer.id, right));
        let (requester, outbox) = match right {
            PoolRight::Uses => Some(requests::pair()).unzip(),
            PoolRight::Serves => (None, None),
        };
        let mut channels = lock(&self.channels);
        // Before the channel is listed, so that it is never taken for one on the local network.
        // Checked with the list held: one that connected while the relay was turned off is dropped.
        #[cfg(feature = "pool-relay")]
        if S::OVER_RELAY {
            if !self.relay_on() {
                drop(channels);
                self.dropped_relayed(&peer.id, right);
                return;
            }
            self.mark_relayed(number);
        }
        channels.push(OpenChannel {
            number,
            peer: peer.id.clone(),
            right,
            through_listener: desk.is_some(),
            close,
            live: Live::default(),
            requester,
        });
        drop(channels);
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            let audit = |event, note| pool.audit.record(event, Some(about(&peer, right)), note);
            audit(Event::ChannelOpened, None);
            let opened = Instant::now();
            let end = if !pool.peers.has(&peer.id, right) {
                // Revoked while the pairing was finishing: the other side has its half by now.
                channel::tell_revoked(link, closing).await
            } else if desk.is_some() && !pool.worker.is_on() {
                let mut link = link;
                link.close().await;
                channel::End::Replaced
            } else {
                let drop_half = || pool.revoked_by_peer(&peer, right);
                let news = |news: channel::News| {
                    let listens = pairing
                        && matches!(&news, channel::News::Addresses(named) if !named.is_empty());
                    // The addresses are stored first; ending it as lost reaches them.
                    pool.heard(number, &peer.id, right, news) && !listens
                };
                // Only the side that takes work says where it listens.
                let listening = || match right {
                    PoolRight::Serves => pool.worker.reachable(),
                    PoolRight::Uses => Vec::new(),
                };
                channel::hold(link, closing, drop_half, desk, outbox, listening, news).await
            };
            audit(Event::ChannelClosed, Some(end.as_str()));
            let lost = right == PoolRight::Uses
                && matches!(end, channel::End::Silent | channel::End::Lost);
            if lost {
                pool.count_loss(&peer.id, end, opened.elapsed());
            }
            lock(&pool.channels).retain(|channel| channel.number != number);
            if lost {
                client::keep(&pool, peer.id);
            }
        });
    }
}

fn about(peer: &Peer, right: PoolRight) -> About<'_> {
    About {
        peer: &peer.id,
        name: &peer.name,
        right,
    }
}

/// Names no task, so [`session::Sessions::forget`] ends every one of that computer.
/// Removes the project copies a computer sent here, once it may not have work run here.
fn drop_uploads(pool: &std::path::Path, id: &str) {
    if let Err(error) = cache::forget_computer(pool, id) {
        tracing::warn!(%error, "a revoked computer's uploads could not be removed");
    }
}

fn every_task() -> imperium_protocol::methods::PoolTaskRef {
    imperium_protocol::methods::PoolTaskRef {
        task_id: String::new(),
        epoch: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{MemorySecrets, SecretName};
    use imperium_protocol::methods::{
        PoolWorker, PoolWorkerLoad, PoolWorkerReport, PoolWorkerState,
    };
    use imperium_remote_proto::keys::PairingSecret;
    use imperium_remote_proto::noise::{Initiator, Mode, Responder};
    use tokio::sync::mpsc;

    #[test]
    fn only_local_addresses_are_on_the_lan() {
        for ip in [
            "192.168.1.20",
            "10.0.0.2",
            "172.16.3.4",
            "169.254.1.1",
            "127.0.0.1",
            "::1",
            "fd00::2",
            "fe80::1",
            "::ffff:192.168.1.20",
        ] {
            assert!(is_lan(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "0.0.0.0",
            "::",
            "2001:db8::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_lan(ip.parse().unwrap()), "{ip}");
        }
    }

    fn pool(dir: &std::path::Path) -> Pool {
        Pool::load(dir.to_path_buf(), Weak::new()).unwrap()
    }

    #[test]
    fn the_key_is_made_once_and_a_damaged_one_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::new();
        let made = pool(dir.path()).key(&secrets).unwrap().public();
        assert_eq!(pool(dir.path()).key(&secrets).unwrap().public(), made);

        let name = SecretName::internal(crate::noise_key::NOISE_KEY_SECRET);
        secrets.store(&name, "not a key").unwrap();
        assert!(matches!(
            pool(dir.path()).key(&secrets),
            Err(PoolError::Key(_))
        ));
        assert_eq!(secrets.load(&name).unwrap().as_deref(), Some("not a key"));
    }

    #[test]
    fn the_phone_listener_and_the_pool_share_one_key() {
        let dir = tempfile::tempdir().unwrap();
        for pool_first in [true, false] {
            let secrets = MemorySecrets::new();
            let phone = || crate::noise_key::load_or_create(&secrets).unwrap().public();
            let pooled = || pool(dir.path()).key(&secrets).unwrap().public();
            let (first, second) = match pool_first {
                true => (pooled(), phone()),
                false => (phone(), pooled()),
            };
            assert_eq!(first, second);
        }
    }

    /// One end of a connection in memory.
    struct Pipe {
        out: mpsc::UnboundedSender<Vec<u8>>,
        from: mpsc::UnboundedReceiver<Vec<u8>>,
    }

    impl channel::Frames for Pipe {
        async fn send_frame(&mut self, frame: Vec<u8>) -> bool {
            self.out.send(frame).is_ok()
        }

        async fn next_frame(&mut self) -> Option<Vec<u8>> {
            self.from.recv().await
        }
    }

    /// Both ends of a paired channel: the handshake is done.
    fn links() -> (channel::Link<Pipe>, channel::Link<Pipe>) {
        let (ours, theirs) = (NoiseKeypair::generate(), NoiseKeypair::generate());
        let psk = PairingSecret::generate().derive_direct();
        let (handshake, first) =
            Initiator::start(Mode::Pairing(&psk), &ours, &theirs.public(), None).unwrap();
        let (noise, reply) = Responder::read(Mode::Pairing(&psk), &theirs, None, &first)
            .unwrap()
            .accept()
            .unwrap();
        let ((to_them, from_us), (to_us, from_them)) =
            (mpsc::unbounded_channel(), mpsc::unbounded_channel());
        let link = |out, from, noise| channel::Link {
            socket: Pipe { out, from },
            noise,
        };
        (
            link(to_them, from_them, handshake.finish(&reply).unwrap()),
            link(to_us, from_us, noise),
        )
    }

    /// On a runtime of one thread the channel's task has not started when the revocation takes
    /// the right, so it finds the right gone: the other computer is still told, and the
    /// revocation waits for its answer.
    #[tokio::test]
    async fn a_revocation_before_the_channels_task_starts_still_tells_the_peer() {
        let dir = tempfile::tempdir().unwrap();
        let recorded = serde_json::json!([{
            "id": "peer", "key": "00", "name": "other", "serves": true, "uses": false,
            "paired_at": "2026-01-01T00:00:00Z",
        }]);
        std::fs::write(dir.path().join("peers.json"), recorded.to_string()).unwrap();
        let pool = Arc::new(pool(dir.path()));
        let peer: Peer = serde_json::from_value(recorded[0].clone()).unwrap();
        let (ours, mut theirs) = links();
        let other = tokio::spawn(async move {
            let heard = theirs.hear().await;
            theirs.say(&channel::Message::Dropped).await;
            matches!(heard, Some(channel::Message::Revoked))
        });

        pool.open_channel(peer, PoolRight::Serves, ours, None);
        let revoked = pool.revoke("peer", Some(PoolRight::Serves)).await.unwrap();

        assert!(revoked.found && revoked.peer_told);
        assert!(other.await.unwrap(), "the other computer heard it");
    }

    /// The first report of a process compiles the shipped profiles, which takes seconds. The
    /// channel closes while one is still being read.
    #[cfg(feature = "pool-ratio-resume")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_report_still_being_read_does_not_keep_the_channel_from_closing() {
        let home = tempfile::tempdir().unwrap();
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        settings.ratio.enabled = true;
        let daemon = DaemonState::with_secrets(
            imperium_config::Paths::under(home.path()),
            settings,
            None,
            Arc::new(MemorySecrets::new()),
        );
        let pool = Arc::new(pool(home.path()));
        let desk = Desk::new(Arc::downgrade(&daemon), pool, None, "peer".into());

        // No report can be read while this is held.
        let (locked, is_locked) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _held = lock(&ratio_run::TAKEN);
            locked.send(()).unwrap();
            let _ = released.recv();
        });
        is_locked.recv().unwrap();

        let (ours, mut theirs) = links();
        let (close, closing) = oneshot::channel();
        let held = tokio::spawn(channel::hold(
            ours,
            closing,
            || false,
            Some(desk),
            None,
            Vec::new,
            |_| true,
        ));
        // The first beat: the report of that beat is read from here on.
        assert!(matches!(
            theirs.hear().await,
            Some(channel::Message::Beat { .. })
        ));
        drop(close);
        let ended = tokio::time::timeout(Duration::from_secs(5), held).await;
        drop(release);
        holder.join().unwrap();
        assert!(matches!(ended, Ok(Ok(channel::End::Replaced))), "{ended:?}");
    }

    /// A pool with one computer, `peer`, that this one sends work to, and a channel to it whose
    /// other end the test holds.
    fn with_worker(dir: &std::path::Path) -> (Arc<Pool>, channel::Link<Pipe>) {
        let recorded = serde_json::json!([{
            "id": "peer", "key": "00", "name": "other", "serves": false, "uses": true,
            "paired_at": "2026-01-01T00:00:00Z",
        }]);
        std::fs::write(dir.join("peers.json"), recorded.to_string()).unwrap();
        let pool = Arc::new(pool(dir));
        let peer = pool.peers.with("peer", PoolRight::Uses).unwrap();
        let (ours, theirs) = links();
        pool.open_channel(peer, PoolRight::Uses, ours, None);
        (pool, theirs)
    }

    /// The one worker of `pool`.
    fn worker(pool: &Pool) -> PoolWorker {
        let mut workers = pool.workers();
        assert_eq!(workers.len(), 1, "{workers:?}");
        workers.remove(0)
    }

    /// The clock is the test's: it moves only when every task waits.
    #[tokio::test(start_paused = true)]
    async fn a_worker_that_stops_is_shown_lost_after_three_beats() {
        let dir = tempfile::tempdir().unwrap();
        let (pool, mut theirs) = with_worker(dir.path());
        // Beats at 0, 10 and 20 s, then nothing, though its end stays open.
        for seq in 1..=3 {
            assert!(theirs.say(&channel::Message::Beat { seq }).await);
            tokio::time::sleep(channel::BEAT).await;
            assert_eq!(worker(&pool).state, PoolWorkerState::Connected);
        }
        // Now 30 s: the beats of 30, 40 and 50 s do not come.
        tokio::time::sleep(channel::BEAT * 2 - Duration::from_secs(1)).await;
        assert_eq!(worker(&pool).state, PoolWorkerState::Connected);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let lost = worker(&pool);
        assert_eq!(lost.state, PoolWorkerState::Lost);
        assert!(lost.last_heard.is_some());
        assert!(!pool.peers()[0].connected);
        let log = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        assert!(log.contains("missed 3 beats"), "{log}");
        drop(theirs);
    }

    #[tokio::test(start_paused = true)]
    async fn a_worker_is_shown_with_its_round_trip_and_what_it_reports() {
        let dir = tempfile::tempdir().unwrap();
        let (pool, mut theirs) = with_worker(dir.path());
        let first = theirs.hear().await;
        assert_eq!(first, Some(channel::Message::Beat { seq: 1 }));
        tokio::time::sleep(Duration::from_millis(5)).await;
        theirs.say(&channel::Message::Ack { seq: 1 }).await;
        let report = PoolWorkerReport {
            cpu: "a cpu\u{1b}[2J".into(),
            cpu_cores: 16,
            memory_mb: 65_536,
            gpus: vec![],
            models: vec!["m".repeat(500); 500],
            load: PoolWorkerLoad::Busy,
            available: false,
            reason: Some("its user is working\n".into()),
            offered_models: Vec::new(),
            free_vram_mb: None,
            profiles: Default::default(),
        };
        theirs
            .say(&channel::Message::Report(Box::new(report)))
            .await;
        tokio::time::sleep(Duration::from_secs(1)).await;

        let seen = worker(&pool);
        let round_trip = seen.round_trip_us.unwrap();
        assert!((5_000..50_000).contains(&round_trip), "{round_trip}");
        let report = seen.report.unwrap();
        // It is printed to a terminal and kept in memory, so it is cut to size.
        assert_eq!(report.cpu, "a cpu[2J");
        assert_eq!(report.reason.as_deref(), Some("its user is working"));
        assert!(report.models.len() <= 64 && report.models[0].len() <= 128);

        // What it said goes with the channel.
        drop(theirs);
        tokio::time::sleep(Duration::from_secs(1)).await;
        let lost = worker(&pool);
        assert_eq!(lost.state, PoolWorkerState::Lost);
        assert!(lost.report.is_none() && lost.round_trip_us.is_none());
    }

    /// The other computer decides how often it reports an address, but not how often this one
    /// writes to its disk.
    #[tokio::test(start_paused = true)]
    async fn a_flood_of_new_addresses_is_saved_once_a_beat_and_the_last_one_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (pool, mut theirs) = with_worker(dir.path());
        let address = |n: u8| -> SocketAddr { format!("10.0.0.{n}:7000").parse().unwrap() };
        let on_disk = || std::fs::read_to_string(dir.path().join("peers.json")).unwrap();
        let (mut text, mut saves) = (on_disk(), 0);
        // One second: within the first beat. Every list differs, so every save would show.
        for n in 1..=100 {
            let addresses = vec![address(n)];
            let moved = channel::Message::Addresses { addresses };
            assert!(theirs.say(&moved).await);
            tokio::time::sleep(Duration::from_millis(10)).await;
            let now = on_disk();
            saves += usize::from(now != text);
            text = now;
        }
        assert_eq!(saves, 1);
        // A new attempt to reach it would already use the last one.
        let known = pool.peers.with("peer", PoolRight::Uses).unwrap();
        assert_eq!(known.addresses[0], address(100));

        tokio::time::sleep(channel::BEAT).await;
        let kept = Peers::load(dir.path().join("peers.json")).unwrap().list();
        assert_eq!(kept, pool.peers.list());
        assert_eq!(kept[0].addresses[0], address(100));
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_that_sends_work_cannot_report_as_if_it_took_it() {
        let dir = tempfile::tempdir().unwrap();
        let (pool, _theirs) = with_worker(dir.path());
        let peer = pool.peers.with("peer", PoolRight::Uses).unwrap();
        let addresses = vec!["192.168.1.9:1".parse().unwrap()];
        let news = channel::News::Addresses(addresses);
        assert!(!pool.heard(0, &peer.id, PoolRight::Serves, news));
        let peer = pool.peers.with("peer", PoolRight::Uses).unwrap();
        assert!(peer.addresses.is_empty());
    }

    fn recorded_pool(dir: &std::path::Path, serves: bool, uses: bool) -> (Pool, Peer) {
        let recorded = serde_json::json!([{
            "id": "peer", "key": "00", "name": "other", "serves": serves, "uses": uses,
            "paired_at": "2026-01-01T00:00:00Z",
        }]);
        std::fs::write(dir.join("peers.json"), recorded.to_string()).unwrap();
        let peer = serde_json::from_value(recorded[0].clone()).unwrap();
        (pool(dir), peer)
    }

    #[tokio::test]
    async fn revoking_serves_removes_the_computers_uploads_and_revoking_uses_keeps_them() {
        for by_peer in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (pool, peer) = recorded_pool(dir.path(), true, true);
            let files = dir.path().join("cache/peer/p1/files");
            std::fs::create_dir_all(&files).unwrap();
            std::fs::write(files.join("a"), "x").unwrap();
            pool.revoke("peer", Some(PoolRight::Uses)).await.unwrap();
            assert!(files.join("a").is_file());
            if by_peer {
                pool.revoked_by_peer(&peer, PoolRight::Serves);
                for _ in 0..500 {
                    if !dir.path().join("cache/peer").exists() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            } else {
                pool.revoke("peer", Some(PoolRight::Serves)).await.unwrap();
            }
            assert!(!dir.path().join("cache/peer").exists());
        }
    }

    #[tokio::test]
    async fn revoking_uses_takes_back_the_approvals_and_the_notice() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join("pool");
        std::fs::create_dir_all(&dir).unwrap();
        let project = tempfile::tempdir().unwrap();
        let (pool, peer) = recorded_pool(&dir, false, true);
        snapshot::record_approved(data.path(), "peer", project.path()).unwrap();
        assert!(pool.first_use(&peer).is_some());
        pool.revoke("peer", Some(PoolRight::Uses)).await.unwrap();
        let record = snapshot::mapping(data.path(), "peer", project.path()).unwrap();
        assert!(!record.approved);
        assert!(pool.first_use(&peer).is_some());
    }
}
