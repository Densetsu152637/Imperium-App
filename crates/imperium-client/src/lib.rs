//! A client for the daemon protocol: connect with an endpoint's token, handshake, and make
//! typed calls. Used by the `imperium` CLI and the desktop app's native side.

#![warn(unreachable_pub)]

pub mod launch;
mod route;
mod tls;

pub use route::Route;
pub use tls::{PinError, SpkiPin, TlsFailure};

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};

use futures_util::{SinkExt, StreamExt};
use imperium_protocol::PROTOCOL_VERSION;
pub use imperium_protocol::discovery::read_endpoint;
use imperium_protocol::discovery::{DaemonEndpoint, EndpointError};
use imperium_protocol::jsonrpc::{
    ErrorObject, JsonRpcVersion, Notification, Outcome, Request, RequestId, Response,
};
use imperium_protocol::methods::{
    Handshake, HandshakeParams, HandshakeResult, LeaseKind, Method, Peer, SystemLease,
    SystemLeaseParams,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Endpoint(#[from] EndpointError),
    #[error("could not connect to imperium-core: {0}")]
    Connect(Box<tungstenite::Error>),
    #[error("imperium-core returned error {}: {}", .0.code, .0.message)]
    Rpc(ErrorObject),
    /// A `wss://` server was refused by the TLS handshake (a pin that does not match, a certificate
    /// the platform does not trust). Never retried and never answered with a weaker connection.
    #[error(transparent)]
    Tls(#[from] TlsFailure),
    /// The daemon answers at its loopback URL, but its local socket refused a client that may
    /// use only the socket ([`Route::Socket`]): no new daemon would fix that.
    #[error("{0}")]
    LocalSocket(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The daemon could not be started, or did not start listening in time.
    #[error("{0}")]
    Launch(String),
}

/// The byte stream under the WebSocket: loopback TCP, or the daemon's local socket.
#[derive(Debug)]
enum Transport {
    Tcp(MaybeTlsStream<TcpStream>),
    /// A verified TLS 1.3 connection to a `wss://` remote.
    Tls(Box<TlsStream<TcpStream>>),
    Local(imperium_ipc::Stream),
}

impl AsyncRead for Transport {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Transport::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
            Transport::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
            Transport::Local(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Transport {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut *self {
            Transport::Tcp(stream) => Pin::new(stream).poll_write(cx, data),
            Transport::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, data),
            Transport::Local(stream) => Pin::new(stream).poll_write(cx, data),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Transport::Tcp(stream) => Pin::new(stream).poll_flush(cx),
            Transport::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
            Transport::Local(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match &mut *self {
            Transport::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
            Transport::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
            Transport::Local(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// A handshaken connection to the daemon. Calls are sequential: one request, one reply.
#[derive(Debug)]
pub struct Client {
    socket: WebSocketStream<Transport>,
    next_id: i64,
    daemon: HandshakeResult,
    /// Notifications that arrived while waiting for a response.
    pending: VecDeque<Notification>,
}

impl Client {
    /// Connects with the endpoint's token and performs `system.handshake`, as
    /// [`Client::connect_pinned`] with no pin: a `wss://` URL is then verified by the platform's
    /// certificate roots.
    pub async fn connect(endpoint: &DaemonEndpoint, client: Peer) -> Result<Self, ClientError> {
        Self::connect_pinned(endpoint, None, client).await
    }

    /// Connects with the endpoint's token and performs `system.handshake`.
    ///
    /// A `wss://` URL is a remote TLS listener: it is reached over verified TLS 1.3 only (see
    /// [`Client::connect_tls`]; `pin` decides who is trusted), never through a
    /// local socket and never over a plain connection, and without a token it is not tried.
    /// Otherwise, when the endpoint names a local socket, that is tried first (and used alone
    /// when there is no URL, as for a socket forwarded over SSH); then the loopback URL is. A
    /// `ws://` URL that is not on this machine is refused, so a token is never sent in the clear
    /// to another host, and a pin on a `ws://` URL is an error, not something to ignore.
    pub async fn connect_pinned(
        endpoint: &DaemonEndpoint,
        pin: Option<SpkiPin>,
        client: Peer,
    ) -> Result<Self, ClientError> {
        if is_wss(&endpoint.url) {
            return Self::connect_tls(&endpoint.url, pin, &endpoint.token, client).await;
        }
        if pin.is_some() {
            return Err(ClientError::Protocol(
                "a pin applies to a wss:// address, and this endpoint's is not one".into(),
            ));
        }
        if let Some(address) = &endpoint.socket {
            match Self::connect_socket(address, &endpoint.token, Some(endpoint.pid), client.clone())
                .await
            {
                Ok(connected) => return Ok(connected),
                Err(error) if endpoint.url.is_empty() => return Err(error),
                Err(_) => {}
            }
        }
        let mut request = endpoint
            .url
            .as_str()
            .into_client_request()
            .map_err(|error| ClientError::Connect(Box::new(error)))?;
        let uri = request.uri();
        let host = uri
            .host()
            .ok_or_else(|| ClientError::Protocol(format!("endpoint URL {uri} has no host")))?;
        if !is_this_machine(host) {
            return Err(ClientError::Protocol(format!(
                "refusing to send the token in the clear to {host}: use a wss:// address with \
                 `imperium remote add`, or an SSH forward"
            )));
        }
        let port = uri.port_u16().unwrap_or(80);
        let host = host.to_string();
        request
            .headers_mut()
            .insert("Authorization", authorization(&endpoint.token)?);
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|error| ClientError::Connect(Box::new(tungstenite::Error::Io(error))))?;
        let (socket, _) = tokio_tungstenite::client_async_with_config(
            request,
            Transport::Tcp(MaybeTlsStream::Plain(tcp)),
            Some(websocket_config()),
        )
        .await
        .map_err(|error| ClientError::Connect(Box::new(error)))?;
        Self::handshake(socket, client).await
    }

    /// Connects to a `wss://` remote and performs `system.handshake`, presenting `token` as a
    /// bearer token on the upgrade.
    ///
    /// The server is verified before anything else is sent: with a `pin`, only a certificate
    /// whose key hashes to it is accepted (a self-signed listener's way in); without one, the
    /// platform's certificate verifier decides, host name included. TLS 1.3 only. A server that
    /// fails verification is [`ClientError::Tls`], which no caller should retry as a different
    /// kind of connection: there is no plaintext, unpinned or unauthenticated fallback. An empty
    /// token is refused here, so no request is ever made without credentials.
    pub async fn connect_tls(
        url: &str,
        pin: Option<SpkiPin>,
        token: &str,
        client: Peer,
    ) -> Result<Self, ClientError> {
        if token.is_empty() {
            return Err(ClientError::Protocol(
                "this remote has no token: store one with `imperium remote add`".into(),
            ));
        }
        let mut request = url
            .into_client_request()
            .map_err(|error| ClientError::Connect(Box::new(error)))?;
        let uri = request.uri();
        let authority = uri.authority().map(|authority| authority.as_str());
        if uri.scheme_str() != Some("wss") || authority.is_none_or(|text| text.contains('@')) {
            return Err(ClientError::Protocol(
                "a remote address is wss://host[:port][/rpc], with no user name".into(),
            ));
        }
        let host = uri
            .host()
            .ok_or_else(|| ClientError::Protocol("the remote address has no host".into()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = uri.port_u16().unwrap_or(443);
        request
            .headers_mut()
            .insert("Authorization", authorization(token)?);
        // One bound over everything before the first frame, so a blackholed host cannot hang a
        // command.
        let upgraded = tokio::time::timeout(TLS_CONNECT_TIMEOUT, async {
            let stream = tls::connect(&host, port, pin)
                .await
                .map_err(|error| ClientError::Connect(Box::new(tungstenite::Error::Io(error))))??;
            tokio_tungstenite::client_async_with_config(
                request,
                Transport::Tls(Box::new(stream)),
                Some(websocket_config()),
            )
            .await
            .map_err(|error| ClientError::Connect(Box::new(error)))
        })
        .await
        .map_err(|_| {
            ClientError::Connect(Box::new(tungstenite::Error::Io(
                std::io::ErrorKind::TimedOut.into(),
            )))
        })??;
        Self::handshake(upgraded.0, client).await
    }

    /// Connects over the daemon's local socket (a Unix socket's path or a Windows named pipe's
    /// name) with the same token the loopback listener takes, and performs `system.handshake`.
    ///
    /// On Windows, `expected_pid` (the daemon's process id) must match the process serving the
    /// pipe, or the connection is refused before the token is sent.
    pub async fn connect_socket(
        address: &str,
        token: &str,
        expected_pid: Option<u32>,
        client: Peer,
    ) -> Result<Self, ClientError> {
        let stream = imperium_ipc::connect(address, expected_pid)
            .await
            .map_err(|error| ClientError::Connect(Box::new(tungstenite::Error::Io(error))))?;
        // The host and path only fill in the upgrade request; nothing resolves `localhost`.
        let mut request = "ws://localhost/rpc"
            .into_client_request()
            .map_err(|error| ClientError::Connect(Box::new(error)))?;
        request
            .headers_mut()
            .insert("Authorization", authorization(token)?);
        let (socket, _) = tokio_tungstenite::client_async_with_config(
            request,
            Transport::Local(stream),
            Some(websocket_config()),
        )
        .await
        .map_err(|error| ClientError::Connect(Box::new(error)))?;
        Self::handshake(socket, client).await
    }

    async fn handshake(
        socket: WebSocketStream<Transport>,
        client: Peer,
    ) -> Result<Self, ClientError> {
        let mut connection = Client {
            socket,
            next_id: 1,
            pending: VecDeque::new(),
            daemon: HandshakeResult {
                daemon: Peer {
                    name: String::new(),
                    version: String::new(),
                },
                protocol: PROTOCOL_VERSION,
                server: false,
                secrets_fallback: None,
            },
        };
        connection.daemon = connection
            .call::<Handshake>(HandshakeParams {
                client,
                protocol: PROTOCOL_VERSION,
            })
            .await?;
        Ok(connection)
    }

    /// What the daemon reported in the handshake.
    pub fn daemon(&self) -> &HandshakeResult {
        &self.daemon
    }

    /// Takes a lease on the daemon for as long as this connection stays open: a daemon that a
    /// client started exits when no connection holds a lease and no work keeps it up. `pid` is
    /// this process's id when the daemon is on this machine (the daemon also ends the lease when
    /// that process is gone), `None` over a forward. Returns the lease's id.
    pub async fn lease(
        &mut self,
        kind: LeaseKind,
        label: &str,
        pid: Option<u32>,
    ) -> Result<String, ClientError> {
        let held = self
            .call::<SystemLease>(SystemLeaseParams {
                kind,
                pid,
                label: label.to_string(),
            })
            .await?;
        Ok(held.id)
    }

    pub async fn call<M: Method>(&mut self, params: M::Params) -> Result<M::Result, ClientError> {
        let params = serde_json::to_value(params).map_err(protocol_error)?;
        let value = self.call_value(M::NAME, params).await?;
        serde_json::from_value(value).map_err(protocol_error)
    }

    /// Calls a method by name with untyped parameters and returns its untyped result, for
    /// clients that pass a method's JSON through, such as the MCP harness.
    pub async fn call_value(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        let params = for_daemon(method, params, self.daemon.protocol.minor);
        let id = RequestId::Number(self.next_id);
        self.next_id += 1;
        let request = Request {
            jsonrpc: JsonRpcVersion,
            id: id.clone(),
            method: method.to_string(),
            params: Some(params),
        };
        let text = serde_json::to_string(&request).map_err(protocol_error)?;
        self.socket
            .send(Message::Text(text.into()))
            .await
            .map_err(|error| ClientError::Connect(Box::new(error)))?;

        let response = self.next_response().await?;
        if response.id.as_ref() != Some(&id) {
            return Err(ClientError::Protocol(format!(
                "expected a reply to request {id:?}, got {:?}",
                response.id
            )));
        }
        match response.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(ClientError::Rpc(error)),
        }
    }

    /// Splits the connection so calls and notifications no longer take turns: a [`Caller`] that
    /// may be cloned and used from several tasks at once, and the [`Notifications`] the daemon
    /// sends, in arrival order (those already read while waiting for a response come first).
    /// A reader task, started here (so this runs inside a Tokio runtime), resolves each response
    /// to the call with its id; when the connection ends it fails every call still waiting and
    /// closes the notifications. [`Client::call`] is unchanged for existing users.
    pub fn into_split(self) -> (Caller, Notifications) {
        let (sink, mut stream) = self.socket.split();
        let (notify_tx, notify_rx) = mpsc::unbounded_channel();
        for notification in self.pending {
            let _ = notify_tx.send(notification);
        }
        let shared = Arc::new(Shared {
            sink: tokio::sync::Mutex::new(sink),
            next_id: AtomicI64::new(self.next_id),
            minor: self.daemon.protocol.minor,
            waiting: StdMutex::new(Some(HashMap::new())),
            closed: AtomicBool::new(false),
        });
        let reader = Arc::clone(&shared);
        tokio::spawn(async move {
            let failure = loop {
                tokio::select! {
                    () = notify_tx.closed() => break "the notifications were dropped".to_string(),
                    message = read_message(&mut stream) => match message {
                        Ok(Incoming::Response(response)) => reader.resolve(response),
                        Ok(Incoming::Notification(notification)) => {
                            // A receiver that is gone ends the loop at the next `closed`.
                            let _ = notify_tx.send(notification);
                        }
                        Err(error) => break error.to_string(),
                    },
                }
            };
            reader.fail_all(&failure);
        });
        (
            Caller {
                shared,
                daemon: self.daemon,
            },
            Notifications {
                receiver: notify_rx,
            },
        )
    }

    /// The next server notification, in arrival order.
    pub async fn next_notification(&mut self) -> Result<Notification, ClientError> {
        if let Some(notification) = self.pending.pop_front() {
            return Ok(notification);
        }
        match self.next_message().await? {
            Incoming::Notification(notification) => Ok(notification),
            Incoming::Response(response) => Err(ClientError::Protocol(format!(
                "unexpected response to request {:?}",
                response.id
            ))),
        }
    }

    /// Reads frames until a response arrives, queueing notifications for later.
    async fn next_response(&mut self) -> Result<Response, ClientError> {
        loop {
            match self.next_message().await? {
                Incoming::Response(response) => return Ok(response),
                Incoming::Notification(notification) => self.pending.push_back(notification),
            }
        }
    }

    async fn next_message(&mut self) -> Result<Incoming, ClientError> {
        read_message(&mut self.socket).await
    }
}

/// Reads frames until a JSON-RPC message arrives.
async fn read_message<S>(socket: &mut S) -> Result<Incoming, ClientError>
where
    S: futures_util::Stream<Item = Result<Message, tungstenite::Error>> + Unpin,
{
    loop {
        let message = socket
            .next()
            .await
            .ok_or_else(|| ClientError::Protocol("imperium-core closed the connection".into()))?
            .map_err(|error| ClientError::Connect(Box::new(error)))?;
        match message {
            Message::Text(text) => {
                let value: serde_json::Value =
                    serde_json::from_str(text.as_str()).map_err(protocol_error)?;
                // Notifications carry a method and no id; responses carry an id.
                return if value.get("method").is_some() && value.get("id").is_none() {
                    serde_json::from_value(value)
                        .map(Incoming::Notification)
                        .map_err(protocol_error)
                } else {
                    serde_json::from_value(value)
                        .map(Incoming::Response)
                        .map_err(protocol_error)
                };
            }
            Message::Close(_) => {
                return Err(ClientError::Protocol(
                    "imperium-core closed the connection".into(),
                ));
            }
            Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
}

enum Incoming {
    Response(Response),
    Notification(Notification),
}

type Sink = futures_util::stream::SplitSink<WebSocketStream<Transport>, Message>;
type Waiting = HashMap<RequestId, oneshot::Sender<Result<Response, ClientError>>>;

/// What a [`Caller`] and its reader task share.
struct Shared {
    sink: tokio::sync::Mutex<Sink>,
    next_id: AtomicI64,
    /// The daemon's protocol minor.
    minor: u32,
    /// The calls waiting for a response; `None` once the connection has ended.
    waiting: StdMutex<Option<Waiting>>,
    closed: AtomicBool,
}

impl Shared {
    fn resolve(&self, response: Response) {
        let Some(id) = response.id.clone() else {
            return;
        };
        let waiter = self
            .waiting
            .lock()
            .ok()
            .and_then(|mut waiting| waiting.as_mut().and_then(|waiting| waiting.remove(&id)));
        if let Some(waiter) = waiter {
            let _ = waiter.send(Ok(response));
        }
    }

    /// The connection ended: every call still waiting fails, and later ones do too.
    fn fail_all(&self, reason: &str) {
        self.closed.store(true, Ordering::SeqCst);
        let waiting = self
            .waiting
            .lock()
            .ok()
            .and_then(|mut waiting| waiting.take());
        for (_, waiter) in waiting.into_iter().flatten() {
            let _ = waiter.send(Err(ClientError::Protocol(reason.to_string())));
        }
    }
}

/// The calling half of a split connection (see [`Client::into_split`]). Cloning it shares the
/// connection: calls from different tasks overlap, each answered by its own response.
#[derive(Clone)]
pub struct Caller {
    shared: Arc<Shared>,
    daemon: HandshakeResult,
}

impl std::fmt::Debug for Caller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Caller")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl Caller {
    /// What the daemon reported in the handshake.
    pub fn daemon(&self) -> &HandshakeResult {
        &self.daemon
    }

    /// Whether the connection has ended (a call then fails at once).
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }

    pub async fn call<M: Method>(&self, params: M::Params) -> Result<M::Result, ClientError> {
        let params = serde_json::to_value(params).map_err(protocol_error)?;
        let value = self.call_value(M::NAME, params).await?;
        serde_json::from_value(value).map_err(protocol_error)
    }

    /// Calls a method by name with untyped parameters. Fails with a protocol error when the
    /// connection ends before the reply, and drops the wait if this future is dropped.
    pub async fn call_value(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, ClientError> {
        let params = for_daemon(method, params, self.shared.minor);
        let id = RequestId::Number(self.shared.next_id.fetch_add(1, Ordering::SeqCst));
        let (reply, answer) = oneshot::channel();
        {
            let mut waiting = self
                .shared
                .waiting
                .lock()
                .map_err(|_| ClientError::Protocol("the client's state is poisoned".into()))?;
            let Some(waiting) = waiting.as_mut() else {
                return Err(ClientError::Protocol(
                    "imperium-core closed the connection".into(),
                ));
            };
            waiting.insert(id.clone(), reply);
        }
        // Takes the wait out again however this call ends before its reply.
        let _forget = Forget {
            shared: &self.shared,
            id: &id,
        };
        let request = Request {
            jsonrpc: JsonRpcVersion,
            id: id.clone(),
            method: method.to_string(),
            params: Some(params),
        };
        let text = serde_json::to_string(&request).map_err(protocol_error)?;
        self.shared
            .sink
            .lock()
            .await
            .send(Message::Text(text.into()))
            .await
            .map_err(|error| ClientError::Connect(Box::new(error)))?;
        let response = answer
            .await
            .map_err(|_| ClientError::Protocol("imperium-core closed the connection".into()))??;
        match response.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(ClientError::Rpc(error)),
        }
    }
}

struct Forget<'a> {
    shared: &'a Shared,
    id: &'a RequestId,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        if let Ok(mut waiting) = self.shared.waiting.lock()
            && let Some(waiting) = waiting.as_mut()
        {
            waiting.remove(self.id);
        }
    }
}

/// The notifications of a split connection, in arrival order.
#[derive(Debug)]
pub struct Notifications {
    receiver: mpsc::UnboundedReceiver<Notification>,
}

impl Notifications {
    /// The underlying receiver, for a caller that routes notifications from its own task.
    pub fn into_receiver(self) -> mpsc::UnboundedReceiver<Notification> {
        self.receiver
    }

    /// The next notification, or `None` once the connection has ended and all were read.
    pub async fn next(&mut self) -> Option<Notification> {
        self.receiver.recv().await
    }
}

/// The most one frame or message from the daemon may hold. The WebSocket library's default
/// frame limit (16 MiB) is smaller than a long session's event history, which
/// `session.subscribe` returns in one reply.
const MAX_MESSAGE_BYTES: usize = 256 * 1024 * 1024;

fn websocket_config() -> tungstenite::protocol::WebSocketConfig {
    tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES))
}

/// How long a TLS remote may take to connect, verify and upgrade.
const TLS_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

fn is_wss(url: &str) -> bool {
    url.get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("wss://"))
}

/// Whether `host` (as a URL gives it) is this machine: `localhost` or a loopback address.
fn is_this_machine(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// The `Authorization` header value; marked sensitive, so no `Debug` output of a request shows
/// the token. The error never includes it.
fn authorization(token: &str) -> Result<tungstenite::http::HeaderValue, ClientError> {
    let mut value: tungstenite::http::HeaderValue = format!("Bearer {token}")
        .parse()
        .map_err(|_| ClientError::Protocol("endpoint token is not a valid header".into()))?;
    value.set_sensitive(true);
    Ok(value)
}

fn protocol_error(error: serde_json::Error) -> ClientError {
    ClientError::Protocol(error.to_string())
}

/// The first protocol minor whose daemon knows `profile`; an older one ignores it.
const PROFILE_PROTOCOL_MINOR: u32 = 131;

/// `params` under the names the daemon knows: an older daemon is sent `harness`, never
/// `profile`, which it would drop and then run its default.
fn for_daemon(method: &str, mut params: serde_json::Value, minor: u32) -> serde_json::Value {
    if minor >= PROFILE_PROTOCOL_MINOR {
        return params;
    }
    let target = match method {
        "session.create" | "session.control" => Some(&mut params),
        method if method.starts_with("eval.") => params.get_mut("options"),
        _ => None,
    };
    if let Some(object) = target.and_then(serde_json::Value::as_object_mut) {
        for (new, old) in [
            ("profile", "harness"),
            ("subagent_profile", "subagent_harness"),
            ("force_subagent_profile", "force_subagent_harness"),
        ] {
            if let Some(value) = object.remove(new) {
                object.insert(old.to_string(), value);
            }
        }
    }
    params
}

#[cfg(test)]
mod profile_name_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_older_daemon_is_sent_harness_and_never_profile() {
        let sent = |minor| for_daemon("session.create", json!({"profile": "consul"}), minor);
        assert_eq!(sent(130), json!({"harness": "consul"}));
        assert_eq!(sent(131), json!({"profile": "consul"}));
    }

    #[test]
    fn a_request_with_both_names_is_refused() {
        let both = json!({
            "session_id": "s", "action": "set_harness", "profile": "a", "harness": "b"
        });
        let parsed =
            serde_json::from_value::<imperium_protocol::methods::SessionControlParams>(both);
        assert!(parsed.is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_protocol::methods::Ping;
    use serde_json::json;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    type Server = WebSocketStream<TcpStream>;

    fn endpoint(port: u16) -> DaemonEndpoint {
        DaemonEndpoint {
            url: format!("ws://127.0.0.1:{port}/rpc"),
            token: "t".into(),
            pid: 1,
            protocol: PROTOCOL_VERSION,
            socket: None,
        }
    }

    fn peer() -> Peer {
        Peer {
            name: "test".into(),
            version: "0".into(),
        }
    }

    async fn read(server: &mut Server) -> serde_json::Value {
        loop {
            match server.next().await.unwrap().unwrap() {
                Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
                other => assert!(matches!(other, Message::Ping(_) | Message::Pong(_))),
            }
        }
    }

    async fn send(server: &mut Server, value: serde_json::Value) {
        server
            .send(Message::Text(value.to_string().into()))
            .await
            .unwrap();
    }

    /// Accepts one client and answers its handshake; the test drives the rest. A notification
    /// is sent between the handshake's request and its reply, so one is already queued.
    async fn accept(listener: &TcpListener) -> Server {
        let (stream, _) = listener.accept().await.unwrap();
        let mut server = accept_async(stream).await.unwrap();
        let request = read(&mut server).await;
        assert_eq!(request["method"], "system.handshake");
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "method": "early", "params": {}}),
        )
        .await;
        let result = serde_json::to_value(HandshakeResult {
            daemon: peer(),
            protocol: PROTOCOL_VERSION,
            server: false,
            secrets_fallback: None,
        })
        .unwrap();
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "id": request["id"], "result": result}),
        )
        .await;
        server
    }

    async fn connected() -> (Caller, Notifications, Server) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let address = endpoint(port);
        let (client, server) = tokio::join!(Client::connect(&address, peer()), accept(&listener));
        let (caller, notifications) = client.unwrap().into_split();
        (caller, notifications, server)
    }

    #[tokio::test]
    async fn split_mode_interleaves_calls_and_notifications() {
        let (caller, mut notifications, mut server) = connected().await;
        // What arrived while the handshake waited is delivered first.
        assert_eq!(notifications.next().await.unwrap().method, "early");

        // Two calls at once from two tasks; the daemon answers them in the other order, with
        // notifications between.
        let first = tokio::spawn({
            let caller = caller.clone();
            async move { caller.call_value("a", json!({})).await }
        });
        let a = read(&mut server).await;
        let second = tokio::spawn({
            let caller = caller.clone();
            async move { caller.call_value("b", json!({})).await }
        });
        let b = read(&mut server).await;
        assert_eq!(
            (a["method"].as_str(), b["method"].as_str()),
            (Some("a"), Some("b"))
        );
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "method": "n1", "params": {}}),
        )
        .await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "id": b["id"], "result": "B"}),
        )
        .await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "method": "n2", "params": {}}),
        )
        .await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "id": a["id"], "result": "A"}),
        )
        .await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 999, "result": "nobody asked"}),
        )
        .await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "method": "n3", "params": {}}),
        )
        .await;

        assert_eq!(second.await.unwrap().unwrap(), json!("B"));
        assert_eq!(first.await.unwrap().unwrap(), json!("A"));
        let mut methods = Vec::new();
        for _ in 0..3 {
            methods.push(notifications.next().await.unwrap().method);
        }
        assert_eq!(methods, ["n1", "n2", "n3"]);

        // An error reply reaches only its own call.
        let failing = tokio::spawn({
            let caller = caller.clone();
            async move { caller.call::<Ping>(Default::default()).await }
        });
        let request = read(&mut server).await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32005, "message": "no"}}),
        )
        .await;
        match failing.await.unwrap() {
            Err(ClientError::Rpc(error)) => assert_eq!(error.code, -32005),
            other => panic!("{other:?}"),
        }
        assert!(!caller.is_closed());
    }

    #[tokio::test]
    async fn a_dropped_connection_fails_pending_calls_and_later_ones() {
        let (caller, mut notifications, mut server) = connected().await;
        assert_eq!(notifications.next().await.unwrap().method, "early");
        let waiting: Vec<_> = (0..3)
            .map(|_| {
                let caller = caller.clone();
                tokio::spawn(async move { caller.call_value("slow", json!({})).await })
            })
            .collect();
        for _ in 0..3 {
            read(&mut server).await;
        }
        drop(server);
        for call in waiting {
            assert!(matches!(
                call.await.unwrap(),
                Err(ClientError::Protocol(_) | ClientError::Connect(_))
            ));
        }
        assert!(notifications.next().await.is_none());
        assert!(caller.is_closed());
        assert!(matches!(
            caller.call_value("later", json!({})).await,
            Err(ClientError::Protocol(_))
        ));
    }

    #[tokio::test]
    async fn the_unsplit_client_still_calls_in_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let address = endpoint(port);
        let (client, mut server) =
            tokio::join!(Client::connect(&address, peer()), accept(&listener));
        let mut client = client.unwrap();
        let call = tokio::spawn(async move {
            let answer = client.call_value("x", json!({})).await;
            (answer, client.next_notification().await)
        });
        let request = read(&mut server).await;
        send(
            &mut server,
            json!({"jsonrpc": "2.0", "id": request["id"], "result": 1}),
        )
        .await;
        let (answer, notification) = call.await.unwrap();
        assert_eq!(answer.unwrap(), json!(1));
        // The notification read during the handshake is still queued for `next_notification`.
        assert_eq!(notification.unwrap().method, "early");
    }
}
