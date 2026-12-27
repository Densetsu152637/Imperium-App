//! The terminal relay: the app's native side carries terminal traffic, so the webview never holds
//! a terminal connection (docs/07-desktop-ui.md#terminal-relay).
//!
//! The daemon answers `terminal.*` only to the installed desktop app on its local socket. The
//! webview's own connection to the daemon is the loopback socket with a token that any mod's page
//! could also open, so the webview asks the app in Rust, which holds one connection of its own and
//! relays: the window invokes the commands below, and output comes back on a Tauri `Channel`.
//!
//! 1. The commands are callable only from the app's own windows (`plugin_approval::own_window`,
//!    and the access control list: `build.rs` and `capabilities/default.json`).
//! 2. The app's own environment is checked at start for the loader and WebView2 overrides, and
//!    the remote inspector's variables, that the daemon refuses in a peer (`Guard`).
//! 3. Each command names the URL its window is connected to, which must be the URL
//!    `daemon.json` records: a window connected to a remote daemon is told terminals are local
//!    only, so nobody types into a shell on a machine they did not mean.
//! 4. The connection is the daemon's local socket, never loopback TCP, and takes no lease (the
//!    app's own lease already holds the daemon; a second would outlive it).
//! 5. **Main-context mods.** A trusted mod that runs in the app's own window could type into the
//!    terminal. The relay asks `mods.list` on its own connection and decides from install state
//!    alone (installed, `main_context`, `trusted`, not `modified`), never from the store or
//!    anything the webview can write: before it opens or attaches a terminal, and at most every
//!    5 s after. A positive answer is latched until the app restarts, even if the mod is then
//!    turned off or removed, because it may already have run in the window.
//!
//! Output carries the daemon's sequence numbers. Each window keeps the number it expects next; a
//! chunk that skips ahead (output dropped on the way) is reported as `lagged`, and the window
//! attaches again from where it was. Logs name terminal ids and sizes, never bytes.

#![allow(clippy::too_many_arguments)] // Tauri commands take what the window sends, plus state.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use imperium_client::Client;
use imperium_protocol::jsonrpc::Notification;
use imperium_protocol::methods::{
    Method, ModList, ModListParams, Peer, TERMINAL_CHANGED, TERMINAL_OUTPUT, TerminalAttach,
    TerminalAttachParams, TerminalAttachResult, TerminalChangedParams, TerminalClose,
    TerminalDetach, TerminalInfo, TerminalInput, TerminalInputParams, TerminalList,
    TerminalListParams, TerminalListResult, TerminalOpen, TerminalOpenParams, TerminalOutputParams,
    TerminalRef, TerminalResize, TerminalResizeParams,
};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Runtime, WebviewWindow};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::mod_latch::ModLatch;
use crate::plugin_approval::{Guard, local_endpoint, own_window};

/// How long the daemon may take to answer one call.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long making the connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the install state is asked again while terminals are attached.
const MODS_EVERY: Duration = Duration::from_secs(5);
/// The most output held for a window, or for a terminal being opened, before its attach answers.
const HELD_BYTES: usize = 4 * 1024 * 1024;
/// The most base64 characters one `terminal_input` call may carry (64 KiB of bytes and a margin).
const INPUT_CHARS: usize = 96 * 1024;

/// What a window receives on the `Channel` it passed to `terminal_open` or `terminal_attach`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    /// Output: `data` (base64) starts at running byte offset `seq`.
    Output {
        terminal_id: String,
        seq: u64,
        data: String,
    },
    /// Output was lost on the way: nothing more comes for this terminal until the window
    /// attaches again (from the end of what it has).
    Lagged { terminal_id: String },
    /// The terminal changed (its shell exited, its title changed).
    Changed { info: TerminalInfo },
    /// Another window closed the terminal.
    Closed { terminal_id: String },
    /// The connection to the daemon ended; attach again to continue.
    Disconnected,
    /// Terminals are refused until the app restarts, and every attachment is gone.
    Refused { reason: String },
}

/// Where a window's events go.
pub(crate) trait Events: Send + Sync {
    /// Sends one event; `false` when the window is gone.
    fn send(&self, event: TerminalEvent) -> bool;
}

impl Events for Channel<TerminalEvent> {
    fn send(&self, event: TerminalEvent) -> bool {
        Channel::send(self, event).is_ok()
    }
}

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// One connection to the daemon, as the relay uses it.
pub(crate) trait Link: Send + Sync {
    fn call(
        &self,
        method: &'static str,
        params: serde_json::Value,
    ) -> Boxed<Result<serde_json::Value, String>>;
    /// Whether the connection has ended.
    fn closed(&self) -> bool;
}

/// A connection and the notifications the daemon sends on it.
pub(crate) struct Connected {
    pub(crate) link: Arc<dyn Link>,
    pub(crate) inbound: mpsc::UnboundedReceiver<Notification>,
}

/// Where the relay's daemon is, and how it connects.
pub(crate) trait Connector: Send + Sync {
    /// The URL `daemon.json` records, or why there is no daemon the relay may use.
    fn daemon_url(&self) -> Result<String, String>;
    fn connect(&self) -> Boxed<Result<Connected, String>>;
}

/// The daemon on this computer's local socket, from its endpoint file.
struct Local;

/// The URL and local socket an endpoint names. Terminals travel only over the local socket:
/// without one there is no fallback to loopback TCP, which the daemon would refuse and which any
/// local process could reach.
fn local_only(
    endpoint: &imperium_protocol::discovery::DaemonEndpoint,
) -> Result<(&str, &str), String> {
    let socket = endpoint
        .socket
        .as_deref()
        .filter(|socket| !socket.is_empty())
        .ok_or_else(|| {
            "the daemon serves no local socket (turned off by `daemon.socket`, or it could not \
             open it; see the daemon log), and terminals travel only over it, never over \
             loopback TCP"
                .to_string()
        })?;
    Ok((endpoint.url.as_str(), socket))
}

impl Connector for Local {
    fn daemon_url(&self) -> Result<String, String> {
        let endpoint = local_endpoint()?;
        local_only(&endpoint).map(|(url, _)| url.to_string())
    }

    fn connect(&self) -> Boxed<Result<Connected, String>> {
        Box::pin(async {
            let endpoint = local_endpoint()?;
            let (_, socket) = local_only(&endpoint)?;
            let peer = Peer {
                name: "imperium-desktop".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            };
            let connecting =
                Client::connect_socket(socket, &endpoint.token, Some(endpoint.pid), peer);
            let client = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
                Ok(result) => result.map_err(|error| error.to_string())?,
                Err(_) => {
                    return Err("imperium-core did not answer on its local socket in time".into());
                }
            };
            let (caller, notifications) = client.into_split();
            Ok(Connected {
                link: Arc::new(SocketLink(caller)),
                inbound: notifications.into_receiver(),
            })
        })
    }
}

struct SocketLink(imperium_client::Caller);

