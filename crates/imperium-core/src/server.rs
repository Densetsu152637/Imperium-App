//! The local WebSocket transport.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response as HttpResponse};
use axum::routing::get;
use imperium_protocol::jsonrpc::{ErrorObject, Notification, Response, codes};
use imperium_protocol::session::{SESSION_EVENT, SessionEventParams};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};

use crate::rpc::Subscription;
use crate::{AccessToken, Connection, DaemonState};

struct ServerState {
    token: AccessToken,
    daemon: Arc<DaemonState>,
}

/// WebSocket subprotocol a browser client offers alongside its token, since browsers cannot
/// set an `Authorization` header on WebSocket requests.
pub(crate) const SUBPROTOCOL: &str = "imperium.v0";
const TOKEN_SUBPROTOCOL_PREFIX: &str = "imperium.token.";

/// Serves JSON-RPC on `GET /rpc` (WebSocket upgrade) until `shutdown` resolves.
/// The upgrade must carry the token as `Authorization: Bearer <token>` or, for browser
/// clients, as the subprotocol `imperium.token.<token>` next to `imperium.v0`; anything
/// else is refused with 401.
pub async fn serve(
    listener: TcpListener,
    token: AccessToken,
    daemon: Arc<DaemonState>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_on(listener, token, daemon, shutdown).await
}

