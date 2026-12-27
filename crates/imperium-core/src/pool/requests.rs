//! Requests to a computer that takes work, over its channel. The side that sends work asks; the
//! replies are routed to whoever asked by the request's id. A body is cut into pieces of at most
//! [`POOL_CHUNK_BYTES`], one message each, so that beats go between them. Nothing here lets the
//! other computer ask anything: a message that is not a reply ends the channel.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use imperium_protocol::methods::{POOL_BODY_BYTES, POOL_CHUNK_BYTES, PoolRequest};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::lock;

/// The field of a message that carries a piece of a request.
pub(super) const PART: &str = "pool_part";
/// The field of a message that gives up a request.
pub(super) const CANCEL: &str = "pool_cancel";
/// The field of a message that answers one.
pub(super) const REPLY: &str = "pool_reply";

type Routes = Arc<Mutex<HashMap<u64, mpsc::UnboundedSender<Value>>>>;

/// Makes requests on one channel.
#[derive(Clone)]
pub(super) struct Requester {
    out: mpsc::Sender<Value>,
    /// Gives up requests; apart, so that it never waits behind the pieces of another.
    cancels: mpsc::UnboundedSender<u64>,
    routes: Routes,
    next: Arc<AtomicU64>,
}

/// What the channel sends for its [`Requester`]s, and where their replies go. Dropped with the
/// channel, which ends every request still waiting.
pub(super) struct Outbox {
    out: mpsc::Receiver<Value>,
    cancels: mpsc::UnboundedReceiver<u64>,
    routes: Routes,
}

pub(super) fn pair() -> (Requester, Outbox) {
    let (out, out_receiver) = mpsc::channel(1);
    let (cancels, cancel_receiver) = mpsc::unbounded_channel();
    let routes = Routes::default();
    let requester = Requester {
        out,
        cancels,
        routes: Arc::clone(&routes),
        next: Arc::default(),
    };
    let outbox = Outbox {
        out: out_receiver,
        cancels: cancel_receiver,
        routes,
    };
    (requester, outbox)
}

/// One request's replies. Dropped before the last one, the request is given up.
pub(super) struct Pending {
    id: u64,
    replies: mpsc::UnboundedReceiver<Value>,
    cancels: mpsc::UnboundedSender<u64>,
    routes: Routes,
}

impl Pending {
    /// The next reply; `None` when the channel ended.
    pub(super) async fn next(&mut self) -> Option<Value> {
        self.replies.recv().await
    }

    /// The last reply has arrived: nothing is left to give up.
    pub(super) fn finished(self) {
        lock(&self.routes).remove(&self.id);
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if lock(&self.routes).remove(&self.id).is_some() {
            let _ = self.cancels.send(self.id);
        }
    }
}

impl Requester {
    /// Sends a message that is no request and gets no reply: an approval key or a decision.
    pub(super) async fn tell(&self, message: Value) -> Result<(), String> {
        self.out
            .send(message)
            .await
            .map_err(|_| "the connection to the pool worker ended".to_string())
    }

    /// Sends `request`. An error is why it cannot be sent, and the channel stays up.
    pub(super) async fn send(&self, request: &PoolRequest) -> Result<Pending, String> {
        let body = serde_json::to_string(request).map_err(|error| error.to_string())?;
        if body.len() as u64 > POOL_BODY_BYTES {
            return Err(format!(
                "the request is {} MiB, over the {} MiB a pool worker takes",
                body.len() / (1024 * 1024),
                POOL_BODY_BYTES / (1024 * 1024)
            ));
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (to, replies) = mpsc::unbounded_channel();
        lock(&self.routes).insert(id, to);
        let pending = Pending {
            id,
            replies,
            cancels: self.cancels.clone(),
            routes: Arc::clone(&self.routes),
        };
        let mut rest = body.as_str();
        loop {
            let (piece, after) = split(rest);
            rest = after;
            let part = json!({PART: {"id": id, "data": piece, "last": rest.is_empty()}});
            if self.out.send(part).await.is_err() {
                return Err("the connection to the pool worker ended".into());
            }
            if rest.is_empty() {
                return Ok(pending);
            }
        }
    }
}

/// The first piece of `text` and what follows it, cut between characters.
fn split(text: &str) -> (&str, &str) {
    let mut at = text.len().min(POOL_CHUNK_BYTES as usize);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text.split_at(at)
}

impl Outbox {
    /// The next message to send; waits for ever once nothing can ask.
    pub(super) async fn next(&mut self) -> Value {
        tokio::select! {
            biased;
            Some(id) = self.cancels.recv() => json!({CANCEL: id}),
            Some(message) = self.out.recv() => message,
            else => std::future::pending().await,
        }
    }

    /// Hands a reply to whoever asked. `false` when `message` is not a reply at all.
    pub(super) fn route(&self, message: Value) -> bool {
        let Value::Object(mut message) = message else {
            return false;
        };
        let Some(reply) = message.remove(REPLY) else {
            return false;
        };
        let Some(id) = reply.get("id").and_then(Value::as_u64) else {
            return false;
        };
        // One for a request given up is dropped.
        if let Some(to) = lock(&self.routes).get(&id) {
            let _ = to.send(reply);
        }
        true
    }
}

/// [`Outbox::next`] of the outbox, if there is one.
pub(super) async fn outgoing(outbox: &mut Option<Outbox>) -> Value {
    match outbox {
        Some(outbox) => outbox.next().await,
        None => std::future::pending().await,
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        lock(&self.routes).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_protocol::methods::PoolInfer;

    fn infer(bytes: usize) -> PoolRequest {
        PoolRequest::Infer(PoolInfer {
            model: "m".into(),
            request: json!("é".repeat(bytes / 2)),
        })
    }

    #[tokio::test]
    async fn a_large_request_goes_in_small_pieces_and_replies_find_their_asker() {
        let (requester, mut outbox) = pair();
        let sending = tokio::spawn(async move { requester.send(&infer(10 << 20)).await });
        let (mut pieces, mut body) = (0, String::new());
        loop {
            let message = outbox.next().await;
            let part = &message[PART];
            let data = part["data"].as_str().unwrap();
            assert!(data.len() as u64 <= POOL_CHUNK_BYTES);
            body.push_str(data);
            pieces += 1;
            if part["last"] == true {
                break;
            }
        }
        assert!(pieces >= 40);
        let sent: PoolRequest = serde_json::from_str(&body).unwrap();
        assert_eq!(sent, infer(10 << 20));
        let mut pending = sending.await.unwrap().unwrap();

        assert!(outbox.route(json!({REPLY: {"id": 1, "text": "hi"}})));
        assert_eq!(pending.next().await.unwrap()["text"], "hi");
        // A call of the daemon's protocol is no reply.
        assert!(!outbox.route(json!({"id": 1, "method": "session.list"})));
        drop(outbox);
        assert_eq!(pending.next().await, None);
    }

    #[tokio::test]
    async fn a_request_over_the_cap_is_refused_and_one_given_up_is_cancelled() {
        let (requester, mut outbox) = pair();
        let why = requester.send(&infer(33 << 20)).await.err().unwrap();
        assert!(why.contains("over the 32 MiB"), "{why}");
        let sending = tokio::spawn(async move { requester.send(&infer(4)).await });
        assert_eq!(outbox.next().await[PART]["id"], 1);
        drop(sending.await.unwrap().unwrap());
        assert_eq!(outbox.next().await, json!({CANCEL: 1}));
    }
}
