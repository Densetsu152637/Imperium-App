//! The connection between two paired computers: a Noise session inside one WebSocket. It says
//! that both are there, what the one that takes work reports of itself and where it listens, and
//! that a right was taken back; one the pool listener opened also carries the other computer's
//! requests to a [`Desk`]. A message is data for the pool alone; none of it reaches the daemon's
//! dispatcher, and a frame that is not one of [`Message`] (a call of the daemon's protocol, say)
//! ends the channel unanswered.

use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::ws::{self, WebSocket};
use futures_util::{SinkExt, StreamExt};
use imperium_protocol::methods::PoolWorkerReport;
use imperium_remote_proto::noise::Channel;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, timeout, timeout_at};
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::{WebSocketStream, tungstenite};

use super::TELL;
use super::desk::{Desk, notice};
use super::requests::{Outbox, outgoing};

/// How often each side says it is there.
pub(super) const BEAT: Duration = Duration::from_secs(10);
/// How many of the other side's beats may be missed in a row before the channel is given up.
const MAX_MISSED: u32 = 3;

/// The connecting side's WebSocket.
pub(super) type Client = WebSocketStream<TlsStream<TcpStream>>;

/// One WebSocket's binary messages, on either side of it.
pub(super) trait Frames: Send + 'static {
    /// Whether the frames travel through the internet relay and not the local network.
    const OVER_RELAY: bool = false;
    /// Whether the frame was sent.
    fn send_frame(&mut self, frame: Vec<u8>) -> impl Future<Output = bool> + Send;
    /// The next frame, `None` when the connection ended or sent anything else.
    fn next_frame(&mut self) -> impl Future<Output = Option<Vec<u8>>> + Send;
    /// Tells the other end that this side closes the connection. Dropping a socket alone does not
    /// say so while another handle to it is open: on Windows a program started by this process
    /// (`nvidia-smi` for the activity reading, say) holds a copy of it until it ends.
    fn close(&mut self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}

impl Frames for WebSocket {
    async fn send_frame(&mut self, frame: Vec<u8>) -> bool {
        self.send(ws::Message::Binary(frame.into())).await.is_ok()
    }

    async fn close(&mut self) {
        // A connection that already ended has nothing to be told.
        let _ = SinkExt::close(self).await;
    }

    async fn next_frame(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.recv().await? {
                Ok(ws::Message::Binary(frame)) => return Some(frame.to_vec()),
                Ok(ws::Message::Ping(_) | ws::Message::Pong(_)) => {}
                _ => return None,
            }
        }
    }
}

impl Frames for Client {
    async fn send_frame(&mut self, frame: Vec<u8>) -> bool {
        self.send(tungstenite::Message::Binary(frame.into()))
            .await
            .is_ok()
    }

    async fn close(&mut self) {
        let _ = SinkExt::close(self).await;
    }

