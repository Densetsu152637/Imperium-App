//! The private-network proxy: the one way out of a browser process.
//!
//! Every browser process is started with `--proxy-server` naming this proxy and
//! `--proxy-bypass-list=<-loopback>` (so loopback traffic goes through it too). The proxy
//! resolves each host itself and refuses, at connect time and for every request type (documents,
//! subresources, fetch and XHR, WebSockets and `CONNECT` tunnels), any address that is not a
//! public one: private, loopback, link-local, CGNAT, unspecified, multicast and reserved ranges,
//! and the IPv6 forms that embed an IPv4 address. It then connects to an address it has checked,
//! never to the name again, so a DNS answer that changes between the check and the connect (a
//! rebinding) cannot reach a private host.
//!
//! Rules this module keeps, because the page behind the proxy is hostile:
//!
//! - **The decision is made on addresses, never on text.** A host name or a spelling of an
//!   address (`127.1`, `0x7f.1`, `2130706433`, `[::ffff:7f00:1]`) only chooses what to resolve;
//!   what is allowed is judged on the resolved [`IpAddr`]. The one place the text matters is the
//!   preview exception, which accepts exactly `127.0.0.1` or `localhost` and nothing that merely
//!   normalises to them.
//! - **Fail closed.** A request head that does not parse exactly, a target that is not an
//!   absolute `http` URL or a `host:port`, an `Upgrade`, a request body whose length is not
//!   stated exactly once (`Content-Length`, or `Transfer-Encoding: chunked` alone), a name that
//!   does not resolve, or an answer with any non-public address among its addresses, is refused.
//! - **One request per connection, both ways.** A plain HTTP request is forwarded with
//!   `Connection: close`; the answer's head is rewritten to say `Connection: close` to the
//!   browser too (its `Connection`, `Keep-Alive` and `Proxy-Connection` are removed), nothing the
//!   browser sends after the request's body is forwarded, and the browser's connection is closed
//!   when the answer ends. So neither side can carry a second request, to a host that was not
//!   checked, over a connection that was checked for the first. A browser tunnels WebSockets
//!   through `CONNECT`, so an `Upgrade` on a plain request is refused.
//! - **No credentials of its own.** The proxy adds no authentication header, cookie, client
//!   certificate or proxy credential. It removes the hop-by-hop proxy headers and sets `Host` and
//!   `Connection`, and forwards the rest as the browser sent it.
//!
//! The single exception is a session's own running preview port ([`PreviewPorts`]): each proxy
//! admits the ports of one set, and a [`SessionPorts`] gives every session a set of its own.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::atomic::Ordering;
use std::time::Duration;

use futures_util::future::BoxFuture;
use imperium_api::sync::lock as locked;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};

#[cfg(test)]
use answer::parse_answer;
#[cfg(test)]
use body::{BadBody, Body, Chunk};
#[cfg(test)]
use head::{Authority, parse_authority, read_head};
pub use ports::{PortGrant, PreviewPorts, SessionPorts};
#[cfg(test)]
use route::is_public;
use serve::serve;

mod answer;
mod body;
mod head;
mod ports;
mod route;
mod serve;
#[cfg(test)]
mod tests;

/// The longest request head (request line and headers) read from the browser, and the longest
/// trailer section of a chunked body.
const MAX_HEAD: usize = 32 * 1024;
/// The longest answer head (status line and headers) read from an upstream.
const MAX_ANSWER_HEAD: usize = 64 * 1024;
/// The most interim (`1xx`) answers passed on before the final one.
const MAX_INTERIM: usize = 16;
/// The longest chunk extension (after the size, before the line's end).
const MAX_CHUNK_EXTENSION: usize = 1024;
/// The most addresses of one answer connected to in turn.
const MAX_ADDRESSES: usize = 4;
/// The longest a refusal is given to be written.
const REFUSAL_WRITE: Duration = Duration::from_secs(2);

/// The bounds on the proxy: fixed limits. No setting changes them; the daemon always uses
/// [`ProxyLimits::default`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyLimits {
    /// Open upstream connections per browser process. A request over the limit waits up to
    /// `queue_wait`, then fails.
    pub max_upstream: usize,
    pub queue_wait: Duration,
    /// A tunnel (or any connection) with no bytes either way for this long is closed.
    pub idle: Duration,
    /// Resolving a name, and connecting upstream.
    pub connect: Duration,
    /// A client that has not sent a whole request head by then is dropped.
    pub request_head: Duration,
    /// Connections from the browser held at once.
    pub max_clients: usize,
}