impl Link for SocketLink {
    fn call(
        &self,
        method: &'static str,
        params: serde_json::Value,
    ) -> Boxed<Result<serde_json::Value, String>> {
        let caller = self.0.clone();
        Box::pin(async move {
            caller
                .call_value(method, params)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// The first of WebKitGTK's remote-inspector variables in `names`. They would let another
/// process drive the window that types into terminals, so the relay refuses them on top of the
/// shared list (`Guard`); the shared list leaves them alone, as the plugin approval does.
pub(crate) fn inspector_variable<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<String> {
    names
        .into_iter()
        .find(|name| {
            matches!(
                *name,
                "WEBKIT_INSPECTOR_SERVER" | "WEBKIT_INSPECTOR_HTTP_SERVER"
            )
        })
        .map(str::to_string)
}

/// Whether `url` is the app's own page: the app's protocol, or the dev server's in a debug build.
fn own_origin(url: &tauri::Url) -> bool {
    let address = (url.scheme(), url.host_str(), url.port());
    matches!(
        address,
        ("tauri", Some("localhost"), None) | ("http" | "https", Some("tauri.localhost"), None)
    ) || (cfg!(debug_assertions) && matches!(address, ("http", Some("localhost"), Some(1420))))
}

/// `Ok` when the window holds the app's own page, by the address Tauri recorded for it (not
/// anything the page says), and any `Origin` the request carries is that page's. The access
/// control list treats a page on the app's registered `imperium-mod` protocol as local to the
/// window that holds it, so this refusal is what keeps a mod's page out.
pub(crate) fn own_page(
    window_url: Option<&tauri::Url>,
    headers: &tauri::http::HeaderMap,
) -> Result<(), String> {
    let refused = || Err("terminals are used only from the app's own pages".to_string());
    let Some(page) = window_url.filter(|url| own_origin(url)) else {
        return refused();
    };
    let Some(origin) = headers.get("origin") else {
        return Ok(());
    };
    match origin
        .to_str()
        .ok()
        .and_then(|text| text.parse::<tauri::Url>().ok())
    {
        Some(origin)
            if origin.scheme() == page.scheme()
                && origin.host_str() == page.host_str()
                && origin.port() == page.port() =>
        {
            Ok(())
        }
        _ => refused(),
    }
}

/// Whether two daemon URLs are the same one (a trailing slash does not matter).
fn same_url(window: &str, daemon: &str) -> bool {
    let window = window.trim_end_matches('/');
    !window.is_empty() && window == daemon.trim_end_matches('/')
}

/// The decoded length of base64 text.
fn decoded_len(base64: &str) -> u64 {
    let padding = base64
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'=')
        .count();
    (base64.len() / 4 * 3).saturating_sub(padding) as u64
}

/// Whether `value` is plain text for an id: 1 to 256 characters, none a control character.
fn plain_id(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 256 && !value.chars().any(char::is_control)
}

/// A piece of output.
#[derive(Debug, Clone)]
struct Chunk {
    seq: u64,
    data: String,
    len: u64,
}

impl Chunk {
    fn end(&self) -> u64 {
        self.seq + self.len
    }
}

enum Flow {
    /// Waiting for the attach's answer: output is kept until its sequence number is known.
    Waiting { held: Vec<Chunk>, bytes: usize },
    /// Delivering; `next` is the sequence number expected.
    Live { next: u64 },
    /// Output was lost: nothing is sent until the window attaches again.
    Lost,
}

struct Sink {
    window: String,
    events: Arc<dyn Events>,
    flow: Flow,
}

impl Sink {
    fn waiting(window: &str, events: Arc<dyn Events>, held: Vec<Chunk>) -> Self {
        let bytes = held.iter().map(|chunk| chunk.data.len()).sum();
        Sink {
            window: window.to_string(),
            events,
            flow: Flow::Waiting { held, bytes },
        }
    }

    /// Sends the chunk if it is the next one; a chunk from the past is dropped, one that skips
    /// ahead (or overlaps what was sent) is reported as lagged. `false` when the window is gone.
    fn deliver(&mut self, terminal: &str, chunk: Chunk) -> bool {
        match &mut self.flow {
            Flow::Waiting { held, bytes } => {
                *bytes += chunk.data.len();
                held.push(chunk);
                if *bytes > HELD_BYTES {
                    return self.lose(terminal);
                }
                true
            }
            Flow::Live { next } => {
                if chunk.end() <= *next {
                    return true;
                }
                if chunk.seq != *next {
                    return self.lose(terminal);
                }
                *next = chunk.end();
                self.events.send(TerminalEvent::Output {
                    terminal_id: terminal.to_string(),
                    seq: chunk.seq,
                    data: chunk.data,
                })
            }
            Flow::Lost => true,
        }
    }

    fn lose(&mut self, terminal: &str) -> bool {
        self.flow = Flow::Lost;
        self.events.send(TerminalEvent::Lagged {
            terminal_id: terminal.to_string(),
        })
    }

    /// The attach answered: output continues from `next`, with what was held meanwhile.
    fn start(&mut self, terminal: &str, next: u64) -> bool {
        let held = match std::mem::replace(&mut self.flow, Flow::Live { next }) {
            Flow::Waiting { held, .. } => held,
            other => {
                self.flow = other;
                return true;
            }
        };
        held.into_iter().all(|chunk| self.deliver(terminal, chunk))
    }
}

#[derive(Default)]
struct Routes {
    sinks: HashMap<String, Vec<Sink>>,
    /// Terminals being opened: output for one not yet known is kept for its answer.
    opening: u32,
    orphans: HashMap<String, Vec<Chunk>>,
    orphan_bytes: usize,
    /// How many times each window was forgotten: a command that began before and ends after
    /// one belongs to a window that has closed.
    forgets: HashMap<String, u64>,
    /// Terminals whose last sink was dropped because its window was gone: the connection is
    /// still attached to them, and the relay detaches it.
    dead: Vec<String>,
}

impl Routes {
    fn attached(&self) -> bool {
        self.sinks.values().any(|sinks| !sinks.is_empty())
    }

    /// Registers the window's sink for the terminal, replacing its earlier one.
    fn register(&mut self, terminal: &str, sink: Sink) {
        let sinks = self.sinks.entry(terminal.to_string()).or_default();
        sinks.retain(|old| old.window != sink.window);
        sinks.push(sink);
    }

    fn remove(&mut self, terminal: &str, window: &str) {
        if let Some(sinks) = self.sinks.get_mut(terminal) {
            sinks.retain(|sink| sink.window != window);
            if sinks.is_empty() {
                self.sinks.remove(terminal);
            }
        }
    }

    fn forgets(&self, window: &str) -> u64 {
        self.forgets.get(window).copied().unwrap_or(0)
    }

    /// Drops a terminal's entry once no sink is left, noting it for a detach.
    fn note_if_empty(&mut self, terminal: &str) {
        if self.sinks.get(terminal).is_some_and(Vec::is_empty) {
            self.sinks.remove(terminal);
            self.dead.push(terminal.to_string());
        }
    }

    fn output(&mut self, terminal: &str, chunk: Chunk) {
        if let Some(sinks) = self.sinks.get_mut(terminal) {
            sinks.retain_mut(|sink| sink.deliver(terminal, chunk.clone()));
            self.note_if_empty(terminal);
        } else if self.opening > 0 && self.orphan_bytes + chunk.data.len() <= HELD_BYTES {
            self.orphan_bytes += chunk.data.len();
            self.orphans
                .entry(terminal.to_string())
                .or_default()
                .push(chunk);
        }
    }

    fn broadcast(&mut self, terminal: &str, event: &TerminalEvent) {
        if let Some(sinks) = self.sinks.get_mut(terminal) {
            sinks.retain(|sink| sink.events.send(event.clone()));
            self.note_if_empty(terminal);
        }
    }

    fn lagged(&mut self, terminal: &str) {
        if let Some(sinks) = self.sinks.get_mut(terminal) {
            sinks.retain_mut(|sink| sink.lose(terminal));
            self.note_if_empty(terminal);
        }
    }

    /// Tells every window once, then forgets them all.
    fn end_all(&mut self, event: &TerminalEvent) {
        let mut told: Vec<String> = Vec::new();
        for sink in self.sinks.drain().flat_map(|(_, sinks)| sinks) {
            if !told.contains(&sink.window) {
                told.push(sink.window.clone());
                sink.events.send(event.clone());
            }
        }
        self.orphans.clear();
        self.orphan_bytes = 0;
    }
}

/// A live connection and the tasks that serve it. Dropping it ends them, which drops the
/// connection.
struct Live {
    link: Arc<dyn Link>,
    epoch: u64,
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Live {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// How the relay is timed; tests shorten it.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    pub(crate) mods_every: Duration,
}

struct Inner {
    connector: Arc<dyn Connector>,
    timing: Timing,
    connection: tokio::sync::Mutex<Option<Live>>,
    epoch: AtomicU64,
    routes: Mutex<Routes>,
    /// What refuses terminals until the app restarts, shared with file saving.
    latch: ModLatch,
    last_clear: Mutex<Option<Instant>>,
    /// The remote-inspector variable the app was started with, if any (see [`inspector_variable`]).
    inspector: Option<String>,
}

/// The relay, managed by the app: one per process, so a latched refusal lasts until it restarts.
#[derive(Clone)]
pub struct Relay(Arc<Inner>);

impl Relay {
    pub fn new(latch: ModLatch) -> Self {
        let names: Vec<String> = std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        Self::build(
            Arc::new(Local),
            Timing {
                mods_every: MODS_EVERY,
            },
            names.iter().map(String::as_str),
            latch,
        )
    }

    #[cfg(test)]
    pub(crate) fn with(connector: Arc<dyn Connector>, timing: Timing) -> Self {
        Self::with_environment(connector, timing, [])
    }

    #[cfg(test)]
    pub(crate) fn with_environment<'a>(
        connector: Arc<dyn Connector>,
        timing: Timing,
        environment: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let latch = ModLatch::with_policy(Box::new(|| None));
        Self::build(connector, timing, environment, latch)
    }

    fn build<'a>(
        connector: Arc<dyn Connector>,
        timing: Timing,
        environment: impl IntoIterator<Item = &'a str>,
        latch: ModLatch,
    ) -> Self {
        Relay(Arc::new(Inner {
            inspector: inspector_variable(environment),
            connector,
            timing,
            connection: tokio::sync::Mutex::new(None),
            epoch: AtomicU64::new(0),
            routes: Mutex::new(Routes::default()),
            latch,
            last_clear: Mutex::new(None),
        }))
    }

    /// The checks every command makes before anything is sent. `window_url` is the address
    /// Tauri recorded for the window and `headers` are the request's (see [`own_page`]). The
    /// `url` match (step 3) is a usability guard that tells a user their window is attached to
    /// another daemon; it is not the security boundary, which is the daemon's own identity check.
    fn gate(
        &self,
        window: &str,
        window_url: Option<&tauri::Url>,
        headers: &tauri::http::HeaderMap,
        guard: &Guard,
        url: &str,
    ) -> Result<(), String> {
        if !own_window(window) {
            return Err("terminals are used only from the app's own windows".into());
        }
        own_page(window_url, headers)?;
        if let Some(variable) = guard.refused() {
            return Err(format!(
                "{variable} is set in this app's environment, which could change what the app \
                 loads: start Imperium without it. Terminals are off."
            ));
        }
        if let Some(variable) = &self.0.inspector {
            return Err(format!(
                "{variable} is set in this app's environment, which lets another process drive \
                 the window that types into terminals: start Imperium without it. Terminals are off."
            ));
        }
        self.0.refusal()?;
        let daemon = self.0.connector.daemon_url()?;
        if !same_url(url, &daemon) {
            return Err(
                "terminals are local only: this window is connected to another imperium-core than \
                 the one on this computer, and a terminal there is not one you meant"
                    .into(),
            );
        }
        Ok(())
    }

    /// A window closed: it stops receiving, and a terminal nothing else is attached to is
    /// detached (it keeps running).
    pub async fn forget_window(&self, window: &str) {
        let idle: Vec<String> = {
            let mut routes = self.0.lock_routes();
            *routes.forgets.entry(window.to_string()).or_default() += 1;
            let mut idle = Vec::new();
            for (terminal, sinks) in &mut routes.sinks {
                let before = sinks.len();
                sinks.retain(|sink| sink.window != window);
                if before > 0 && sinks.is_empty() {
                    idle.push(terminal.clone());
                }
            }
            routes.sinks.retain(|_, sinks| !sinks.is_empty());
            idle
        };
        for terminal in idle {
            tracing::debug!(terminal = %terminal, window, "terminal detached: its window closed");
            let _ = self
                .0
                .call::<TerminalDetach>(TerminalRef {
                    terminal_id: terminal,
                })
                .await;
        }
    }

    pub(crate) async fn open(
        &self,
        window: &str,
        events: Arc<dyn Events>,
        session_id: String,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalInfo, String> {
        self.0.ensure_clear(true).await?;
        let forgets = {
            let mut routes = self.0.lock_routes();
            routes.opening += 1;
            routes.forgets(window)
        };
        let answer = self
            .0
            .call::<TerminalOpen>(TerminalOpenParams {
                session_id,
                cols,
                rows,
            })
            .await;
        let gone = {
            let mut routes = self.0.lock_routes();
            routes.opening -= 1;
            let held = match &answer {
                Ok(info) => routes.orphans.remove(&info.terminal_id).unwrap_or_default(),
                Err(_) => Vec::new(),
            };
            if routes.opening == 0 {
                routes.orphans.clear();
                routes.orphan_bytes = 0;
            }
            let info = answer.as_ref().map_err(Clone::clone)?;
            // A new terminal's output starts at 0. A window that closed while the terminal
            // opened is not registered: nothing would ever detach it.
            let mut sink = Sink::waiting(window, events, held);
            let alive = routes.forgets(window) == forgets && sink.start(&info.terminal_id, 0);
            if alive {
                routes.register(&info.terminal_id, sink);
                tracing::debug!(terminal = %info.terminal_id, cols = info.cols, rows = info.rows, "terminal opened");
            }
            !alive
        };
        let info = answer?;
        if gone {
            self.detach_unwatched(&info.terminal_id).await;
            return Err("the window closed while the terminal opened; it was detached".into());
        }
        Ok(info)
    }

    /// Detaches the connection from a terminal nothing is attached to.
    async fn detach_unwatched(&self, terminal: &str) {
        if !self.0.lock_routes().sinks.contains_key(terminal) {
            let _ = self
                .0
                .call::<TerminalDetach>(TerminalRef {
                    terminal_id: terminal.to_string(),
                })
                .await;
        }
    }

    pub(crate) async fn attach(
        &self,
        window: &str,
        events: Arc<dyn Events>,
        terminal_id: String,
        since: Option<u64>,
    ) -> Result<TerminalAttachResult, String> {
        self.0.ensure_clear(true).await?;
        // Registered before asking, so output sent right after the daemon attaches is kept.
        let forgets = {
            let mut routes = self.0.lock_routes();
            routes.register(&terminal_id, Sink::waiting(window, events, Vec::new()));
            routes.forgets(window)
        };
        let answer = self
            .0
            .call::<TerminalAttach>(TerminalAttachParams {
                terminal_id: terminal_id.clone(),
                since,
            })
            .await;
        let gone = {
            let mut routes = self.0.lock_routes();
            match &answer {
                Ok(result) => {
                    // A window that closed meanwhile has no sink left (`forget_window` took it).
                    let next = result.seq + decoded_len(&result.replay);
                    let alive = routes.forgets(window) == forgets
                        && routes
                            .sinks
                            .get_mut(&terminal_id)
                            .and_then(|sinks| sinks.iter_mut().find(|sink| sink.window == window))
                            .is_some_and(|sink| sink.start(&terminal_id, next));
                    if alive {
                        tracing::debug!(
                            terminal = %terminal_id,
                            replay_bytes = decoded_len(&result.replay),
                            truncated = result.truncated,
                            "terminal attached"
                        );
                    } else {
                        routes.remove(&terminal_id, window);
                    }
                    !alive
                }
                Err(_) => {
                    routes.remove(&terminal_id, window);
                    false
                }
            }
        };
        if gone {
            self.detach_unwatched(&terminal_id).await;
            return Err("the window closed while the terminal attached; it was detached".into());
        }
        answer
    }

    pub(crate) async fn detach(&self, window: &str, terminal_id: String) -> Result<(), String> {
        self.0.ensure_clear(false).await?;
        let last = {
            let mut routes = self.0.lock_routes();
            routes.remove(&terminal_id, window);
            !routes.sinks.contains_key(&terminal_id)
        };
        if last {
            self.0
                .call::<TerminalDetach>(TerminalRef { terminal_id })
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn input(&self, terminal_id: String, data: String) -> Result<(), String> {
        if data.len() > INPUT_CHARS {
            return Err("terminal input is at most 64 KiB per call".into());
        }
        self.0.ensure_clear(false).await?;
        tracing::trace!(terminal = %terminal_id, chars = data.len(), "terminal input");
        self.0
            .call::<TerminalInput>(TerminalInputParams { terminal_id, data })
            .await
            .map(drop)
    }

    pub(crate) async fn resize(
        &self,
        terminal_id: String,
        cols: u16,
        rows: u16,
    ) -> Result<(), String> {
        self.0.ensure_clear(false).await?;
        tracing::debug!(terminal = %terminal_id, cols, rows, "terminal resized");
        self.0
            .call::<TerminalResize>(TerminalResizeParams {
                terminal_id,
                cols,
                rows,
            })
            .await
            .map(drop)
    }

    pub(crate) async fn close(&self, window: &str, terminal_id: String) -> Result<(), String> {
        self.0.ensure_clear(false).await?;
        self.0
            .call::<TerminalClose>(TerminalRef {
                terminal_id: terminal_id.clone(),
            })
            .await?;
        let mut routes = self.0.lock_routes();
        routes.broadcast(
            &terminal_id,
            &TerminalEvent::Closed {
                terminal_id: terminal_id.clone(),
            },
        );
        routes.sinks.remove(&terminal_id);
        tracing::debug!(terminal = %terminal_id, window, "terminal closed");
        Ok(())
    }

    pub(crate) async fn list(&self, session_id: String) -> Result<TerminalListResult, String> {
        self.0.ensure_clear(false).await?;
        self.0
            .call::<TerminalList>(TerminalListParams { session_id })
            .await
    }
}

impl Inner {
    fn lock_routes(&self) -> std::sync::MutexGuard<'_, Routes> {
        self.routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `Err` with the reason when terminals are refused until the app restarts.
    fn refusal(&self) -> Result<(), String> {
        self.latch.refusal()
    }

    /// The live connection, made first when there is none (or it ended). Boxed: the watcher it
    /// starts calls back here, and a boxed future is how Rust is told that loop is `Send`.
    fn link(self: &Arc<Self>) -> Boxed<Result<Arc<dyn Link>, String>> {
        let this = Arc::clone(self);
        Box::pin(async move {
            this.refusal()?;
            let mut connection = this.connection.lock().await;
            if let Some(live) = &*connection {
                if !live.link.closed() {
                    return Ok(Arc::clone(&live.link));
                }
                *connection = None;
                this.lost(this.epoch.load(Ordering::SeqCst));
            }
            let Connected { link, inbound } = this.connector.connect().await?;
            let epoch = this.epoch.fetch_add(1, Ordering::SeqCst) + 1;
            let router = tokio::spawn(route(Arc::downgrade(&this), epoch, inbound));
            let watcher = tokio::spawn(watch(Arc::downgrade(&this), epoch));
            *connection = Some(Live {
                link: Arc::clone(&link),
                epoch,
                tasks: [router, watcher],
            });
            *this
                .last_clear
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            Ok(link)
        })
    }

    /// Calls `M` on the live connection, giving up after [`CALL_TIMEOUT`].
    async fn call<M: Method>(self: &Arc<Self>, params: M::Params) -> Result<M::Result, String> {
        let link = self.link().await?;
        let params = serde_json::to_value(params).map_err(|error| error.to_string())?;
        let answer = match tokio::time::timeout(CALL_TIMEOUT, link.call(M::NAME, params)).await {
            Ok(answer) => answer?,
            Err(_) => return Err(format!("{} did not answer in time", M::NAME)),
        };
        serde_json::from_value(answer).map_err(|error| error.to_string())
    }

    /// Refuses when a main-context mod is installed (see the module's step 5): always when
    /// `force`, otherwise when the last answer is older than the interval.
    async fn ensure_clear(self: &Arc<Self>, force: bool) -> Result<(), String> {
        // The other relay may have latched: then the attachments here end too.
        if let Err(reason) = self.refusal() {
            self.shut(reason.clone()).await;
            return Err(reason);
        }
        if !force {
            let last = *self
                .last_clear
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.is_some_and(|at| at.elapsed() < self.timing.mods_every) {
                return Ok(());
            }
        }
        // A failed question refuses this call and nothing more: only an answer latches.
        let list = self.call::<ModList>(ModListParams {}).await?;
        if let Err(reason) = self.latch.judge(&list) {
            self.shut(reason.clone()).await;
            return Err(reason);
        }
        *self
            .last_clear
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
        Ok(())
    }

    /// Ends terminals once refused: every window is told, every attachment is dropped, and the
    /// connection ends.
    async fn shut(self: &Arc<Self>, reason: String) {
        self.lock_routes()
            .end_all(&TerminalEvent::Refused { reason });
        self.connection.lock().await.take();
    }

    /// The connection of `epoch` ended: windows are told, and the next command connects again.
    fn lost(&self, epoch: u64) {
        if self.epoch.load(Ordering::SeqCst) == epoch {
            self.lock_routes().end_all(&TerminalEvent::Disconnected);
        }
    }

    /// Detaches the connection from terminals whose last window's channel failed to send.
    fn detach_dead(self: &Arc<Self>) {
        let dead = std::mem::take(&mut self.lock_routes().dead);
        for terminal in dead {
            let inner = Arc::clone(self);
            tokio::spawn(async move {
                tracing::debug!(terminal = %terminal, "terminal detached: no window receives it");
                let _ = inner
                    .call::<TerminalDetach>(TerminalRef {
                        terminal_id: terminal,
                    })
                    .await;
            });
        }
    }

    fn on_notification(&self, notification: &Notification) {
        match notification.method.as_str() {
            TERMINAL_OUTPUT => {
                let Ok(output) =
                    serde_json::from_value::<TerminalOutputParams>(notification.params.clone())
                else {
                    return;
                };
                let mut routes = self.lock_routes();
                match (output.seq, output.data) {
                    (Some(seq), Some(data)) if !output.lagged => {
                        let len = decoded_len(&data);
                        tracing::trace!(terminal = %output.terminal_id, seq, bytes = len, "terminal output");
                        routes.output(&output.terminal_id, Chunk { seq, data, len });
                    }
                    _ => {
                        tracing::debug!(terminal = %output.terminal_id, "terminal output lagged");
                        routes.lagged(&output.terminal_id);
                    }
                }
            }
            TERMINAL_CHANGED => {
                if let Ok(changed) =
                    serde_json::from_value::<TerminalChangedParams>(notification.params.clone())
                {
                    tracing::debug!(terminal = %changed.info.terminal_id, "terminal changed");
                    let terminal = changed.info.terminal_id.clone();
                    self.lock_routes()
                        .broadcast(&terminal, &TerminalEvent::Changed { info: changed.info });
                }
            }
            _ => {}
        }
    }
}

/// Carries the daemon's notifications to the windows until the connection ends.
async fn route(inner: Weak<Inner>, epoch: u64, mut inbound: mpsc::UnboundedReceiver<Notification>) {
    while let Some(notification) = inbound.recv().await {
        let Some(inner) = inner.upgrade() else {
            return;
        };
        inner.on_notification(&notification);
        inner.detach_dead();
    }
    if let Some(inner) = inner.upgrade() {
        // The connection is gone: drop it, so the next command makes another. Dropping it aborts
        // this task, which has nothing left to await.
        {
            let mut connection = inner.connection.lock().await;
            if connection.as_ref().is_some_and(|live| live.epoch == epoch) {
                connection.take();
            }
        }
        inner.lost(epoch);
    }
}

/// Asks for the install state every few seconds while a terminal is attached.
async fn watch(inner: Weak<Inner>, epoch: u64) {
    loop {
        let every = match inner.upgrade() {
            Some(inner) => inner.timing.mods_every,
            None => return,
        };
        tokio::time::sleep(every).await;
        let Some(inner) = inner.upgrade() else {
            return;
        };
        if inner.epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        let attached = inner.lock_routes().attached();
        if attached {
            // A refusal latches and ends everything; a failed question is tried again.
            let _ = inner.ensure_clear(true).await;
        }
    }
}

fn require_plain(values: &[(&str, &str)]) -> Result<(), String> {
    for (name, value) in values {
        if !plain_id(value) {
            return Err(format!("{name} must be 1 to 256 characters of plain text"));
        }
    }
    Ok(())
}

/// Opens a terminal in the session's working folder; this window is attached to it, and its
/// output arrives on `on_event`.
#[tauri::command]
pub async fn terminal_open<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    session_id: String,
    cols: u16,
    rows: u16,
    on_event: Channel<TerminalEvent>,
) -> Result<TerminalInfo, String> {
    crate::remote_servers::refuse_local(&window)?;
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("session_id", &session_id)])?;
    relay
        .open(window.label(), Arc::new(on_event), session_id, cols, rows)
        .await
}

/// Attaches this window to a terminal: the output kept from `since` (all of it when absent) is
/// the answer, and later output arrives on `on_event`.
#[tauri::command]
pub async fn terminal_attach<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    terminal_id: String,
    since: Option<u64>,
    on_event: Channel<TerminalEvent>,
) -> Result<TerminalAttachResult, String> {
    crate::remote_servers::refuse_local(&window)?;
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("terminal_id", &terminal_id)])?;
    relay
        .attach(window.label(), Arc::new(on_event), terminal_id, since)
        .await
}

