//! The connecting side: opens the channel to each computer this one sends work to, and opens it
//! again when it is lost, at the addresses the pairing gave and those the other computer reported
//! since. It connects to nothing the user did not pair as such, and only on the local network.
//!
//! This side is always the client. What comes back is read as [`super::channel::Message`] and
//! nothing else, so the other computer has no way to make a call here.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use imperium_protocol::methods::PoolRight;
use imperium_remote_proto::keys::NoiseKeypair;
use imperium_remote_proto::limits::MAX_NOISE_MESSAGE;
use imperium_remote_proto::noise::{Initiator, Mode};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use super::channel::{Client, Frames, Link};
use super::peers::Peer;
use super::{Pool, PoolError, is_lan, lock};
use crate::DaemonState;
use crate::tls_listener;

/// The one path a pool listener serves.
pub(super) const PATH: &str = "/pool";
/// How long the two computers have to prove to each other who they are.
pub(super) const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long one address is tried.
const CONNECT: Duration = Duration::from_secs(3);

/// Opens the channels to the computers this one sends work to, and keeps them open. For the
/// daemon's start; pairing opens a new computer's channel itself.
pub fn start(daemon: &Arc<DaemonState>) -> Result<(), PoolError> {
    let pool = super::of(daemon)?;
    for peer in pool.peers.list() {
        if peer.uses {
            keep(&pool, peer.id);
        }
    }
    Ok(())
}

/// Tries to reach the computer `id` until it is reached or no longer one to send work to. Once
/// for each computer: a second call while the first tries does nothing.
pub(super) fn keep(pool: &Arc<Pool>, id: String) {
    if !lock(&pool.reaching).insert(id.clone()) {
        return;
    }
    let pool = Arc::clone(pool);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(pool.wait_to_reach(&id)).await;
            let Some(peer) = pool.to_reach(&id) else {
                return;
            };
            match reach(&pool, &peer).await {
                Ok(link) => {
                    // First, since a channel that ends at once asks for a new attempt.
                    lock(&pool.reaching).remove(&id);
                    pool.open_channel(peer, PoolRight::Uses, link, None);
                    pool.send_owed(&id).await;
                    return;
                }
                Err(why) => {
                    // The local network first; the relay only when that does not reach it.
                    #[cfg(feature = "pool-relay")]
                    if let Ok(link) = super::relay::reach(&pool, &peer).await {
                        lock(&pool.reaching).remove(&id);
                        super::relay::keep_relayed(&pool, peer, link);
                        return;
                    }
                    tracing::debug!(peer = %id, %why, "could not reach a paired computer");
                    pool.count_failure(&id);
                }
            }
        }
    });
}

impl Pool {
    /// Tells the computer `id` what it is owed about tasks taken from it while it was gone.
    async fn send_owed(&self, id: &str) {
        let Some(requester) = self.requester(id, PoolRight::Uses) else {
            return;
        };
        let owed = lock(&self.handoffs).connected(id);
        for request in owed {
            // A worker that is lost again ends the task with its lease.
            if let Ok(mut reply) = requester.send(&request).await {
                let _ = reply.next().await;
            }
        }
    }

    /// The computer `id` while there is still a channel to open to it; otherwise its task is
    /// over. Looked at and crossed off under one lock, so a channel that ends at the same moment
    /// finds either this task or room for a new one.
    fn to_reach(&self, id: &str) -> Option<Peer> {
        let channels = lock(&self.channels);
        let is_open = channels
            .iter()
            .any(|channel| channel.peer == id && channel.right == PoolRight::Uses);
        let peer = self
            .peers
            .with(id, PoolRight::Uses)
            .filter(|_| !is_open && self.owner.strong_count() > 0);
        if peer.is_none() {
            lock(&self.reaching).remove(id);
        }
        peer
    }
}

/// A channel to `peer`, once each side has proven that it holds the key the pairing recorded.
pub(super) async fn reach(pool: &Arc<Pool>, peer: &Peer) -> Result<Link<Client>, String> {
    let key = {
        let daemon = pool.owner.upgrade().ok_or("this daemon is stopping")?;
        pool.own_key(&daemon)
            .await
            .map_err(|error| error.to_string())?
    };
    let pin = peer.tls_pin.as_deref().ok_or("its record has no TLS pin")?;
    let socket = connect(pin, &peer.addresses).await?;
    timeout(HANDSHAKE, prove(&key, peer, socket))
        .await
        .ok()
        .flatten()
        .ok_or_else(|| "it did not prove that it is the paired computer".to_string())
}

/// The handshake of every connection after the pairing: `Noise_IK` with the recorded key.
async fn prove(key: &NoiseKeypair, peer: &Peer, mut socket: Client) -> Option<Link<Client>> {
    let worker = peer.noise_key()?;
    let (handshake, first) = Initiator::start(Mode::Bound, key, &worker, None).ok()?;
    if !socket.send_frame(first).await {
        return None;
    }
    let reply = socket.next_frame().await?;
    let noise = handshake.finish(&reply).ok()?;
    Some(Link { socket, noise })
}

/// A WebSocket to the first of `addresses` that answers with the TLS key `pin`; otherwise why the
/// last one did not. The pin is checked in the TLS handshake, so nothing is asked of a computer
/// that has another key.
pub(super) async fn connect(pin: &str, addresses: &[SocketAddr]) -> Result<Client, String> {
    let config = tls_listener::spki_pinned_client_config(pin, &[&rustls::version::TLS13]);
    let tls = TlsConnector::from(config);
    let mut why = "it has no known address".to_string();
    for address in addresses.iter().filter(|address| is_lan(address.ip())) {
        why = match timeout(CONNECT, open(&tls, *address)).await {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(error)) => format!("{address}: {error}"),
            Err(_) => format!("{address}: no answer"),
        };
    }
    Err(why)
}

async fn open(tls: &TlsConnector, address: SocketAddr) -> Result<Client, String> {
    let tcp = TcpStream::connect(address)
        .await
        .map_err(|error| error.to_string())?;
    let stream = tls
        .connect(ServerName::from(address.ip()), tcp)
        .await
        .map_err(|error| error.to_string())?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_NOISE_MESSAGE))
        .max_frame_size(Some(MAX_NOISE_MESSAGE));
    tokio_tungstenite::client_async_with_config(
        format!("wss://{address}{PATH}"),
        stream,
        Some(config),
    )
    .await
    .map(|(socket, _)| socket)
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;