impl Default for ProxyLimits {
    fn default() -> Self {
        ProxyLimits {
            max_upstream: 256,
            queue_wait: Duration::from_secs(10),
            idle: Duration::from_secs(120),
            connect: Duration::from_secs(10),
            request_head: Duration::from_secs(10),
            max_clients: 1024,
        }
    }
}

/// How the proxy resolves a name and connects: the seam tests replace.
pub trait Upstream: Send + Sync + std::fmt::Debug {
    /// The addresses `host` names. Called once per request.
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> BoxFuture<'a, io::Result<Vec<IpAddr>>>;
    /// A connection to an address the proxy has checked.
    fn connect<'a>(&'a self, address: SocketAddr) -> BoxFuture<'a, io::Result<TcpStream>>;
}

/// The operating system's resolver and a plain TCP connect.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemUpstream;

impl Upstream for SystemUpstream {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> BoxFuture<'a, io::Result<Vec<IpAddr>>> {
        Box::pin(async move {
            let found = tokio::net::lookup_host((host, port)).await?;
            Ok(found.map(|address| address.ip()).collect())
        })
    }

    fn connect<'a>(&'a self, address: SocketAddr) -> BoxFuture<'a, io::Result<TcpStream>> {
        Box::pin(async move { TcpStream::connect(address).await })
    }
}

#[cfg(feature = "test-support")]
static LOOPBACK_FOR_TESTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Lets every browser service made after this call reach `127.0.0.1` and `localhost` on any
/// port. For tests that serve their pages from loopback; it exists only with the
/// `test-support` feature, which no release build enables.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn allow_loopback_for_tests() {
    LOOPBACK_FOR_TESTS.store(true, Ordering::SeqCst);
}

#[cfg(feature = "test-support")]
fn loopback_by_default() -> bool {
    LOOPBACK_FOR_TESTS.load(Ordering::SeqCst)
}

#[cfg(all(test, not(feature = "test-support")))]
fn loopback_by_default() -> bool {
    false
}

/// What a proxy is started with.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub limits: ProxyLimits,
    /// The loopback ports this proxy admits. A [`BrowserService`](super::BrowserService) sets
    /// it for each process and context it starts, from
    /// [`BrowserConfig::preview`](super::BrowserConfig::preview); what is put here is not
    /// used there.
    pub preview: PreviewPorts,
    pub upstream: Arc<dyn Upstream>,
    /// Whether loopback is open on every port. Only in tests, and with the `test-support`
    /// feature (see `allow_loopback_for_tests`); a release build has no such switch.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub loopback_for_tests: bool,
}

impl ProxyConfig {
    #[cfg(any(test, feature = "test-support"))]
    fn loopback_open(&self) -> bool {
        self.loopback_for_tests
    }

    #[cfg(not(any(test, feature = "test-support")))]
    fn loopback_open(&self) -> bool {
        false
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        ProxyConfig {
            limits: ProxyLimits::default(),
            preview: PreviewPorts::default(),
            upstream: Arc::new(SystemUpstream),
            #[cfg(any(test, feature = "test-support"))]
            loopback_for_tests: loopback_by_default(),
        }
    }
}

/// A proxy listening on a loopback port chosen at start. Dropping it stops the listener and
/// every connection it holds.
#[derive(Debug)]
pub(crate) struct Proxy {
    address: SocketAddr,
    task: JoinHandle<()>,
}

impl Proxy {
    pub(crate) async fn start(config: &ProxyConfig) -> io::Result<Proxy> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let state = Arc::new(State {
            limits: config.limits,
            permits: Arc::new(Semaphore::new(config.limits.max_upstream)),
            preview: config.preview.clone(),
            upstream: Arc::clone(&config.upstream),
            loopback_for_tests: config.loopback_open(),
        });
        let task = tokio::spawn(accept_loop(listener, state));
        Ok(Proxy { address, task })
    }

    pub(crate) fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct State {
    limits: ProxyLimits,
    permits: Arc<Semaphore>,
    preview: PreviewPorts,
    upstream: Arc<dyn Upstream>,
    loopback_for_tests: bool,
}

async fn accept_loop(listener: TcpListener, state: Arc<State>) {
    // The connections' tasks are this task's: aborting it ends them with the listener.
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    // The listener is on loopback; anything else is not the browser.
                    if !peer.ip().is_loopback() || connections.len() >= state.limits.max_clients {
                        continue;
                    }
                    connections.spawn(serve(Arc::clone(&state), stream));
                }
                Err(error) => {
                    tracing::debug!(%error, "the browser proxy could not accept a connection");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}
