//! The order of the two paths, and the renewed tickets the computer sends over either.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use imperium_phone_link::{Duplex, LinkError, Token, Transport};

/// How long the local network gets before the relay is tried.
const LAN: Duration = Duration::from_secs(5);

/// Told of each renewed bound ticket, to store it.
pub(crate) type OnTicket = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// Lower-case hexadecimal.
pub fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes of a hexadecimal text; `None` when it is not one.
pub fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

/// The local network first, the relay second. A security refusal on the local network (a changed
/// key, a revoked device) is final and never sent to the relay.
pub struct LanFirst {
    lan: Arc<dyn Transport>,
    relay: Arc<dyn Transport>,
    on_ticket: OnTicket,
}

impl LanFirst {
    pub fn new(lan: Arc<dyn Transport>, relay: Arc<dyn Transport>, on_ticket: OnTicket) -> Self {
        LanFirst {
            lan,
            relay,
            on_ticket,
        }
    }
}

impl Transport for LanFirst {
    fn connect<'a>(
        &'a self,
        token: &'a Token,
    ) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async move {
            let lan = tokio::time::timeout(LAN, self.lan.connect(token))
                .await
                .unwrap_or(Err(LinkError::Timeout));
            let inner = match lan {
                Ok(duplex) => duplex,
                Err(error) if error.is_retryable() => self.relay.connect(token).await?,
                Err(error) => return Err(error),
            };
            Ok(Box::new(Tickets {
                inner,
                on_ticket: Arc::clone(&self.on_ticket),
            }) as Box<dyn Duplex>)
        })
    }
}

/// Takes `relay.ticket` notifications off the link; the page never sees them.
struct Tickets {
    inner: Box<dyn Duplex>,
    on_ticket: OnTicket,
}

impl Duplex for Tickets {
    fn send(&mut self, frame: String) -> BoxFuture<'_, Result<(), LinkError>> {
        self.inner.send(frame)
    }

    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async move {
            loop {
                let Some(frame) = self.inner.recv().await? else {
                    return Ok(None);
                };
                match ticket_of(&frame) {
                    Some(ticket) => (self.on_ticket)(ticket),
                    None => return Ok(Some(frame)),
                }
            }
        })
    }
}

fn ticket_of(frame: &str) -> Option<Vec<u8>> {
    if !frame.contains("relay.ticket") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(frame).ok()?;
    if value["method"] != "relay.ticket" || !value["id"].is_null() {
        return None;
    }
    value["params"]["ticket"].as_str().and_then(decode_hex)
}