/// Stops this window receiving the terminal's output; the terminal keeps running.
#[tauri::command]
pub async fn terminal_detach<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    terminal_id: String,
) -> Result<(), String> {
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("terminal_id", &terminal_id)])?;
    relay.detach(window.label(), terminal_id).await
}

/// Sends keystrokes (base64, at most 64 KiB) to the terminal.
#[tauri::command]
pub async fn terminal_input<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    terminal_id: String,
    data: String,
) -> Result<(), String> {
    crate::remote_servers::refuse_local(&window)?;
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("terminal_id", &terminal_id)])?;
    relay.input(terminal_id, data).await
}

/// Sets the terminal's size (the daemon clamps it; the last resize wins).
#[tauri::command]
pub async fn terminal_resize<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    crate::remote_servers::refuse_local(&window)?;
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("terminal_id", &terminal_id)])?;
    relay.resize(terminal_id, cols, rows).await
}

/// Ends the terminal's processes and removes it.
#[tauri::command]
pub async fn terminal_close<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    terminal_id: String,
) -> Result<(), String> {
    crate::remote_servers::refuse_local(&window)?;
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("terminal_id", &terminal_id)])?;
    relay.close(window.label(), terminal_id).await
}

/// A session's terminals, oldest first.
#[tauri::command]
pub async fn terminal_list<R: Runtime>(
    window: WebviewWindow<R>,
    request: tauri::ipc::Request<'_>,
    guard: tauri::State<'_, Guard>,
    relay: tauri::State<'_, Relay>,
    url: String,
    session_id: String,
) -> Result<TerminalListResult, String> {
    crate::remote_servers::refuse_local(&window)?;
    relay.gate(
        window.label(),
        window.url().ok().as_ref(),
        request.headers(),
        &guard,
        &url,
    )?;
    require_plain(&[("session_id", &session_id)])?;
    relay.list(session_id).await
}

