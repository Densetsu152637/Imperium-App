//! `/noise`: a phone's WebSocket with a Noise session inside, in binary frames. A paired phone
//! opens it with `IK`; a new one once with `IKpsk1` under the pairing link's secret, and is
//! recorded only when its first transport message decrypts. An unknown or revoked key, a wrong
//! secret and an expired one close with [`UNPAIRED`]. Keys and secrets are never logged.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use imperium_api::encoding::hex;
use imperium_remote_proto::keys::Addr;
use imperium_remote_proto::limits::{MAX_LARGE_REASSEMBLED, MAX_NOISE_MESSAGE};
use imperium_remote_proto::noise::{Channel, Mode, Responder};
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::timeout;

use super::{Admission, host_allowed, misdirected};
use crate::server::RpcSocket;
use crate::{Connection, DaemonState};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Handshakes that may be unfinished at once; a further upgrade is refused.
pub(super) const MAX_UNFINISHED: usize = 8;
/// The close code of a key or pairing secret that is not (or no longer) accepted.
const UNPAIRED: u16 = 4401;

pub(super) async fn upgrade(
    State(daemon): State<Arc<DaemonState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !host_allowed(&headers) {
        return misdirected();
    }
    let Ok(unfinished) = daemon.devices().handshakes().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.max_message_size(MAX_NOISE_MESSAGE)
        .max_frame_size(MAX_NOISE_MESSAGE)
        .on_upgrade(move |socket| serve(socket, daemon, unfinished))
}

async fn serve(socket: WebSocket, daemon: Arc<DaemonState>, unfinished: OwnedSemaphorePermit) {
    session(socket, daemon, unfinished, None).await;
}

/// A phone the relay forwards: the daemon's address there, and whether the relay saw a pairing
/// ticket. The claim only picks the handshake, which proves it.
pub(crate) struct Relayed {
    pub(crate) addr: Addr,
    pub(crate) pairing: bool,
}

/// What carries a session's Noise messages: the phone listener's WebSocket, or a peer of the
/// relay link.
pub(crate) trait Frames: Send {
    /// The next Noise message. Safe to cancel.
    fn frame(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
    fn send(&mut self, frame: Vec<u8>) -> impl Future<Output = Option<()>> + Send;
    /// A ping or close of the protocol server, outside the channel.
    fn control(&mut self, message: Message) -> impl Future<Output = bool> + Send;
    /// Ends the session of a key or secret that is not accepted.
    fn refuse(&mut self) -> impl Future<Output = ()> + Send;
    fn close(&mut self) -> impl Future<Output = ()> + Send;
}

impl Frames for WebSocket {
    async fn frame(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.recv().await?.ok()? {
                Message::Binary(frame) => return Some(frame.to_vec()),
                Message::Ping(_) | Message::Pong(_) => {}
                _ => return None,
            }
        }
    }

    async fn send(&mut self, frame: Vec<u8>) -> Option<()> {
        WebSocket::send(self, Message::Binary(frame.into()))
            .await
            .ok()
    }

    async fn control(&mut self, message: Message) -> bool {
        WebSocket::send(self, message).await.is_ok()
    }

    async fn refuse(&mut self) {
        let frame = CloseFrame {
            code: UNPAIRED,
            reason: "not paired".into(),
        };
        let _ = WebSocket::send(self, Message::Close(Some(frame))).await;
    }

    async fn close(&mut self) {
        let _ = WebSocket::send(self, Message::Close(None)).await;
    }
}

/// [`serve`] for a phone that came through the relay.
pub(crate) async fn serve_relayed(
    peer: impl Frames,
    daemon: Arc<DaemonState>,
    unfinished: OwnedSemaphorePermit,
    relayed: Relayed,
) {
    session(peer, daemon, unfinished, Some(relayed)).await;
}

async fn session<S: Frames>(
    mut socket: S,
    daemon: Arc<DaemonState>,
    unfinished: OwnedSemaphorePermit,
    relayed: Option<Relayed>,
) {
    let Ok(Some((admission, channel, first))) = timeout(
        HANDSHAKE_TIMEOUT,
        handshake(&mut socket, &daemon, relayed.as_ref()),
    )
    .await
    else {
        socket.close().await;
        return;
    };
    drop(unfinished);
    let announcements = daemon.announcements();
    let mut connection = Connection::restricted(Arc::clone(&daemon), admission.methods);
    connection.device = Some(admission.device.clone());
    let mut socket = NoiseSocket {
        socket,
        channel,
        first: Some(first),
        phone: (Arc::clone(&daemon), admission.device.clone()),
    };
    // A bound ticket near its end is replaced, over the channel only this phone can read.
    if let Some(ticket) = crate::remote::link::ticket_key(&daemon)
        .and_then(|key| daemon.devices().ticket_for(&admission.device, &key, false))
    {
        let notice = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "relay.ticket",
            "params": { "ticket": ticket },
        });
        if !(&mut socket)
            .transmit(Message::Text(notice.to_string().into()))
            .await
        {
            return;
        }
    }
    // The key sealed push titles are opened with, only while remote access is on.
    if crate::remote::link::ticket_key(&daemon).is_some()
        && let Some(notice) = crate::remote::push::key_notice(&daemon, &admission.device)
        && !(&mut socket).transmit(Message::Text(notice.into())).await
    {
        return;
    }
    // As on `/rpc`: a revocation ends the connection, even one that is stuck sending.
    tokio::select! {
        biased;
        () = daemon.devices().revoked(&admission.device) => {}
        () = crate::server::run_connection(&mut socket, connection, announcements) => {}
    }
    socket.socket.close().await;
}

