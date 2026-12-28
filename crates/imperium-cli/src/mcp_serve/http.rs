//! `mcp-serve --http <port>`: the same MCP server over HTTP (the Streamable HTTP transport), for
//! clients that only speak HTTP and for several clients at once on this computer.
//!
//! It opens a port, so it runs only when the user asks for it and it listens on 127.0.0.1 only
//! (`--remote` and the relay own access from elsewhere). Every request carries the bearer token
//! made for this start, which is written to a file only the user can read and is never printed.
//! `Host` must name this computer at this port (a web page that resolves a name of its own to
//! 127.0.0.1 is refused) and an `Origin`, when sent, must be a loopback one. All of that is
//! checked before the body is read.
//!
//! `initialize` opens a session with its own daemon connection ([`Session`], the state the stdio
//! loop holds once), so one session cannot act on what another started. `DELETE`, a stop of the
//! server and a time without requests end it as the end of stdio does.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use imperium_api::sync::lock;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::{
    HarnessOptions, MAX_LINE, Reconnect, ReconnectPolicy, Session, error_reply, initialize,
};
use crate::mcp_bridge::{Bridge, BridgeOptions};

/// The path the server answers on.
pub const PATH: &str = "/mcp";
/// The most sessions open at once.
pub const MAX_SESSIONS: usize = 32;
/// A session that has had no request for this long, with none running, is ended.
pub const IDLE: Duration = Duration::from_secs(30 * 60);
/// How long a new session may take to connect to the daemon.
const CONNECT_LIMIT: Duration = Duration::from_secs(30);
/// How long requests still being answered may hold up a stop, after the sessions have ended.
const DRAIN_LIMIT: Duration = Duration::from_secs(5);
/// The name a daemon gives itself as an MCP client.
const OWN_CLIENT: &str = "imperium";
const SESSION_HEADER: HeaderName = HeaderName::from_static("mcp-session-id");

/// What the HTTP server offers and its limits.
pub struct HttpOptions {
    /// The port on 127.0.0.1; 0 picks a free one.
    pub port: u16,
    /// The folder the token file is written to.
    pub token_dir: PathBuf,
    /// Serve Imperium's own tools (`--tools`) instead of the harness.
    pub bridge: Option<BridgeOptions>,
    pub harness: HarnessOptions,
    pub max_sessions: usize,
    pub idle: Duration,
}

impl HttpOptions {
    /// [`Self::new`] with the token file in the folder of `paths` that the daemon keeps agents'
    /// commands and file tools away from.
    pub fn for_paths(port: u16, paths: &imperium_config::Paths) -> HttpOptions {
        HttpOptions::new(port, paths.mcp_http_dir())
    }

    /// The harness on `port` with the limits above, its token file in `token_dir`.
    pub fn new(port: u16, token_dir: PathBuf) -> HttpOptions {
        HttpOptions {
            port,
            token_dir,
            bridge: None,
            harness: HarnessOptions::default(),
            max_sessions: MAX_SESSIONS,
            idle: IDLE,
        }
    }
}

/// A server that is listening and has written its token file, not yet answering.
pub struct HttpServer {
    listener: TcpListener,
    address: SocketAddr,
    token: TokenFile,
    options: HttpOptions,
}

/// The token file, removed when the server is gone.
struct TokenFile {
    path: PathBuf,
    digest: [u8; 32],
}

impl Drop for TokenFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Listens on 127.0.0.1 and writes a new token to its file.
pub async fn bind(options: HttpOptions) -> anyhow::Result<HttpServer> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))
        .await
        .with_context(|| format!("could not listen on 127.0.0.1:{}", options.port))?;
    let address = listener.local_addr()?;
    let token = write_token(&options.token_dir, address.port())?;
    Ok(HttpServer {
        listener,
        address,
        token,
        options,
    })
}