/// Serves the same protocol, with the same token check, on the local socket (a Unix domain
/// socket or a Windows named pipe) until `shutdown` resolves. Reaching the socket needs the
/// operating system's permission (only the current user has it), and the upgrade still needs the
/// token: a local connection is not trusted for being local.
pub async fn serve_ipc(
    listener: imperium_ipc::Listener,
    token: AccessToken,
    daemon: Arc<DaemonState>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    // Asked now, while what started the daemon is still there.
    crate::peer::note_how_started();
    let state = Arc::new(ServerState { token, daemon });
    let app = Router::new()
        .route("/rpc", get(upgrade_local))
        .with_state(state);
    // Each connection carries the process id the operating system gives for its other end.
    axum::serve(
        IpcListener(listener),
        app.into_make_service_with_connect_info::<PeerPid>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

async fn serve_on<L>(
    listener: L,
    token: AccessToken,
    daemon: Arc<DaemonState>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()>
where
    L: axum::serve::Listener,
    L::Addr: std::fmt::Debug,
{
    let state = Arc::new(ServerState { token, daemon });
    let app = Router::new().route("/rpc", get(upgrade)).with_state(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

/// The process on the other end of a local-socket connection, when the operating system says,
/// and when (Unix seconds) the connection was accepted, so a reused id can be told from it; and
/// its identity for plugin approvals, taken at the same moment (`app_identity`).
#[derive(Debug, Clone)]
struct PeerPid(Option<(u32, u64)>, Option<Arc<crate::app_identity::Peer>>);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, IpcListener>>
    for PeerPid
{
    fn connect_info(stream: axum::serve::IncomingStream<'_, IpcListener>) -> Self {
        stream.remote_addr().clone()
    }
}

/// Lets axum accept connections from the local socket.
struct IpcListener(imperium_ipc::Listener);

impl axum::serve::Listener for IpcListener {
    type Io = imperium_ipc::Stream;
    type Addr = PeerPid;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok(stream) => {
                    let accepted_at = imperium_api::time::unix_secs();
                    let identity = crate::app_identity::at_accept(&stream);
                    let peer = PeerPid(
                        imperium_ipc::peer_pid(&stream).map(|pid| (pid, accepted_at)),
                        identity,
                    );
                    return (stream, peer);
                }
                Err(error) => {
                    // A client that vanished mid-accept is routine; anything else may repeat,
                    // so pause rather than spin.
                    tracing::debug!(%error, "local socket accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(PeerPid(None, None))
    }
}

/// The upgrade on loopback TCP: no peer process to ask about.
async fn upgrade(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> HttpResponse {
    authorise(state, headers, ws, PeerPid(None, None))
}

/// The upgrade on the local socket, with the calling process's id.
async fn upgrade_local(
    State(state): State<Arc<ServerState>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<PeerPid>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> HttpResponse {
    authorise(state, headers, ws, peer)
}

fn authorise(
    state: Arc<ServerState>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
    peer: PeerPid,
) -> HttpResponse {
    if !presents_token(&headers, &state.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let daemon = Arc::clone(&state.daemon);
    ws.protocols([SUBPROTOCOL]).on_upgrade(move |socket| {
        let announcements = daemon.announcements();
        run_connection(
            socket,
            Connection::new(daemon)
                .with_peer(peer.0)
                .with_identity(peer.1),
            announcements,
        )
    })
}

/// Whether an upgrade request carries `token`: as `Authorization: Bearer <token>` or, for browser
/// clients, as the subprotocol `imperium.token.<token>`. Each comparison takes constant time.
pub(crate) fn presents_token(headers: &HeaderMap, token: &AccessToken) -> bool {
    let by_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| token.accepts_header(value));
    let by_subprotocol = headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|offered| {
            offered
                .split(',')
                .filter_map(|protocol| protocol.trim().strip_prefix(TOKEN_SUBPROTOCOL_PREFIX))
                .any(|presented| token.accepts_header(&format!("Bearer {presented}")))
        });
    by_header || by_subprotocol
}

/// The tasks that forward the sessions one connection follows, by session id. They end with it,
/// also when the connection is dropped before it is done.
#[derive(Default)]
struct Followed(HashMap<String, tokio::task::JoinHandle<()>>);

impl Drop for Followed {
    fn drop(&mut self) {
        for task in self.0.values() {
            task.abort();
        }
    }
}

/// Reads requests and writes responses, interleaving notifications from subscribed sessions
/// and replies that took a while (such as Hugging Face listings).
///
/// A session is followed once per connection: subscribing to it again (to reread its history)
/// returns the history but starts no second forwarder, so later events are not sent twice, and
/// a client that rereads often cannot multiply every event it receives.
///
/// Dropping the future closes the connection.
pub(crate) trait RpcSocket: Send {
    fn receive(&mut self) -> impl Future<Output = Option<Result<Message, axum::Error>>> + Send;
    /// Whether `message` was sent.
    fn transmit(&mut self, message: Message) -> impl Future<Output = bool> + Send;
}

impl RpcSocket for WebSocket {
    async fn receive(&mut self) -> Option<Result<Message, axum::Error>> {
        self.recv().await
    }

    async fn transmit(&mut self, message: Message) -> bool {
        self.send(message).await.is_ok()
    }
}

pub(crate) async fn run_connection<S: RpcSocket>(
    mut socket: S,
    mut connection: Connection,
    mut announcements: broadcast::Receiver<Notification>,
) {
    let (notify, mut notifications) = mpsc::unbounded_channel::<Notification>();
    let (reply, mut replies) = mpsc::unbounded_channel::<Response>();
    let mut followed = Followed::default();
    // Output of the terminals this connection is attached to: written to it alone, past the
    // topic filter (it chose those terminals by attaching).
    let mut terminal_frames = connection.terminal_frames();
    loop {
        let outgoing = tokio::select! {
            incoming = socket.receive() => {
                let Some(Ok(message)) = incoming else { break };
                let handled = match message {
                    Message::Text(text) => connection.handle_text(text.as_str()),
                    Message::Binary(_) => crate::rpc::Handled {
                        response: Some(Response::failure(
                            None,
                            ErrorObject::new(codes::INVALID_REQUEST, "send JSON-RPC as text frames"),
                        )),
                        subscription: None,
                        deferred: None,
                    },
                    Message::Close(_) => break,
                    // Pings and pongs are answered by the WebSocket layer.
                    Message::Ping(_) | Message::Pong(_) => continue,
                };
                if let Some(subscription) = handled.subscription {
                    follow(&mut followed, subscription, &notify, connection.state());
                }
                if let Some(deferred) = handled.deferred {
                    let reply = reply.clone();
                    tokio::spawn(async move {
                        // The client may have gone; then nobody needs the reply.
                        let _ = reply.send(deferred.await);
                    });
                }
                match handled.response {
                    Some(response) => serde_json::to_string(&response),
                    None => continue,
                }
            }
            Some(response) = replies.recv() => serde_json::to_string(&response),
            Some(notification) = next_terminal_frame(&mut terminal_frames) => {
                serde_json::to_string(&notification)
            }
            Some(notification) = notifications.recv() => {
                // The connection's topic choice covers session events too.
                if !connection.receives(&notification) {
                    continue;
                }
                serde_json::to_string(&notification)
            }
            announcement = announcements.recv() => match announcement {
                // Some announcements go only to connections that may have them.
                Ok(notification) if !connection.receives(&notification) => continue,
                Ok(notification) => serde_json::to_string(&notification),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
        };
        let text = outgoing.expect("protocol messages serialise to JSON");
        // No Imperium key leaves the daemon in a frame, whatever put it in.
        let text = match imperium_cloud_client::key::redact(&text) {
            std::borrow::Cow::Borrowed(_) => text,
            std::borrow::Cow::Owned(masked) => masked,
        };
        if !socket.transmit(Message::Text(text.into())).await {
            break;
        }
    }
}

/// Starts forwarding `subscription`'s events, unless this connection already follows that
/// session (a forwarder that ended, with its session, is replaced).
fn follow(
    followed: &mut Followed,
    subscription: Subscription,
    notify: &mpsc::UnboundedSender<Notification>,
    state: Arc<crate::DaemonState>,
) {
    if followed
        .0
        .get(&subscription.session_id)
        .is_some_and(|task| !task.is_finished())
    {
        return;
    }
    let session_id = subscription.session_id.clone();
    let task = tokio::spawn(forward(subscription, notify.clone(), state));
    followed.0.insert(session_id, task);
}

/// The next terminal notification for the connection; never, when it has no channel.
async fn next_terminal_frame(frames: &mut Option<crate::TerminalFrames>) -> Option<Notification> {
    match frames {
        Some(frames) => frames.recv().await,
        None => std::future::pending().await,
    }
}

/// Turns a session's events into notifications until the session or the connection ends.
async fn forward(
    mut subscription: Subscription,
    notify: mpsc::UnboundedSender<Notification>,
    state: Arc<crate::DaemonState>,
) {
    loop {
        let Some(event) = crate::rpc::next_event(&state, &mut subscription).await else {
            return;
        };
        let params = SessionEventParams {
            session_id: subscription.session_id.clone(),
            agent_event: event,
        };
        let params = serde_json::to_value(params).expect("session events serialise to JSON");
        if notify
            .send(Notification::new(SESSION_EVENT, params))
            .is_err()
        {
            return;
        }
    }
}