/// A paired phone's admission, its channel and its first request. `None` when the connection is
/// over: refused, broken, or a pairing, which records the phone and ends.
async fn handshake<S: Frames>(
    socket: &mut S,
    daemon: &Arc<DaemonState>,
    relayed: Option<&Relayed>,
) -> Option<(Admission, Channel, String)> {
    let message = socket.frame().await?;
    let devices = daemon.devices();
    let key = match devices.noise_key(daemon.secrets().as_ref()) {
        Ok(key) => key,
        Err(error) => {
            tracing::error!(%error, "the phone listener has no Noise key");
            return None;
        }
    };
    let addr = relayed.map(|relayed| &relayed.addr);
    let bound = relayed.is_none_or(|relayed| !relayed.pairing);
    if bound && let Ok(responder) = Responder::read(Mode::Bound, &key, addr, &message) {
        let remote = hex(&responder.remote_static().0);
        let Some(admission) = devices.admit_key(&remote) else {
            return refuse(socket).await;
        };
        let (mut channel, reply) = responder.accept().ok()?;
        channel.set_send_cap(MAX_LARGE_REASSEMBLED);
        socket.send(reply).await?;
        // Message 1 can be replayed: only a decrypted message shows the phone holds the key.
        let first = text(socket, &mut channel).await?;
        return Some((admission, channel, first));
    }
    if relayed.is_some_and(|relayed| !relayed.pairing) {
        return refuse(socket).await;
    }
    let Some(secret) = devices.live_secret() else {
        return refuse(socket).await;
    };
    let psk = match addr {
        Some(addr) => secret.derive(addr).0,
        None => secret.derive_direct(),
    };
    let Ok(responder) = Responder::read(Mode::Pairing(&psk), &key, addr, &message) else {
        devices.handshake_failed();
        return refuse(socket).await;
    };
    let remote = hex(&responder.remote_static().0);
    let (mut channel, reply) = responder.accept().ok()?;
    socket.send(reply).await?;
    let hello = text(socket, &mut channel).await?;
    let hello = serde_json::from_str::<serde_json::Value>(&hello).ok()?;
    let name = hello.get("name")?.as_str()?;
    // Only a well-formed relay key is kept: tickets are signed for it.
    let relay_key = hello
        .get("relay_key")
        .and_then(|key| key.as_str())
        .filter(|key| super::relay_public(key).is_some());
    let Some(id) = devices.pair_key(&secret, &remote, relay_key, name) else {
        return refuse(socket).await;
    };
    let mut answer = serde_json::json!({ "device_id": id });
    if let Some(ticket) = crate::remote::link::ticket_key(daemon)
        .and_then(|signing| devices.ticket_for(&id, &signing, true))
    {
        answer["ticket"] = serde_json::Value::String(ticket);
    }
    let shown: String = name.chars().take(64).collect();
    daemon.announce(
        super::PAIRED_NOTICE,
        serde_json::json!({ "device_id": id, "name": shown }),
    );
    for part in channel.seal(answer.to_string().as_bytes()).ok()? {
        socket.send(part).await?;
    }
    socket.close().await;
    None
}

async fn refuse<T>(socket: &mut impl Frames) -> Option<T> {
    socket.refuse().await;
    None
}

/// The next whole message. Safe to cancel: the parts read so far stay in the channel.
async fn text(socket: &mut impl Frames, channel: &mut Channel) -> Option<String> {
    loop {
        let part = socket.frame().await?;
        if let Some(message) = channel.open(&part).ok()? {
            return std::str::from_utf8(&message).ok().map(str::to_string);
        }
    }
}

/// The daemon's protocol over a Noise channel.
struct NoiseSocket<S> {
    socket: S,
    channel: Channel,
    first: Option<String>,
    /// The daemon and the phone's device id.
    phone: (Arc<DaemonState>, String),
}

impl<S: Frames> RpcSocket for &mut NoiseSocket<S> {
    async fn receive(&mut self) -> Option<Result<Message, axum::Error>> {
        let this = &mut **self;
        let message = loop {
            let message = match this.first.take() {
                Some(first) => first,
                None => text(&mut this.socket, &mut this.channel).await?,
            };
            // The push handle stops here: it is the computer's own, not an RPC method.
            let (daemon, device) = &this.phone;
            if !crate::remote::push::take_handle(daemon, device, &message) {
                break message;
            }
        };
        Some(Ok(Message::Text(message.into())))
    }

    async fn transmit(&mut self, message: Message) -> bool {
        let Message::Text(message) = message else {
            return self.socket.control(message).await;
        };
        let Ok(parts) = self.channel.seal(message.as_str().as_bytes()) else {
            return false;
        };
        for part in parts {
            if self.socket.send(part).await.is_none() {
                return false;
            }
        }
        true
    }
}

impl super::Devices {
    /// The computer's Noise public key and a fresh one-time secret beside the live code, both as
    /// hex: what `phone.pair` with `noise` answers. For `imperium-phone-harness`, which shows a
    /// version 2 link without an RPC caller.
    pub fn noise_link(
        &self,
        secrets: &dyn imperium_config::SecretStore,
    ) -> Result<(String, String), String> {
        let key = hex(&self.noise_key(secrets)?.public().0);
        Ok((key, self.new_secret()))
    }
}