    async fn next_frame(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.next().await? {
                Ok(tungstenite::Message::Binary(frame)) => return Some(frame.to_vec()),
                Ok(tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_)) => {}
                _ => return None,
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Message {
    /// The connecting computer, first of all.
    Hello {
        name: String,
        /// Its relay key, hex, when it pools through the relay.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relay_key: Option<String>,
    },
    /// The answer: the pairing is recorded.
    Paired {
        name: String,
        /// A ticket to reach this computer through the relay, hex.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relay_ticket: Option<String>,
    },
    /// The sender is there. Its beats count up from 1 on each channel.
    Beat { seq: u64 },
    /// The answer to that beat, sent at once: both directions work.
    Ack { seq: u64 },
    /// Only from the computer that takes work: its hardware, models, load and availability.
    Report(Box<PoolWorkerReport>),
    /// Only from the computer that takes work: where it listens now.
    Addresses { addresses: Vec<SocketAddr> },
    /// The sender took back the right this channel stands for.
    Revoked,
    /// The answer: the receiver dropped its half.
    Dropped,
    /// A JSON-RPC message: a request to the side that takes work, or its answer or notice.
    Rpc { message: serde_json::Value },
}

/// What a message told, for whoever holds the channel.
#[derive(Debug)]
pub(super) enum News {
    /// The other side is there.
    Heard,
    /// It answered this side's latest beat after this long.
    RoundTrip(Duration),
    Report(Box<PoolWorkerReport>),
    Addresses(Vec<SocketAddr>),
}

/// A WebSocket with the Noise session in it.
pub(super) struct Link<S> {
    pub(super) socket: S,
    pub(super) noise: Channel,
}

impl<S: Frames> Link<S> {
    /// Sends `message`; `false` when it could not be sent within [`TELL`].
    pub(super) async fn say(&mut self, message: &Message) -> bool {
        let sealed = serde_json::to_vec(message)
            .ok()
            .and_then(|text| self.noise.seal(&text).ok());
        let Some(frames) = sealed else {
            return false;
        };
        let socket = &mut self.socket;
        let sending = async move {
            for frame in frames {
                if !socket.send_frame(frame).await {
                    return false;
                }
            }
            true
        };
        timeout(TELL, sending).await.unwrap_or(false)
    }

    /// Ends the connection so that the other side learns of it at once, within [`TELL`].
    pub(super) async fn close(&mut self) {
        let _ = timeout(TELL, self.socket.close()).await;
    }

    /// The next message, `None` when the connection ended or did not hold to the protocol.
    pub(super) async fn hear(&mut self) -> Option<Message> {
        loop {
            let frame = self.socket.next_frame().await?;
            if let Some(text) = self.noise.open(&frame).ok()? {
                return serde_json::from_slice(&text).ok();
            }
        }
    }

    /// Tells the other computer that the right is gone; whether it dropped its half.
    async fn say_revoked(&mut self) -> bool {
        if !self.say(&Message::Revoked).await {
            return false;
        }
        let answer = async {
            loop {
                match self.hear().await {
                    // Both sides may take it back at once.
                    Some(Message::Dropped | Message::Revoked) => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
        };
        timeout(TELL, answer).await.unwrap_or(false)
    }
}

/// Why a channel closed.
#[derive(Debug, Clone, Copy)]
pub(super) enum End {
    Revoked,
    RevokedByPeer,
    Replaced,
    /// The other side missed [`MAX_MISSED`] beats.
    Silent,
    Lost,
}

impl End {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            End::Revoked => "revoked here",
            End::RevokedByPeer => "revoked by the other computer",
            End::Replaced => "closed here: replaced by a newer connection, or worker mode is off",
            End::Silent => "the other computer missed 3 beats",
            End::Lost => "the connection ended",
        }
    }
}

/// Closes a channel whose right is already gone: tells the other computer and waits for its
/// answer, since a link dropped straight after a send can lose the message. A revocation waiting
/// on `closing` is answered with whether the other computer dropped its half.
pub(super) async fn tell_revoked<S: Frames>(
    mut link: Link<S>,
    mut closing: oneshot::Receiver<oneshot::Sender<bool>>,
) -> End {
    let told = link.say_revoked().await;
    link.close().await;
    drop(link);
    if let Ok(answer) = closing.try_recv() {
        let _ = answer.send(told);
    }
    End::Revoked
}

/// What the report being read says, once it is read; none is being read after that.
async fn read(
    reading: &mut Option<JoinHandle<Option<PoolWorkerReport>>>,
) -> Option<PoolWorkerReport> {
    let Some(job) = reading else {
        return std::future::pending().await;
    };
    let report = job.await.ok().flatten();
    *reading = None;
    report
}

/// Holds `link` open until `closing` says to close it, the other side does, or it falls silent.
/// It is closed when this returns. `drop_half` runs when the other side takes the right back, and
/// says whether this side's half is gone for good, which is what the other side is then told.
/// Requests are answered by `desk`; on a channel without one, a request ends it.
/// `listening` says where this computer takes connections, which the other side is told on a beat
/// when it changed. `news` gets what the other side says and answers whether it may say that.
pub(super) async fn hold<S: Frames>(
    mut link: Link<S>,
    mut closing: oneshot::Receiver<oneshot::Sender<bool>>,
    drop_half: impl FnOnce() -> bool + Send,
    mut desk: Option<Desk>,
    mut outbox: Option<Outbox>,
    mut listening: impl FnMut() -> Vec<SocketAddr> + Send,
    mut news: impl FnMut(News) -> bool + Send,
) -> End {
    let mut beat = tokio::time::interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    let (mut last_seq, mut last_sent) = (0, heard);
    let mut told_addresses = Vec::new();
    let mut told_report = None;
    // The report being read, off this task: a slow one must not keep the channel from closing.
    let mut reading = None;
    loop {
        tokio::select! {
            biased;
            close = &mut closing => {
                let Ok(answer) = close else {
                    link.close().await;
                    return End::Replaced;
                };
                let told = link.say_revoked().await;
                link.close().await;
                drop(link);
                let _ = answer.send(told);
                return End::Revoked;
            }
            // Before the messages, so that a flood of them cannot keep this side from beating.
            _ = beat.tick() => {
                last_seq += 1;
                last_sent = Instant::now();
                if !link.say(&Message::Beat { seq: last_seq }).await {
                    return End::Lost;
                }
                if reading.is_none() {
                    reading = desk
                        .as_ref()
                        .map(|desk| tokio::task::spawn_blocking(desk.report()));
                }
                let addresses = listening();
                if !addresses.is_empty() && addresses != told_addresses {
                    told_addresses.clone_from(&addresses);
                    if !link.say(&Message::Addresses { addresses }).await {
                        return End::Lost;
                    }
                }
            }
            // On connect, then whenever it changed.
            report = read(&mut reading) => {
                if let Some(report) = report
                    && told_report.as_ref() != Some(&report)
                {
                    told_report = Some(report.clone());
                    if !link.say(&Message::Report(Box::new(report))).await {
                        return End::Lost;
                    }
                }
            }
            message = timeout_at(heard + BEAT * MAX_MISSED, link.hear()) => {
                let told = match message {
                    Err(_) => return End::Silent,
                    Ok(Some(Message::Beat { seq })) => {
                        if !link.say(&Message::Ack { seq }).await {
                            return End::Lost;
                        }
                        News::Heard
                    }
                    Ok(Some(Message::Ack { seq })) if seq == last_seq => {
                        News::RoundTrip(last_sent.elapsed())
                    }
                    // A late answer to an earlier beat.
                    Ok(Some(Message::Ack { seq })) if seq < last_seq => News::Heard,
                    Ok(Some(Message::Report(report))) => News::Report(report),
                    Ok(Some(Message::Addresses { addresses })) => News::Addresses(addresses),
                    Ok(Some(Message::Rpc { message })) => {
                        if let Some(desk) = &mut desk {
                            if !desk.calls.take(&message) {
                                let message = desk.answer(message);
                                if !link.say(&Message::Rpc { message }).await {
                                    return End::Lost;
                                }
                            }
                        } else if !outbox.as_ref().is_some_and(|outbox| outbox.route(message)) {
                            // Only replies to this side's requests: it takes none itself.
                            return End::Lost;
                        }
                        News::Heard
                    }
                    Ok(Some(Message::Revoked)) => {
                        if drop_half() {
                            link.say(&Message::Dropped).await;
                        }
                        link.close().await;
                        return End::RevokedByPeer;
                    }
                    _ => return End::Lost,
                };
                if !news(told) {
                    return End::Lost;
                }
                heard = Instant::now();
                if let Some(desk) = &desk {
                    desk.calls.renew();
                }
            }
            message = notice(&mut desk) => {
                if !link.say(&Message::Rpc { message }).await {
                    return End::Lost;
                }
            }
            message = outgoing(&mut outbox) => {
                if !link.say(&Message::Rpc { message }).await {
                    return End::Lost;
                }
            }
        }
    }
}