/// 32 random bytes as hex.
fn random_hex<const N: usize>() -> anyhow::Result<String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("no random numbers: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Writes a fresh token to `<dir>/mcp-http-<port>.token`, readable by the user only: mode 0600 on
/// Unix; on Windows the file takes the access list of the user's data folder.
fn write_token(dir: &Path, port: u16) -> anyhow::Result<TokenFile> {
    use std::io::Write as _;
    let token = random_hex::<32>()?;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("mcp-http-{port}.token"));
    // A file left behind is replaced by a new one, so its mode or a link put there is not kept.
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("could not create {}", path.display()))?;
    let written = TokenFile {
        path,
        digest: Sha256::digest(token.as_bytes()).into(),
    };
    file.write_all(token.as_bytes())?;
    Ok(written)
}

impl HttpServer {
    /// Where it listens.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// The file that holds this start's token.
    pub fn token_file(&self) -> &Path {
        &self.token.path
    }

    /// Answers requests until `shutdown` completes, then ends every session. Each session
    /// connects to the daemon with `connect`, and again if that connection drops.
    pub async fn run<F>(self, connect: Reconnect, shutdown: F) -> anyhow::Result<()>
    where
        F: Future<Output = ()> + Send,
    {
        let server = Arc::new(Server {
            digest: self.token.digest,
            port: self.address.port(),
            connect,
            options: self.options,
            registry: Mutex::new(Registry::default()),
        });
        let reaper = tokio::spawn(reap(Arc::clone(&server)));
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&server));
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = axum::serve(self.listener, app).with_graceful_shutdown(async move {
            let _ = stopped.await;
        });
        let ending = async {
            shutdown.await;
            server.close_all().await;
            let _ = stop.send(());
            tokio::time::sleep(DRAIN_LIMIT).await;
        };
        let served = tokio::select! {
            served = std::future::IntoFuture::into_future(serving) => served.map_err(anyhow::Error::from),
            () = ending => Ok(()),
        };
        reaper.abort();
        server.close_all().await;
        served
    }
}

/// One open session. `session` is `None` once it has ended.
struct Entry {
    session: Mutex<Option<Session>>,
    /// The last time a request came in, or one was found still running.
    last: Mutex<Instant>,
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<String, Arc<Entry>>,
    /// Sessions still connecting, which count towards the limit.
    opening: usize,
    /// The server is stopping: nothing new is opened.
    closed: bool,
    /// The sessions being ended.
    closing: JoinSet<()>,
}

struct Server {
    digest: [u8; 32],
    port: u16,
    connect: Reconnect,
    options: HttpOptions,
    registry: Mutex<Registry>,
}

/// A place under the session limit, given back when dropped.
struct Slot<'a>(&'a Server);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        lock(&self.0.registry).opening -= 1;
    }
}

impl Registry {
    /// Takes `id` out, which frees its place at once, and ends its session in the background.
    /// The receiver completes when it has ended; `None` for an unknown id.
    fn end(&mut self, id: &str) -> Option<oneshot::Receiver<()>> {
        let entry = self.sessions.remove(id)?;
        while self.closing.try_join_next().is_some() {}
        let session = lock(&entry.session).take();
        let (done, ended) = oneshot::channel();
        self.closing.spawn(async move {
            if let Some(session) = session {
                session.close().await;
            }
            let _ = done.send(());
        });
        Some(ended)
    }
}

impl Server {
    /// The entry of `id`, with its idle time started again.
    fn session(&self, id: &str) -> Option<Arc<Entry>> {
        let registry = lock(&self.registry);
        let entry = registry.sessions.get(id)?;
        *lock(&entry.last) = Instant::now();
        Some(Arc::clone(entry))
    }

    fn reserve(&self) -> Option<Slot<'_>> {
        let mut registry = lock(&self.registry);
        if registry.closed
            || registry.sessions.len() + registry.opening >= self.options.max_sessions
        {
            return None;
        }
        registry.opening += 1;
        Some(Slot(self))
    }

    async fn close_all(&self) {
        let mut closing = {
            let mut registry = lock(&self.registry);
            registry.closed = true;
            let ids: Vec<String> = registry.sessions.keys().cloned().collect();
            for id in ids {
                registry.end(&id);
            }
            std::mem::take(&mut registry.closing)
        };
        while closing.join_next().await.is_some() {}
    }
}

