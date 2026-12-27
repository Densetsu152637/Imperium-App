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

async fn serve(mut socket: WebSocket, daemon: Arc<DaemonState>, unfinished: OwnedSemaphorePermit) {
    let Ok(Some((admission, channel, first))) =
        timeout(HANDSHAKE_TIMEOUT, handshake(&mut socket, &daemon)).await
    else {
        return;
    };
    drop(unfinished);
    let announcements = daemon.announcements();
    let mut connection = Connection::restricted(Arc::clone(&daemon), admission.methods);
    connection.device = Some(admission.device.clone());
    let socket = NoiseSocket {
        socket,
        channel,
        first: Some(first),
    };
    // As on `/rpc`: a revocation ends the connection, even one that is stuck sending.
    tokio::select! {
        biased;
        () = daemon.devices().revoked(&admission.device) => {}
        () = crate::server::run_connection(socket, connection, announcements) => {}
    }
}

/// A paired phone's admission, its channel and its first request. `None` when the connection is
/// over: refused, broken, or a pairing, which records the phone and ends.
async fn handshake(
    socket: &mut WebSocket,
    daemon: &Arc<DaemonState>,
) -> Option<(Admission, Channel, String)> {
    let message = frame(socket).await?;
    let devices = daemon.devices();
    let key = match devices.noise_key(daemon.secrets().as_ref()) {
        Ok(key) => key,
        Err(error) => {
            tracing::error!(%error, "the phone listener has no Noise key");
            return None;
        }
    };
    if let Ok(responder) = Responder::read(Mode::Bound, &key, None, &message) {
        let remote = hex(&responder.remote_static().0);
        let Some(admission) = devices.admit_key(&remote) else {
            return refuse(socket).await;
        };
        let (mut channel, reply) = responder.accept().ok()?;
        channel.set_send_cap(MAX_LARGE_REASSEMBLED);
        send(socket, reply).await?;
        // Message 1 can be replayed: only a decrypted message shows the phone holds the key.
        let first = text(socket, &mut channel).await?;
        return Some((admission, channel, first));
    }
    let Some(secret) = devices.live_secret() else {
        return refuse(socket).await;
    };
    let psk = secret.derive_direct();
    let Ok(responder) = Responder::read(Mode::Pairing(&psk), &key, None, &message) else {
        devices.handshake_failed();
        return refuse(socket).await;
    };
    let remote = hex(&responder.remote_static().0);
    let (mut channel, reply) = responder.accept().ok()?;
    send(socket, reply).await?;
    let hello = text(socket, &mut channel).await?;
    let name = serde_json::from_str::<serde_json::Value>(&hello)
        .ok()?
        .get("name")?
        .as_str()?
        .to_string();
    let Some(id) = devices.pair_key(&secret, &remote, &name) else {
        return refuse(socket).await;
    };
    let answer = serde_json::json!({ "device_id": id }).to_string();
    for part in channel.seal(answer.as_bytes()).ok()? {
        send(socket, part).await?;
    }
    let _ = socket.send(Message::Close(None)).await;
    None
}

async fn refuse<T>(socket: &mut WebSocket) -> Option<T> {
    let frame = CloseFrame {
        code: UNPAIRED,
        reason: "not paired".into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
    None
}

async fn send(socket: &mut WebSocket, frame: Vec<u8>) -> Option<()> {
    socket.send(Message::Binary(frame.into())).await.ok()
}

async fn frame(socket: &mut WebSocket) -> Option<Vec<u8>> {
    loop {
        match socket.recv().await?.ok()? {
            Message::Binary(frame) => return Some(frame.to_vec()),
            Message::Ping(_) | Message::Pong(_) => {}
            _ => return None,
        }
    }
}

/// The next whole message. Safe to cancel: the parts read so far stay in the channel.
async fn text(socket: &mut WebSocket, channel: &mut Channel) -> Option<String> {
    loop {
        let part = frame(socket).await?;
        if let Some(message) = channel.open(&part).ok()? {
            return std::str::from_utf8(&message).ok().map(str::to_string);
        }
    }
}

/// The daemon's protocol over a Noise channel.
struct NoiseSocket {
    socket: WebSocket,
    channel: Channel,
    first: Option<String>,
}

impl RpcSocket for NoiseSocket {
    async fn receive(&mut self) -> Option<Result<Message, axum::Error>> {
        let message = match self.first.take() {
            Some(first) => first,
            None => text(&mut self.socket, &mut self.channel).await?,
        };
        Some(Ok(Message::Text(message.into())))
    }

    async fn transmit(&mut self, message: Message) -> bool {
        let Message::Text(message) = message else {
            return self.socket.send(message).await.is_ok();
        };
        let Ok(parts) = self.channel.seal(message.as_str().as_bytes()) else {
            return false;
        };
        for part in parts {
            if send(&mut self.socket, part).await.is_none() {
                return false;
            }
        }
        true
    }
}
