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
//! side takes the right away, the network drops it or a daemon stops. It carries only that.
//!
//! With worker mode on ([`worker`], off until the user turns it on) this computer listens for the
//! paired ones with the right `serves` ([`listener`]) and answers their few `pool.*` requests
//! ([`desk`]). No call of the daemon's protocol can arrive on any channel, so a paired computer
//! cannot act on this one through it. Nothing here opens a connection by itself, and nothing goes
//! past the local network ([`is_lan`]).

mod audit;
mod availability;
mod channel;
mod desk;
mod listener;
mod pairing;
mod peers;
mod worker;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use imperium_config::{SecretError, SecretName, SecretStore};
use imperium_protocol::methods::{PoolPeer, PoolRight};
use imperium_remote_proto::keys::{KEY_LEN, NoiseKeypair};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::DaemonState;
use crate::tls_listener::TlsError;
use audit::{About, Audit, Event};
use desk::Desk;
pub use pairing::{CODE_LIFETIME, PairingCode, accept, begin};
use peers::{Peer, Peers};
pub use worker::{enable, pause, resume, status};

/// The secret that holds this computer's Noise private key.
const KEY_SECRET: &str = "imperium.remote.noise";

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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
}

/// One daemon's side of the pool.
pub struct Pool {
    peers: Peers,
    audit: Audit,
    key: Mutex<Option<Arc<NoiseKeypair>>>,
    /// The code that waits to be used; at most one.
    offer: Mutex<Option<pairing::OpenOffer>>,
    channels: Mutex<Vec<OpenChannel>>,
    last_number: Mutex<u64>,
    worker: worker::Worker,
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
    let pool = Arc::new(Pool {
        peers: Peers::load(dir.join("peers.json"))?,
        audit: Audit::new(dir),
        key: Mutex::new(None),
        offer: Mutex::new(None),
        channels: Mutex::new(Vec::new()),
        last_number: Mutex::new(0),
        worker: worker::Worker::default(),
    });
    pools.push((owner, Arc::clone(&pool)));
    Ok(pool)
}

impl Pool {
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
        let failed = |error: SecretError| PoolError::Key(error.to_string());
        let name = SecretName::internal(KEY_SECRET);
        let key = match secrets.load(&name).map_err(failed)? {
            Some(stored) => {
                let private: [u8; KEY_LEN] = URL_SAFE_NO_PAD
                    .decode(stored)
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or_else(|| PoolError::Key("it does not hold a key".into()))?;
                NoiseKeypair::from_private(&private)
            }
            None => {
                let key = NoiseKeypair::generate();
                let private = URL_SAFE_NO_PAD.encode(key.private_bytes().as_slice());
                secrets.store(&name, &private).map_err(failed)?;
                key
            }
        };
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

    /// Keeps `link` open as the channel of `peer` for `right`, in place of an earlier one. One
    /// from the pool listener has a `desk`, which answers its requests.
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
        let number = self.next_number();
        let (close, closing) = oneshot::channel();
        // Dropping the earlier one's `close` ends it without a word to the peer.
        drop(self.take_channel(&peer.id, right));
        lock(&self.channels).push(OpenChannel {
            number,
            peer: peer.id.clone(),
            right,
            through_listener: desk.is_some(),
            close,
        });
        let pool = Arc::clone(self);
        tokio::spawn(async move {
            let audit = |event, note| pool.audit.record(event, Some(about(&peer, right)), note);
            audit(Event::ChannelOpened, None);
            let end = if !pool.peers.has(&peer.id, right) {
                // Revoked while the pairing was finishing: the other side has its half by now.
                channel::tell_revoked(link, closing).await
            } else if desk.is_some() && !pool.worker.is_on() {
                channel::End::Replaced
            } else {
                let drop_half = || pool.revoked_by_peer(&peer, right);
                channel::hold(link, closing, drop_half, desk).await
            };
            audit(Event::ChannelClosed, Some(end.as_str()));
            lock(&pool.channels).retain(|channel| channel.number != number);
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

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::MemorySecrets;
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
        Pool {
            peers: Peers::load(dir.join("peers.json")).unwrap(),
            audit: Audit::new(dir.to_path_buf()),
            key: Mutex::new(None),
            offer: Mutex::new(None),
            channels: Mutex::new(Vec::new()),
            last_number: Mutex::new(0),
            worker: worker::Worker::default(),
        }
    }

    #[test]
    fn the_key_is_made_once_and_a_damaged_one_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = MemorySecrets::new();
        let made = pool(dir.path()).key(&secrets).unwrap().public();
        assert_eq!(pool(dir.path()).key(&secrets).unwrap().public(), made);

        let name = SecretName::internal(KEY_SECRET);
        secrets.store(&name, "not a key").unwrap();
        assert!(matches!(
            pool(dir.path()).key(&secrets),
            Err(PoolError::Key(_))
        ));
        assert_eq!(secrets.load(&name).unwrap().as_deref(), Some("not a key"));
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
}