/// Ends the sessions that have been idle for too long: a client that vanished never says so.
async fn reap(server: Arc<Server>) {
    let idle = server.options.idle;
    let tick = (idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(30));
    loop {
        tokio::time::sleep(tick).await;
        let mut registry = lock(&server.registry);
        let now = Instant::now();
        let mut expired = Vec::new();
        for (id, entry) in &registry.sessions {
            let busy = lock(&entry.session).as_mut().is_some_and(Session::busy);
            let mut last = lock(&entry.last);
            if busy {
                *last = now;
            } else if now.saturating_duration_since(*last) >= idle {
                expired.push(id.clone());
            }
        }
        for id in expired {
            registry.end(&id);
        }
    }
}

/// Why a request is refused from its headers alone.
fn refusal(server: &Server, headers: &HeaderMap) -> Option<(StatusCode, &'static str)> {
    let mut hosts = headers.get_all(header::HOST).iter();
    let host_is_ours = match (hosts.next(), hosts.next()) {
        (Some(host), None) => host.to_str().is_ok_and(|host| {
            host.rsplit_once(':').is_some_and(|(name, port)| {
                (name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost"))
                    && port == server.port.to_string()
            })
        }),
        _ => false,
    };
    if !host_is_ours {
        return Some((StatusCode::FORBIDDEN, "this Host is not served"));
    }
    if !headers
        .get_all(header::ORIGIN)
        .iter()
        .all(|origin| origin.to_str().is_ok_and(loopback_origin))
    {
        return Some((StatusCode::FORBIDDEN, "this Origin is not allowed"));
    }
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());
    if !token.is_some_and(|token| same_token(&server.digest, token)) {
        return Some((StatusCode::UNAUTHORIZED, "a bearer token is required"));
    }
    None
}

/// Compares digests of the tokens without stopping at the first difference.
fn same_token(expected: &[u8; 32], presented: &str) -> bool {
    let presented: [u8; 32] = Sha256::digest(presented.as_bytes()).into();
    let difference = expected
        .iter()
        .zip(presented)
        .fold(0u8, |sum, (a, b)| sum | (a ^ b));
    std::hint::black_box(difference) == 0
}

/// `http(s)://` and then `127.0.0.1`, `localhost` or `[::1]`, with or without a port.
fn loopback_origin(origin: &str) -> bool {
    let Some(authority) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|host| {
        authority.strip_prefix(host).is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix(':')
                    .is_some_and(|port| port.parse::<u16>().is_ok())
        })
    })
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (status, message.to_owned()).into_response()
}

fn json_reply(body: String) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn answer(State(server): State<Arc<Server>>, request: Request) -> Response {
    if let Some((status, message)) = refusal(&server, request.headers()) {
        let mut response = refuse(status, message);
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        return response;
    }
    if request.uri().path() != PATH {
        return refuse(StatusCode::NOT_FOUND, "not found");
    }
    let (parts, body) = request.into_parts();
    let id = parts
        .headers
        .get(SESSION_HEADER)
        .map(|id| id.to_str().unwrap_or_default().to_owned());
    match parts.method {
        Method::POST => post(&server, &parts.headers, id, body).await,
        Method::DELETE => delete(&server, id).await,
        // The server never sends messages outside the reply to a request.
        _ => (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "POST, DELETE")],
        )
            .into_response(),
    }
}

async fn delete(server: &Server, id: Option<String>) -> Response {
    let Some(id) = id else {
        return refuse(StatusCode::BAD_REQUEST, "no mcp-session-id");
    };
    let ended = lock(&server.registry).end(&id);
    let Some(ended) = ended else {
        return refuse(StatusCode::NOT_FOUND, "no such session");
    };
    let _ = ended.await;
    StatusCode::OK.into_response()
}

