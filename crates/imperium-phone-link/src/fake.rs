//! An in-memory [`Transport`] for tests of code that talks to a computer: the app's connection
//! logic, and later transports' shared behaviour. [`pair`] makes a [`FakeTransport`] (the
//! device's side) and a [`FakeListener`] (the computer's side); [`serve_daemon`] runs a small
//! scripted daemon on the listener.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use imperium_protocol::ProtocolVersion;
use imperium_protocol::jsonrpc::{ErrorObject, Request, Response};
use imperium_protocol::methods::{HandshakeResult, Peer};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::credential::Token;
use crate::error::LinkError;
use crate::transport::{Duplex, Transport};

#[derive(Default)]
struct Script {
    failures: VecDeque<LinkError>,
    required_token: Option<Token>,
    attempts: usize,
}

/// The device's side of an in-memory link. Each `connect` hands a [`FakeLink`] to the listener.
pub struct FakeTransport {
    script: Mutex<Script>,
    links: mpsc::UnboundedSender<FakeLink>,
}

/// The computer's side: receives one [`FakeLink`] per successful `connect`.
pub struct FakeListener {
    links: mpsc::UnboundedReceiver<FakeLink>,
}

/// One connection as the computer sees it.
pub struct FakeLink {
    token: Token,
    inbound: mpsc::UnboundedReceiver<String>,
    outbound: mpsc::UnboundedSender<String>,
}

/// A connected transport and the listener that receives its links.
pub fn pair() -> (FakeTransport, FakeListener) {
    let (links, receiver) = mpsc::unbounded_channel();
    (
        FakeTransport {
            script: Mutex::new(Script::default()),
            links,
        },
        FakeListener { links: receiver },
    )
}

impl FakeTransport {
    fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the next `connect` that is not already scripted fail with `error`; queued failures
    /// are used in order.
    pub fn fail_next(&self, error: LinkError) {
        self.script().failures.push_back(error);
    }

    /// Refuses (as [`LinkError::Unauthorized`]) any connect that presents another token.
    pub fn require_token(&self, token: Token) {
        self.script().required_token = Some(token);
    }

    /// How many times `connect` has been called, failures included.
    pub fn attempts(&self) -> usize {
        self.script().attempts
    }
}

impl Transport for FakeTransport {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async move {
            {
                let mut script = self.script();
                script.attempts += 1;
                if let Some(error) = script.failures.pop_front() {
                    return Err(error);
                }
                if script
                    .required_token
                    .as_ref()
                    .is_some_and(|required| required != token)
                {
                    return Err(LinkError::Unauthorized);
                }
            }
            let (to_server, inbound) = mpsc::unbounded_channel();
            let (outbound, from_server) = mpsc::unbounded_channel();
            self.links
                .send(FakeLink {
                    token: token.clone(),
                    inbound,
                    outbound,
                })
                .map_err(|_| LinkError::Io("the fake computer is gone".into()))?;
            Ok(Box::new(FakeDuplex {
                inbound: from_server,
                outbound: to_server,
            }) as Box<dyn Duplex>)
        })
    }
}

impl FakeListener {
    /// The next connection, or `None` once the transport is dropped.
    pub async fn accept(&mut self) -> Option<FakeLink> {
        self.links.recv().await
    }
}

impl FakeLink {
    /// The token the device presented.
    pub fn token(&self) -> &Token {
        &self.token
    }

    /// The next frame from the device, or `None` once it hung up.
    pub async fn recv(&mut self) -> Option<String> {
        self.inbound.recv().await
    }

    /// Sends a frame to the device; false once it hung up.
    pub fn send(&self, frame: String) -> bool {
        self.outbound.send(frame).is_ok()
    }
}

struct FakeDuplex {
    inbound: mpsc::UnboundedReceiver<String>,
    outbound: mpsc::UnboundedSender<String>,
}

impl Duplex for FakeDuplex {
    fn send(&mut self, frame: String) -> BoxFuture<'_, Result<(), LinkError>> {
        Box::pin(async move { self.outbound.send(frame).map_err(|_| LinkError::Closed) })
    }

    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async move { Ok(self.inbound.recv().await) })
    }
}

/// Runs a scripted daemon on `listener` until the transport is dropped: it answers
/// `system.handshake` with `protocol`, and every other request through `handler`, which returns
/// the result or an error object. Requests that do not parse are ignored.
pub fn serve_daemon<H>(
    mut listener: FakeListener,
    protocol: ProtocolVersion,
    handler: H,
) -> JoinHandle<()>
where
    H: Fn(&str, Value) -> Result<Value, ErrorObject> + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Some(mut link) = listener.accept().await {
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                while let Some(frame) = link.recv().await {
                    let Ok(request) = serde_json::from_str::<Request>(&frame) else {
                        continue;
                    };
                    let outcome = if request.method == "system.handshake" {
                        let result = HandshakeResult {
                            daemon: Peer {
                                name: "fake-daemon".into(),
                                version: "0".into(),
                            },
                            protocol,
                            server: false,
                            secrets_fallback: None,
                        };
                        serde_json::to_value(result).map_err(|error| {
                            ErrorObject::new(
                                imperium_protocol::jsonrpc::codes::INTERNAL_ERROR,
                                error.to_string(),
                            )
                        })
                    } else {
                        handler(&request.method, request.params.unwrap_or(Value::Null))
                    };
                    let response = match outcome {
                        Ok(result) => Response::success(request.id, result),
                        Err(error) => Response::failure(Some(request.id), error),
                    };
                    let Ok(text) = serde_json::to_string(&response) else {
                        continue;
                    };
                    if !link.send(text) {
                        break;
                    }
                }
            });
        }
    })
}