/// A window was destroyed: it detaches from every terminal it was attached to.
pub fn window_closed<R: Runtime>(app: &AppHandle<R>, label: &str) {
    use tauri::Manager;
    if let Some(relay) = app.try_state::<Relay>() {
        let relay = relay.inner().clone();
        let label = label.to_string();
        tauri::async_runtime::spawn(async move { relay.forget_window(&label).await });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use serde_json::{Value, json};
    use tauri::test::{INVOKE_KEY, MockRuntime, mock_builder};
    use tauri::webview::InvokeRequest;

    use super::*;

    /// A daemon in process: it records what the relay calls, answers from a table, and lets a
    /// test push notifications and end the connection.
    #[derive(Default)]
    struct Fake {
        url: String,
        no_socket: bool,
        calls: Mutex<Vec<(String, Value)>>,
        mods: Mutex<Vec<Value>>,
        mods_fail: AtomicBool,
        answers: Mutex<HashMap<String, Value>>,
        /// Notifications to push when `terminal.attach` or `terminal.open` is answered.
        on_answer: Mutex<Vec<Notification>>,
        connects: AtomicUsize,
        closed: AtomicBool,
        inbound: Mutex<Option<mpsc::UnboundedSender<Notification>>>,
        /// Runs when `terminal.open` or `terminal.attach` is answered (a window closing then).
        during: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    #[derive(Clone)]
    struct Handle(Arc<Fake>);

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    impl Link for Handle {
        fn call(&self, method: &'static str, params: Value) -> Boxed<Result<Value, String>> {
            let fake = Arc::clone(&self.0);
            Box::pin(async move {
                lock(&fake.calls).push((method.to_string(), params));
                if fake.closed.load(Ordering::SeqCst) {
                    return Err("imperium-core closed the connection".into());
                }
                if method == "mods.list" {
                    if fake.mods_fail.load(Ordering::SeqCst) {
                        return Err("mods.list failed".into());
                    }
                    return Ok(json!({"mods": *lock(&fake.mods), "problems": []}));
                }
                if matches!(method, "terminal.attach" | "terminal.open") {
                    if let Some(hook) = &*lock(&fake.during) {
                        hook();
                    }
                    let pushed: Vec<_> = lock(&fake.on_answer).drain(..).collect();
                    if let Some(sender) = &*lock(&fake.inbound) {
                        for notification in pushed {
                            let _ = sender.send(notification);
                        }
                    }
                }
                let default = match method {
                    "terminal.list" => json!({"terminals": []}),
                    "terminal.attach" => json!({
                        "info": info("t1"), "replay": "", "seq": 0, "truncated": false
                    }),
                    "terminal.open" => info("t1"),
                    _ => json!({}),
                };
                Ok(lock(&fake.answers).get(method).cloned().unwrap_or(default))
            })
        }

        fn closed(&self) -> bool {
            self.0.closed.load(Ordering::SeqCst)
        }
    }

    impl Connector for Handle {
        fn daemon_url(&self) -> Result<String, String> {
            if self.0.no_socket {
                return Err("the daemon serves no local socket".into());
            }
            Ok(self.0.url.clone())
        }

        fn connect(&self) -> Boxed<Result<Connected, String>> {
            let fake = Arc::clone(&self.0);
            Box::pin(async move {
                fake.connects.fetch_add(1, Ordering::SeqCst);
                fake.closed.store(false, Ordering::SeqCst);
                let (sender, inbound) = mpsc::unbounded_channel();
                *lock(&fake.inbound) = Some(sender);
                Ok(Connected {
                    link: Arc::new(Handle(fake)),
                    inbound,
                })
            })
        }
    }

    #[derive(Default)]
    struct Recorder(Mutex<Vec<TerminalEvent>>);

    impl Events for Recorder {
        fn send(&self, event: TerminalEvent) -> bool {
            lock(&self.0).push(event);
            true
        }
    }

    impl Recorder {
        fn take(&self) -> Vec<TerminalEvent> {
            std::mem::take(&mut *lock(&self.0))
        }
    }

    const URL: &str = "ws://127.0.0.1:52011/rpc";

    fn page() -> tauri::Url {
        own_origin_url()
    }

    fn none() -> tauri::http::HeaderMap {
        tauri::http::HeaderMap::new()
    }

    fn fake() -> Handle {
        Handle(Arc::new(Fake {
            url: URL.into(),
            ..Fake::default()
        }))
    }

    fn relay_every(fake: &Handle, every: Duration) -> Relay {
        Relay::with(Arc::new(fake.clone()), Timing { mods_every: every })
    }

    fn relay(fake: &Handle) -> Relay {
        relay_every(fake, Duration::from_millis(40))
    }

    fn info(terminal: &str) -> Value {
        json!({
            "terminal_id": terminal, "session_id": "s1", "title": "sh", "cwd": "/w",
            "shell": "sh", "cols": 80, "rows": 24, "state": "running", "exit_code": null,
            "created_at": 1
        })
    }

    fn output(terminal: &str, seq: u64, data: &str) -> Notification {
        Notification::new(
            TERMINAL_OUTPUT,
            json!({"terminal_id": terminal, "seq": seq, "data": data}),
        )
    }

    fn push(fake: &Handle, notification: Notification) {
        lock(&fake.0.inbound)
            .as_ref()
            .expect("connected")
            .send(notification)
            .unwrap();
    }

    fn module(main_context: bool, trusted: bool, modified: bool) -> Value {
        json!({
            "id": "evil", "name": "Evil", "version": "1", "permissions": [], "panels": [],
            "bundled": false, "source": "", "main_context": main_context, "trusted": trusted,
            "modified": modified
        })
    }

    async fn settle() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    fn called(fake: &Handle, method: &str) -> usize {
        lock(&fake.0.calls)
            .iter()
            .filter(|(name, _)| name == method)
            .count()
    }

    fn output_of(events: &[TerminalEvent]) -> Vec<(String, u64, String)> {
        events
            .iter()
            .filter_map(|event| match event {
                TerminalEvent::Output {
                    terminal_id,
                    seq,
                    data,
                } => Some((terminal_id.clone(), *seq, data.clone())),
                _ => None,
            })
            .collect()
    }

    fn chunk(terminal: &str, seq: u64, data: &str) -> TerminalEvent {
        TerminalEvent::Output {
            terminal_id: terminal.into(),
            seq,
            data: data.into(),
        }
    }

    fn lagged(terminal: &str) -> TerminalEvent {
        TerminalEvent::Lagged {
            terminal_id: terminal.into(),
        }
    }

    #[test]
    fn small_helpers() {
        assert_eq!(decoded_len(""), 0);
        assert_eq!(decoded_len("aGk="), 2);
        assert_eq!(decoded_len("aGVsbG8="), 5);
        assert_eq!(decoded_len("aGVsbG8h"), 6);
        assert_eq!(decoded_len("YQ=="), 1);
        assert!(same_url("ws://h/rpc/", "ws://h/rpc"));
        assert!(!same_url("", ""));
        assert!(!same_url("ws://h:2/rpc", "ws://h:1/rpc"));
        assert!(plain_id("t-1") && !plain_id("") && !plain_id("a\nb"));
    }

    #[test]
    fn without_a_local_socket_the_relay_says_so_and_never_uses_tcp() {
        let endpoint = imperium_protocol::discovery::DaemonEndpoint {
            url: URL.into(),
            token: "t".into(),
            pid: 1,
            protocol: imperium_protocol::PROTOCOL_VERSION,
            socket: None,
        };
        let error = local_only(&endpoint).unwrap_err();
        assert!(error.contains("no local socket") && error.contains("never over loopback TCP"));
        let empty = imperium_protocol::discovery::DaemonEndpoint {
            socket: Some(String::new()),
            ..endpoint.clone()
        };
        assert!(local_only(&empty).is_err());
        let socket = imperium_protocol::discovery::DaemonEndpoint {
            socket: Some("/run/imperium.sock".into()),
            ..endpoint
        };
        assert_eq!(local_only(&socket).unwrap(), (URL, "/run/imperium.sock"));
        // The relay's source has no TCP path and takes no lease: the only way to a daemon is
        // `connect_socket`.
        let source = include_str!("terminal.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        assert!(!production.contains("Client::connect("));
        assert!(!production.contains("TcpStream"));
        assert!(!production.contains(".lease("));
        // The relay's own gate passes on the connector's complaint.
        let handle = Handle(Arc::new(Fake {
            url: URL.into(),
            no_socket: true,
            ..Fake::default()
        }));
        let error = relay(&handle)
            .gate("main", Some(&page()), &none(), &Guard::from_names([]), URL)
            .unwrap_err();
        assert!(error.contains("no local socket"));
    }

    #[test]
    fn a_window_connected_elsewhere_is_refused() {
        let relay = relay(&fake());
        let guard = Guard::from_names([]);
        assert!(
            relay
                .gate("main", Some(&page()), &none(), &guard, URL)
                .is_ok()
        );
        assert!(
            relay
                .gate(
                    "panel-1",
                    Some(&page()),
                    &none(),
                    &guard,
                    "ws://127.0.0.1:52011/rpc/"
                )
                .is_ok()
        );
        for url in [
            "",
            "ws://127.0.0.1:52012/rpc",
            "ws://example.com/rpc",
            "wss://127.0.0.1:52011/rpc",
        ] {
            let error = relay
                .gate("main", Some(&page()), &none(), &guard, url)
                .unwrap_err();
            assert!(error.contains("local only"), "{url}: {error}");
        }
        for window in ["mod-frame", "panel-", "other"] {
            assert!(
                relay
                    .gate(window, Some(&page()), &none(), &guard, URL)
                    .unwrap_err()
                    .contains("own windows")
            );
        }
        // Each remote-inspector variable refuses the relay alone; GTK_MODULES does not.
        for variable in ["WEBKIT_INSPECTOR_SERVER", "WEBKIT_INSPECTOR_HTTP_SERVER"] {
            let refusing = Relay::with_environment(
                Arc::new(fake()),
                Timing {
                    mods_every: MODS_EVERY,
                },
                ["PATH", variable],
            );
            let error = refusing
                .gate("main", Some(&page()), &none(), &guard, URL)
                .unwrap_err();
            assert!(error.contains(variable), "{variable}: {error}");
            assert!(!error.contains("  "), "{error}");
        }
        let fine = Relay::with_environment(
            Arc::new(fake()),
            Timing {
                mods_every: MODS_EVERY,
            },
            ["GTK_MODULES", "PATH"],
        );
        assert!(
            fine.gate("main", Some(&page()), &none(), &guard, URL)
                .is_ok()
        );
        // The shared list is not widened: the inspector variables alone do not refuse it.
        assert!(
            Guard::from_names(["WEBKIT_INSPECTOR_SERVER"])
                .refused()
                .is_none()
        );
    }

    #[tokio::test]
    async fn output_goes_only_to_the_attached_windows_channel() {
        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let (a, b) = (Arc::new(Recorder::default()), Arc::new(Recorder::default()));

        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t2"));
        relay
            .open("panel-1", b.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();

        push(&daemon, output("t1", 0, "aGk="));
        push(&daemon, output("t2", 0, "eW8="));
        push(&daemon, output("t1", 2, "IQ=="));
        push(&daemon, output("t3", 0, "bm9ib2R5"));
        settle().await;
        assert_eq!(a.take(), [chunk("t1", 0, "aGk="), chunk("t1", 2, "IQ==")]);
        assert_eq!(b.take(), [chunk("t2", 0, "eW8=")]);

        // A second window attaches to t1: it gets the kept output as the answer, and then only
        // what follows (output the replay already holds is not sent twice, even when the daemon
        // sent it just as the attach was answered).
        lock(&daemon.0.answers).insert(
            "terminal.attach".into(),
            json!({"info": info("t1"), "replay": "aGkh", "seq": 0, "truncated": false}),
        );
        lock(&daemon.0.on_answer).push(output("t1", 2, "IQ=="));
        let c = Arc::new(Recorder::default());
        let attached = relay
            .attach("panel-2", c.clone(), "t1".into(), None)
            .await
            .unwrap();
        assert_eq!(attached.replay, "aGkh");
        push(&daemon, output("t1", 3, "Lg=="));
        settle().await;
        assert_eq!(c.take(), [chunk("t1", 3, "Lg==")]);
        assert_eq!(a.take(), [chunk("t1", 3, "Lg==")]);
        assert!(output_of(&b.take()).is_empty());
    }

    #[tokio::test]
    async fn a_skipped_chunk_is_lagged_until_the_window_attaches_again() {
        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let a = Arc::new(Recorder::default());
        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        push(&daemon, output("t1", 0, "aGk="));
        push(&daemon, output("t1", 9, "eW8="));
        push(&daemon, output("t1", 11, "eW8="));
        settle().await;
        assert_eq!(a.take(), [chunk("t1", 0, "aGk="), lagged("t1")]);

        // The daemon's own `lagged` notice does the same for a window that was keeping up.
        lock(&daemon.0.answers).insert(
            "terminal.attach".into(),
            json!({"info": info("t1"), "replay": "aGk=", "seq": 2, "truncated": true}),
        );
        let attached = relay
            .attach("main", a.clone(), "t1".into(), Some(2))
            .await
            .unwrap();
        assert!(attached.truncated);
        push(&daemon, output("t1", 4, "IQ=="));
        push(
            &daemon,
            Notification::new(
                TERMINAL_OUTPUT,
                json!({"terminal_id": "t1", "lagged": true}),
            ),
        );
        push(&daemon, output("t1", 5, "IQ=="));
        settle().await;
        assert_eq!(a.take(), [chunk("t1", 4, "IQ=="), lagged("t1")]);
    }

    #[tokio::test]
    async fn changes_close_and_window_close_reach_the_right_windows() {
        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let (a, b) = (Arc::new(Recorder::default()), Arc::new(Recorder::default()));
        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        lock(&daemon.0.answers).insert(
            "terminal.attach".into(),
            json!({"info": info("t1"), "replay": "", "seq": 0, "truncated": false}),
        );
        relay
            .attach("panel-1", b.clone(), "t1".into(), None)
            .await
            .unwrap();

        let mut changed = info("t1");
        changed["state"] = json!("exited");
        changed["exit_code"] = json!(0);
        push(
            &daemon,
            Notification::new(TERMINAL_CHANGED, json!({"info": changed})),
        );
        settle().await;
        for events in [a.take(), b.take()] {
            assert!(
                matches!(&events[..], [TerminalEvent::Changed { info }] if info.terminal_id == "t1")
            );
        }

        // The first window closing leaves the terminal attached for the second.
        relay.forget_window("panel-1").await;
        assert_eq!(called(&daemon, "terminal.detach"), 0);
        push(&daemon, output("t1", 0, "aGk="));
        settle().await;
        assert!(b.take().is_empty());
        assert_eq!(a.take().len(), 1);
        // The last one closing detaches the daemon's connection from the terminal.
        relay.forget_window("main").await;
        assert_eq!(called(&daemon, "terminal.detach"), 1);

        // `terminal_detach` and `terminal_close` do the same by command.
        relay
            .attach("main", a.clone(), "t1".into(), None)
            .await
            .unwrap();
        relay
            .attach("panel-1", b.clone(), "t1".into(), None)
            .await
            .unwrap();
        relay.detach("panel-1", "t1".into()).await.unwrap();
        assert_eq!(called(&daemon, "terminal.detach"), 1);
        relay.close("main", "t1".into()).await.unwrap();
        assert_eq!(called(&daemon, "terminal.close"), 1);
        assert!(a.take().contains(&TerminalEvent::Closed {
            terminal_id: "t1".into()
        }));
        push(&daemon, output("t1", 0, "aGk="));
        settle().await;
        assert!(a.take().is_empty());
    }

    #[tokio::test]
    async fn a_lost_connection_is_told_and_made_again_by_the_next_command() {
        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let a = Arc::new(Recorder::default());
        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        assert_eq!(daemon.0.connects.load(Ordering::SeqCst), 1);
        // The daemon restarts: the old connection ends.
        daemon.0.closed.store(true, Ordering::SeqCst);
        lock(&daemon.0.inbound).take();
        settle().await;
        assert_eq!(a.take(), [TerminalEvent::Disconnected]);
        relay.resize("t1".into(), 100, 30).await.unwrap();
        assert_eq!(daemon.0.connects.load(Ordering::SeqCst), 2);
        assert_eq!(called(&daemon, "terminal.resize"), 1);
    }

    #[tokio::test]
    async fn a_main_context_mod_refuses_every_command_whatever_the_store_says() {
        // No store is consulted anywhere: the relay has only the daemon's install state.
        for command in [
            "open", "attach", "detach", "input", "resize", "close", "list",
        ] {
            let daemon = fake();
            lock(&daemon.0.mods).push(module(true, true, false));
            let relay = relay(&daemon);
            let events = Arc::new(Recorder::default());
            let answer = match command {
                "open" => relay
                    .open("main", events, "s1".into(), 80, 24)
                    .await
                    .map(drop),
                "attach" => relay
                    .attach("main", events, "t1".into(), None)
                    .await
                    .map(drop),
                "detach" => relay.detach("main", "t1".into()).await,
                "input" => relay.input("t1".into(), "aGk=".into()).await,
                "resize" => relay.resize("t1".into(), 80, 24).await,
                "close" => relay.close("main", "t1".into()).await,
                _ => relay.list("s1".into()).await.map(drop),
            };
            let error = answer.unwrap_err();
            assert!(
                error.contains("`evil`") && error.contains("restart"),
                "{command}: {error}"
            );
            // Nothing but the question reached the daemon.
            assert!(
                lock(&daemon.0.calls)
                    .iter()
                    .all(|(method, _)| method == "mods.list"),
                "{command}"
            );
        }
    }

    #[tokio::test]
    async fn the_refusal_latches_until_a_new_relay_is_built() {
        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let a = Arc::new(Recorder::default());
        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        relay.input("t1".into(), "aGk=".into()).await.unwrap();

        // A trusted main-context mod is installed while a terminal is attached: the watcher sees
        // it within the interval, tells the window, and drops the attachment.
        lock(&daemon.0.mods).push(module(true, true, false));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let events = a.take();
        assert!(
            matches!(&events[..], [TerminalEvent::Refused { reason }] if reason.contains("evil")),
            "{events:?}"
        );

        // The mod is turned off or removed: still refused, every command, with no new question.
        lock(&daemon.0.mods).clear();
        let asked = called(&daemon, "mods.list");
        for answer in [
            relay.input("t1".into(), "aGk=".into()).await,
            relay.resize("t1".into(), 80, 24).await,
            relay.detach("main", "t1".into()).await,
            relay.close("main", "t1".into()).await,
            relay.list("s1".into()).await.map(drop),
            relay
                .attach("main", a.clone(), "t1".into(), None)
                .await
                .map(drop),
            relay
                .open("main", a.clone(), "s1".into(), 80, 24)
                .await
                .map(drop),
        ] {
            assert!(answer.unwrap_err().contains("restart"));
        }
        assert_eq!(called(&daemon, "mods.list"), asked);
        assert!(
            relay
                .gate("main", Some(&page()), &none(), &Guard::from_names([]), URL)
                .is_err()
        );

        // An app restart builds a new relay, which works again.
        let fresh = self::relay(&daemon);
        fresh.list("s1".into()).await.unwrap();
    }

    #[tokio::test]
    async fn only_a_trusted_unmodified_main_context_mod_refuses() {
        for (main_context, trusted, modified) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            let daemon = fake();
            lock(&daemon.0.mods).push(module(main_context, trusted, modified));
            let relay = relay(&daemon);
            relay
                .list("s1".into())
                .await
                .unwrap_or_else(|error| panic!("{main_context} {trusted} {modified}: {error}"));
        }
    }

    #[tokio::test]
    async fn the_install_state_is_asked_before_open_and_attach_and_at_most_every_interval() {
        let daemon = fake();
        // A long interval: the watcher and the keystrokes never ask again.
        let relay = relay_every(&daemon, Duration::from_secs(3600));
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let a = Arc::new(Recorder::default());
        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        relay
            .attach("main", a.clone(), "t1".into(), None)
            .await
            .unwrap();
        // Two forced questions (open and attach); the keystrokes after them ask no more.
        assert_eq!(called(&daemon, "mods.list"), 2);
        for _ in 0..20 {
            relay.input("t1".into(), "aGk=".into()).await.unwrap();
        }
        assert_eq!(called(&daemon, "mods.list"), 2);

        // A short interval with nothing attached: the next command after it asks again, and a
        // failed question refuses that command only; nothing is latched.
        let other = fake();
        let relay = relay_every(&other, Duration::from_millis(60));
        relay.list("s1".into()).await.unwrap();
        relay.list("s1".into()).await.unwrap();
        assert_eq!(called(&other, "mods.list"), 1);
        tokio::time::sleep(Duration::from_millis(120)).await;
        other.0.mods_fail.store(true, Ordering::SeqCst);
        assert!(relay.list("s1".into()).await.is_err());
        other.0.mods_fail.store(false, Ordering::SeqCst);
        relay.list("s1".into()).await.unwrap();
        assert_eq!(called(&other, "mods.list"), 3);
    }

    /// A writer the test reads back.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
        type Writer = Captured;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_trace_log_holds_ids_and_sizes_and_no_terminal_data() {
        // The terminal's bytes, as a sentinel, in the places they pass: the replay, the output
        // and the keystrokes (base64, as on the wire).
        const SENTINEL: &str = "SENTINEL-PASSWORD-hunter2";
        const ENCODED: &str = "U0VOVElORUwtUEFTU1dPUkQtaHVudGVyMg==";
        let captured = Captured::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(captured.clone())
            .with_ansi(false)
            .finish();
        // Global, so no other test's earlier, subscriber-less call sites hide events from it;
        // this is the only test that installs one.
        tracing::subscriber::set_global_default(subscriber).expect("the only global subscriber");

        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        let a = Arc::new(Recorder::default());
        relay
            .open("main", a.clone(), "s1".into(), 80, 24)
            .await
            .unwrap();
        lock(&daemon.0.answers).insert(
            "terminal.attach".into(),
            json!({"info": info("t1"), "replay": ENCODED, "seq": 0, "truncated": false}),
        );
        relay
            .attach("main", a.clone(), "t1".into(), None)
            .await
            .unwrap();
        push(&daemon, output("t1", 25, ENCODED));
        push(&daemon, output("t1", 99, ENCODED));
        relay.input("t1".into(), ENCODED.into()).await.unwrap();
        relay.resize("t1".into(), 100, 30).await.unwrap();
        settle().await;
        // The sentinel did reach the window (that is the point of the relay).
        assert_eq!(output_of(&a.take()).len(), 1);
        relay.close("main", "t1".into()).await.unwrap();
        relay.forget_window("main").await;

        let log = String::from_utf8(lock(&captured.0).clone()).unwrap();
        assert!(log.contains("t1"), "{log}");
        assert!(
            log.contains("terminal output") && log.contains("bytes"),
            "{log}"
        );
        assert!(!log.contains(SENTINEL) && !log.contains(ENCODED), "{log}");
        assert!(!log.contains("U0VOVElORUwt"), "{log}");
    }

    // The access control test: the real capability files and the real command list, the way the
    // app registers them, with requests from origins a page, a frame or a mod could have.

    /// The page's own origin: what the app's windows load.
    fn own_origin_url() -> tauri::Url {
        own_origin().parse().unwrap()
    }

    fn own_origin() -> &'static str {
        if cfg!(windows) {
            "http://tauri.localhost"
        } else {
            "tauri://localhost"
        }
    }

    fn app(daemon: &Handle) -> tauri::App<MockRuntime> {
        mock_builder()
            .manage(Guard::from_names([]))
            .manage(relay_every(daemon, MODS_EVERY))
            .manage(crate::remote_servers::RemoteServers::default())
            .register_uri_scheme_protocol(crate::mod_frames::SCHEME, |context, request| {
                crate::mod_frames::serve(context.app_handle(), request)
            })
            .invoke_handler(tauri::generate_handler![
                terminal_open,
                terminal_attach,
                terminal_detach,
                terminal_input,
                terminal_resize,
                terminal_close,
                terminal_list,
            ])
            .build(crate::context())
            .expect("the app builds with the real capability files")
    }

    fn request(command: &str, origin: &str, body: Value) -> InvokeRequest {
        let mut request = request_without_origin(command, origin, body);
        request.headers.insert("origin", origin.parse().unwrap());
        request
    }

    fn request_without_origin(command: &str, origin: &str, body: Value) -> InvokeRequest {
        InvokeRequest {
            cmd: command.into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: origin.parse().unwrap(),
            body: tauri::ipc::InvokeBody::Json(body),
            headers: tauri::http::HeaderMap::new(),
            invoke_key: INVOKE_KEY.to_string(),
        }
    }

    const COMMANDS: [&str; 7] = [
        "terminal_open",
        "terminal_attach",
        "terminal_detach",
        "terminal_input",
        "terminal_resize",
        "terminal_close",
        "terminal_list",
    ];

    fn arguments() -> Value {
        json!({
            "url": URL, "sessionId": "s1", "terminalId": "t1", "cols": 80, "rows": 24,
            "since": null, "data": "aGk=", "onEvent": "__CHANNEL__:7"
        })
    }

    #[test]
    fn a_page_reaches_the_commands_only_from_the_apps_own_origin_in_main() {
        let daemon = fake();
        let app = app(&daemon);
        let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let frame = tauri::WebviewWindowBuilder::new(&app, "mod-frame", Default::default())
            .build()
            .unwrap();

        // From anything but the app's own origin, every command is refused by the access
        // control list before it runs. A sandboxed frame's `Origin: null` never gets this far:
        // Tauri's IPC handler rejects a header that is not a URL, and `InvokeRequest` cannot
        // hold one; `about:blank`, `data:` and `blob:` stand for the opaque origins that can.
        let foreign = [
            "about:blank",
            "data:text/html,frame",
            "blob:null/00000000-0000-0000-0000-000000000000",
            "imperium-mod://frame/index.html",
            "http://imperium-mod.localhost/index.html",
            "https://imperium-mod.localhost/index.html",
            "http://localhost:3000",
            "https://example.com",
        ];
        for origin in foreign {
            for command in COMMANDS {
                let answer =
                    tauri::test::get_ipc_response(&main, request(command, origin, arguments()));
                let error = answer.expect_err(&format!("{command} from {origin} was accepted"));
                // Refused by the access control list, or, for the app's own protocols that it
                // treats as local to the window, by the command's own look at the `Origin`.
                let text = error.to_string();
                assert!(
                    text.contains("not allowed") || text.contains("app's own pages"),
                    "{command} from {origin}: {error}"
                );
            }
        }

        // A window the capability does not name is refused from the app's own origin too.
        for command in COMMANDS {
            let answer =
                tauri::test::get_ipc_response(&frame, request(command, own_origin(), arguments()));
            let error = answer.expect_err(command);
            assert!(
                error.to_string().contains("not allowed"),
                "{command}: {error}"
            );
        }

        // From the app's own origin in `main` it is accepted: it reaches the relay, which asks
        // the fake daemon, and for the two that take a channel it gets as far as reading it.
        // The page's own origin, as the window recorded it (the dev server's in a debug build).
        let page = main.url().unwrap().origin().ascii_serialization();
        lock(&daemon.0.answers).insert("terminal.list".into(), json!({"terminals": []}));
        let listed = tauri::test::get_ipc_response(
            &main,
            request("terminal_list", page.as_str(), arguments()),
        );
        assert!(listed.is_ok(), "{listed:?}");
        for command in COMMANDS {
            if let Err(error) =
                tauri::test::get_ipc_response(&main, request(command, page.as_str(), arguments()))
            {
                assert!(
                    !error.to_string().contains("not allowed"),
                    "{command}: {error}"
                );
            }
        }
        assert!(called(&daemon, "terminal.list") >= 1);
    }

    #[test]
    fn a_remote_window_cannot_use_a_local_terminal_even_with_its_valid_url() {
        use tauri::Manager as _;

        let daemon = fake();
        let app = app(&daemon);
        let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let page = main.url().unwrap().origin().ascii_serialization();
        app.state::<crate::remote_servers::RemoteServers>()
            .reserve("main", "11111111-1111-1111-1111-111111111111".into())
            .unwrap();

        for command in COMMANDS
            .into_iter()
            .filter(|command| *command != "terminal_detach")
        {
            let denied = tauri::test::get_ipc_response(&main, request(command, &page, arguments()))
                .expect_err(command);
            assert!(
                denied
                    .to_string()
                    .contains("attached to another imperium-core"),
                "{command}: {denied}"
            );
        }
        assert!(lock(&daemon.0.calls).is_empty());

        let detached =
            tauri::test::get_ipc_response(&main, request("terminal_detach", &page, arguments()));
        assert!(detached.is_ok(), "{detached:?}");
        assert_eq!(called(&daemon, "terminal.detach"), 1);
    }

    /// A latch either relay sets refuses both: the file relay's `judge` ends terminals here.
    #[tokio::test]
    async fn a_latch_set_outside_the_relay_refuses_terminals() {
        let daemon = fake();
        let relay = relay(&daemon);
        let list = serde_json::from_value(json!({
            "mods": [module(true, true, false)], "problems": []
        }))
        .unwrap();
        assert!(relay.0.latch.judge(&list).is_err());
        assert!(relay.list("s1".into()).await.is_err());
        let guard = Guard::from_names([]);
        assert!(
            relay
                .gate("main", Some(&page()), &none(), &guard, URL)
                .is_err()
        );
        assert!(lock(&daemon.0.calls).is_empty());
    }

    /// The `WebView2` policy check refuses terminals as it refuses file saves.
    #[test]
    fn a_policy_refuses_terminals() {
        let daemon = fake();
        let relay = Relay::build(
            Arc::new(daemon),
            Timing {
                mods_every: MODS_EVERY,
            },
            [],
            ModLatch::with_policy(Box::new(|| Some("policy".into()))),
        );
        let guard = Guard::from_names([]);
        let refused = relay.gate("main", Some(&page()), &none(), &guard, URL);
        assert_eq!(refused, Err("policy".to_string()));
    }

    /// Every command is in `build.rs`, `main.rs` and the capability: a missing permission would
    /// make the command unreachable, a missing handler a dead permission.
    #[test]
    fn the_seven_commands_are_listed_everywhere() {
        let main = include_str!("main.rs");
        let build = include_str!("../build.rs");
        let capability: Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let allowed: Vec<&str> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for command in COMMANDS {
            assert!(main.contains(&format!("terminal::{command},")), "{command}");
            assert!(build.contains(&format!("\"{command}\"")), "{command}");
            let permission = format!("allow-{}", command.replace('_', "-"));
            assert!(allowed.contains(&permission.as_str()), "{permission}");
        }
        assert_eq!(capability["windows"], json!(["main", "panel-*"]));
        assert!(capability.get("remote").is_none());
    }

    #[test]
    fn a_window_holding_a_mod_page_is_refused_with_or_without_an_origin() {
        let daemon = fake();
        let app = app(&daemon);
        // Windows whose recorded address is a mod's page, as if the window had navigated there.
        for (label, address) in [
            ("main", "imperium-mod://frame/index.html"),
            ("panel-mod", "http://imperium-mod.localhost/index.html"),
            ("panel-ext", "https://example.com/"),
        ] {
            let url: tauri::Url = address.parse().unwrap();
            let window = tauri::WebviewWindowBuilder::new(
                &app,
                label,
                tauri::WebviewUrl::External(url.clone()),
            )
            .build()
            .unwrap();
            assert_eq!(window.url().unwrap(), url);
            for command in COMMANDS {
                // No `Origin` header at all, and a request URL that claims the app's own.
                for origin in [own_origin(), address] {
                    let answer = tauri::test::get_ipc_response(
                        &window,
                        request_without_origin(command, origin, arguments()),
                    );
                    let error = answer.expect_err(&format!("{command} from {label} at {address}"));
                    let text = error.to_string();
                    assert!(
                        text.contains("not allowed") || text.contains("app's own pages"),
                        "{command} {label} {address}: {text}"
                    );
                }
            }
            assert_eq!(called(&daemon, "terminal.list"), 0);
        }
    }

    #[test]
    fn an_origin_other_than_the_pages_is_refused() {
        let page = own_origin_url();
        let mut headers = none();
        assert!(own_page(Some(&page), &headers).is_ok());
        assert!(own_page(None, &headers).is_err());
        for origin in [
            "imperium-mod://frame",
            "http://imperium-mod.localhost",
            "null",
            "https://example.com",
            "",
        ] {
            headers.insert("origin", origin.parse().unwrap());
            assert!(own_page(Some(&page), &headers).is_err(), "{origin}");
        }
        headers.insert("origin", own_origin().parse().unwrap());
        assert!(own_page(Some(&page), &headers).is_ok());
    }

    #[test]
    fn a_window_whose_address_is_a_mod_page_is_refused_by_the_gate() {
        let relay = relay(&fake());
        let guard = Guard::from_names([]);
        for address in [
            "imperium-mod://frame/index.html",
            "http://imperium-mod.localhost/index.html",
            "https://imperium-mod.localhost/",
            "https://example.com/",
            "http://localhost:3000/",
            "about:blank",
        ] {
            let url: tauri::Url = address.parse().unwrap();
            for label in ["main", "panel-1"] {
                let error = relay
                    .gate(label, Some(&url), &none(), &guard, URL)
                    .unwrap_err();
                assert!(
                    error.contains("app's own pages"),
                    "{label} {address}: {error}"
                );
            }
        }
        assert!(relay.gate("main", None, &none(), &guard, URL).is_err());
    }

    #[tokio::test]
    async fn a_window_that_is_gone_is_detached_after_a_failed_send_and_late_commands() {
        struct Gone;
        impl Events for Gone {
            fn send(&self, _: TerminalEvent) -> bool {
                false
            }
        }
        let daemon = fake();
        let relay = relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t1"));
        relay
            .open("main", Arc::new(Gone), "s1".into(), 80, 24)
            .await
            .unwrap();
        // The first output the dead window cannot take drops its sink and detaches the daemon.
        push(&daemon, output("t1", 0, "aGk="));
        settle().await;
        assert_eq!(called(&daemon, "terminal.detach"), 1);
        assert!(!lock(&relay.0.routes).sinks.contains_key("t1"));

        // A window forgotten while its open is in flight: the answer detaches at once.
        let daemon = fake();
        let relay = self::relay(&daemon);
        lock(&daemon.0.answers).insert("terminal.open".into(), info("t2"));
        let inner = Arc::clone(&relay.0);
        *lock(&daemon.0.during) = Some(Box::new(move || {
            *inner
                .lock_routes()
                .forgets
                .entry("panel-1".into())
                .or_default() += 1;
        }));
        let answer = relay
            .open(
                "panel-1",
                Arc::new(Recorder::default()),
                "s1".into(),
                80,
                24,
            )
            .await;
        assert!(answer.unwrap_err().contains("window closed"));
        assert_eq!(called(&daemon, "terminal.detach"), 1);
        assert!(!lock(&relay.0.routes).sinks.contains_key("t2"));

        // The same for an attach.
        let daemon = fake();
        let relay = self::relay(&daemon);
        let inner = Arc::clone(&relay.0);
        *lock(&daemon.0.during) = Some(Box::new(move || {
            let mut routes = inner.lock_routes();
            *routes.forgets.entry("panel-1".into()).or_default() += 1;
            routes.remove("t3", "panel-1");
        }));
        let answer = relay
            .attach("panel-1", Arc::new(Recorder::default()), "t3".into(), None)
            .await;
        assert!(answer.unwrap_err().contains("window closed"));
        assert_eq!(called(&daemon, "terminal.detach"), 1);
        assert!(!lock(&relay.0.routes).sinks.contains_key("t3"));
    }
}