async fn post(server: &Server, headers: &HeaderMap, id: Option<String>, body: Body) -> Response {
    let Ok(bytes) = to_bytes(body, MAX_LINE).await else {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "message too long");
    };
    let message: Value = match serde_json::from_slice(&bytes) {
        Ok(message @ Value::Object(_)) => message,
        parsed => {
            let (code, text) = match parsed {
                Ok(_) => (-32600, "invalid request: one message at a time".to_owned()),
                Err(error) => (-32700, format!("parse error: {error}")),
            };
            let reply = error_reply(Value::Null, code, &text).to_string();
            return (StatusCode::BAD_REQUEST, json_reply(reply)).into_response();
        }
    };
    match id {
        Some(id) => {
            let Some(entry) = server.session(&id) else {
                return refuse(StatusCode::NOT_FOUND, "no such session");
            };
            let (out, replies) = mpsc::unbounded_channel();
            let expects_reply = message.get("id").is_some();
            let streams = message["method"] == "tools/call"
                && !message["params"]["_meta"]["progressToken"].is_null()
                && accepts_events(headers);
            match lock(&entry.session).as_mut() {
                Some(session) => session.dispatch(message, &out),
                None => return refuse(StatusCode::NOT_FOUND, "no such session"),
            }
            drop(out);
            if !expects_reply {
                return StatusCode::ACCEPTED.into_response();
            }
            if streams {
                events(replies)
            } else {
                last_reply(replies).await
            }
        }
        None if message["method"] == "initialize" && message.get("id").is_some() => {
            open(server, message).await
        }
        None => refuse(StatusCode::BAD_REQUEST, "no mcp-session-id"),
    }
}

/// Opens a session for an `initialize` and answers it, with the session's id in the header.
async fn open(server: &Server, message: Value) -> Response {
    // An Imperium session refuses this server once it has read its name. It gets that answer
    // without a session, so it holds neither a place nor a daemon connection.
    if message["params"]["clientInfo"]["name"] == OWN_CLIENT {
        let result = initialize(&message["params"], None);
        let reply = serde_json::json!({"jsonrpc": "2.0", "id": message["id"], "result": result});
        return json_reply(reply.to_string());
    }
    let Some(slot) = server.reserve() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "too many sessions");
    };
    let connected = tokio::time::timeout(CONNECT_LIMIT, (server.connect)()).await;
    let Ok(Ok(client)) = connected else {
        return refuse(
            StatusCode::BAD_GATEWAY,
            "could not reach the Imperium daemon",
        );
    };
    let Ok(id) = random_hex::<16>() else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "no session id");
    };
    let bridge = server
        .options
        .bridge
        .clone()
        .map(|options| Arc::new(Bridge::new(options)));
    let mut session = Session::start(
        client,
        bridge,
        Some(Arc::clone(&server.connect)),
        ReconnectPolicy::default(),
        server.options.harness,
    );
    let (out, replies) = mpsc::unbounded_channel();
    session.dispatch(message, &out);
    drop(out);
    let mut response = last_reply(replies).await;
    let refused = {
        let mut registry = lock(&server.registry);
        if registry.closed {
            Some(session)
        } else {
            let entry = Entry {
                session: Mutex::new(Some(session)),
                last: Mutex::new(Instant::now()),
            };
            registry.sessions.insert(id.clone(), Arc::new(entry));
            None
        }
    };
    // Held until the session is counted as open.
    drop(slot);
    if let Some(session) = refused {
        session.close().await;
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "the server is stopping");
    }
    if let Ok(id) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(SESSION_HEADER, id);
    }
    response
}

fn accepts_events(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.contains("text/event-stream"))
}

/// The progress and the reply of one call as server-sent events, one message each.
fn events(replies: mpsc::UnboundedReceiver<String>) -> Response {
    let stream = futures_util::stream::unfold(replies, |mut replies| async move {
        let line = replies.recv().await?;
        Some((Ok::<_, Infallible>(Event::default().data(line)), replies))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// The reply to one request as JSON; its progress is dropped. A cancelled request has none.
async fn last_reply(mut replies: mpsc::UnboundedReceiver<String>) -> Response {
    let mut last = None;
    while let Some(line) = replies.recv().await {
        last = Some(line);
    }
    match last.filter(|line| {
        serde_json::from_str::<Value>(line).is_ok_and(|reply| reply.get("id").is_some())
    }) {
        Some(reply) => json_reply(reply),
        None => StatusCode::ACCEPTED.into_response(),
    }
}
