//! The pool listener: open only while worker mode is on. A computer that connects has one way to
//! say who it is, the first message of a Noise handshake with this computer's key (`Noise_IK`).
//! One whose own key is not paired with the right `serves` gets no answer and is closed like any
//! stranger. Until a computer is recognised it is held to the admission bounds of the remote TLS
//! listener ([`Gate`]): the handshake rate, the pre-auth pool and its time limit.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Weak};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::extract::ws::{WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::get;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use imperium_protocol::methods::PoolRight;
use imperium_remote_proto::keys::NoiseKeypair;
use imperium_remote_proto::limits::MAX_NOISE_MESSAGE;
use imperium_remote_proto::noise::{Mode, Responder};
use tokio::sync::watch;
use tower_service::Service;

use super::audit::Event;
use super::channel::{Frames, Link, Message};
use super::client::PATH;
use super::desk::Desk;
use super::pairing::{MAX_AUDITED_REFUSALS, own_tls};
use super::peers::Peer;
use super::{Pool, PoolError, bind_lan, is_lan};
use crate::DaemonState;
use crate::remote_tls::AdmissionParams;
use crate::remote_tls::gate::{Arrival, Gate, Phase, Slot};
use crate::tls_listener::TlsServer;

/// The open listener. Dropping it stops accepting and closes every connection whose computer is not
/// recognised yet; its channels are closed by the pool.
pub(super) struct Listening {
    pub(super) address: SocketAddr,
    _gate: Gate,
}

/// What every connection needs.
struct Door {
    /// Weak: the listener's tasks must not keep a daemon alive.
    daemon: Weak<DaemonState>,
    pool: Arc<Pool>,
    key: Arc<NoiseKeypair>,
    tls: TlsServer,
    refused: AtomicU32,
}

/// Listens on `address` for the paired computers that may send work here.
pub(super) async fn open(
    daemon: &Arc<DaemonState>,
    pool: &Arc<Pool>,
    address: SocketAddr,
) -> Result<Listening, PoolError> {
    let (listener, bound) = bind_lan(address).await?;
    let door = Arc::new(Door {
        daemon: Arc::downgrade(daemon),
        pool: Arc::clone(pool),
        key: pool.own_key(daemon).await?,
        tls: own_tls(daemon)?,
        refused: AtomicU32::new(0),
    });
    let gate = Gate::open(listener, AdmissionParams::default(), move |arrival| {
        connection(arrival, Arc::clone(&door))
    });
    Ok(Listening {
        address: bound,
        _gate: gate,
    })
}

/// One connection on its way to an upgrade.
#[derive(Clone)]
struct Visit {
    door: Arc<Door>,
    from: SocketAddr,
    slot: Arc<Slot>,
    phase: watch::Receiver<Phase>,
}

async fn connection(arrival: Arrival, door: Arc<Door>) {
    let Arrival {
        stream,
        from,
        slot,
        phase,
    } = arrival;
    if !is_lan(from.ip()) {
        return;
    }
    let Ok(stream) = door.tls.acceptor().accept(stream).await else {
        return;
    };
    let app: Router = Router::new().route(PATH, get(upgrade)).with_state(Visit {
        door,
        from,
        slot,
        phase,
    });
    let service = service_fn(move |request: hyper::Request<Incoming>| {
        let mut app = app.clone();
        async move { app.call(request.map(Body::new)).await }
    });
    // Admission ends one that takes too long.
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    let _ = connection.await;
}

async fn upgrade(State(visit): State<Visit>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(MAX_NOISE_MESSAGE)
        .max_frame_size(MAX_NOISE_MESSAGE)
        .on_upgrade(move |socket| async move {
            let Visit {
                door,
                from,
                slot,
                mut phase,
            } = visit;
            // The time limit of admission runs on until the computer is recognised.
            let known = tokio::select! {
                known = recognise(&door, socket) => known,
                _ = phase.wait_for(|now| *now == Phase::Closed) => None,
            };
            match known {
                Some((peer, link)) if slot.authenticated() => {
                    let pool = Arc::clone(&door.pool);
                    let desk = Desk::new(
                        Weak::clone(&door.daemon),
                        Arc::clone(&pool),
                        Some(slot),
                        peer.id.clone(),
                    );
                    pool.open_channel(peer, PoolRight::Serves, link, Some(desk));
                }
                _ => door.refuse(from),
            }
        })
}

/// The paired computer at the other end, once it has shown that it is there; `None` for anyone
/// else. Nothing is said to a key that may not send work here.
async fn recognise(door: &Door, mut socket: WebSocket) -> Option<(Peer, Link<WebSocket>)> {
    let first = socket.next_frame().await?;
    let handshake = Responder::read(Mode::Bound, &door.key, None, &first).ok()?;
    let peer = door.pool.peers.serving(&handshake.remote_static())?;
    let (noise, reply) = handshake.accept().ok()?;
    if !socket.send_frame(reply).await {
        return None;
    }
    let mut link = Link { socket, noise };
    // The first handshake message can be a replay; only a message under the session's own keys
    // shows that the other computer is there.
    // That message is its first beat, which is answered like any later one.
    match link.hear().await? {
        Message::Beat { seq } if link.noise.is_confirmed() => link
            .say(&Message::Ack { seq })
            .await
            .then_some((peer, link)),
        _ => None,
    }
}

impl Door {
    fn refuse(&self, from: SocketAddr) {
        if self.refused.fetch_add(1, Ordering::Relaxed) < MAX_AUDITED_REFUSALS {
            let note = format!("from {}", from.ip().to_canonical());
            self.pool
                .audit
                .record(Event::ConnectionRefused, None, Some(&note));
        }
    }
}
