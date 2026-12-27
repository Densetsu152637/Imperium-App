//! The debugger connection of one browser process, shared by every session in it: Chrome
//! DevTools Protocol commands go out on the pipe from any task, a reader task hands each answer
//! to the call that is waiting for it (by command id) and keeps the downloads the browser
//! reports, and nothing else of what the browser sends is kept.
//!
//! A tab is a flattened session on this one connection (`Target.attachToTarget` with
//! `flatten`), so a command for a tab carries its session id and every session in the process
//! speaks over the same pipe.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::diagnostics::{self, Log};
use super::screencast::Slot;
use super::{fetch_guard, log_tail};
use crate::cdp::{Pipe, PipeSender};

/// Downloads the browser reported and nobody has taken yet; the oldest go first when a page
/// floods the connection with them.
const DOWNLOAD_EVENTS: usize = 200;
/// How long a download nobody claimed is kept: a frame's download whose session ended has no
/// owner, and is let go of rather than handed to another session.
const DOWNLOAD_TTL: Duration = Duration::from_secs(60);

/// What a call's answer is: the result, or why there is none.
type Answer = Result<Value, String>;
/// Where a call's answer arrives.
type AnswerReceiver = oneshot::Receiver<Answer>;

/// A call waiting for its answer.
struct Waiter {
    method: String,
    reply: oneshot::Sender<Answer>,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<HashMap<u64, Waiter>>,
    /// `Browser.downloadWillBegin` events, oldest first.
    downloads: Mutex<Vec<(Instant, Value)>>,
    /// The browser closed the pipe: nothing it is asked is answered any more, and it can no
    /// longer be held to refusing downloads.
    closed: AtomicBool,
    /// How many sessions (contexts) are using this connection.
    live: AtomicUsize,
    /// The service ended this browser on purpose.
    retired: AtomicBool,
    /// The frames of other processes (cross-site iframes) that attached to each tab's debugger
    /// session, by that session: `Target.setAutoAttach` reports them, and a frame's id is its
    /// target's id.
    attached: Mutex<Vec<(String, Vec<String>)>>,
    /// Execution contexts the tabs reported (`Runtime.executionContextCreated`), newest last:
    /// which debugger session, the numeric id, the frame, the world's name and the id that is
    /// never reused.
    contexts: Mutex<Vec<Context>>,
    /// Who may load what, and where the events that need an answer go (once guarding began).
    guards: Mutex<fetch_guard::State>,
    events: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    /// The screencasts that are running, by the tab's debugger session.
    casts: Mutex<Vec<(String, Arc<Slot>)>>,
    /// Where the console and request events of a tab go (`browser.diagnostics`), by its
    /// debugger session, with the tab's label.
    diagnostics: Mutex<Vec<(String, u32, Log)>>,
    /// Frames taken in for a running screencast.
    frames: AtomicU64,
}

/// An execution context a tab reported.
#[derive(Debug, Clone)]
struct Context {
    session: String,
    id: i64,
    frame: String,
    name: String,
    unique: String,
}

/// The most execution contexts remembered across the process's tabs.
const CONTEXTS: usize = 256;

/// Frames remembered per tab session, and tab sessions watched; the oldest session makes room
/// for a new one.
const ATTACHED_PER_SESSION: usize = 64;
pub(crate) const ATTACHED_SESSIONS: usize = 256;

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The browser's one debugger connection, over its pipe.
pub(crate) struct Conn {
    sender: PipeSender,
    next_id: AtomicU64,
    shared: Arc<Shared>,
    log_path: PathBuf,
    /// Dropped with the connection, which ends the reader task.
    stop: Mutex<Option<oneshot::Sender<()>>>,
}

impl std::fmt::Debug for Conn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Conn").finish_non_exhaustive()
    }
}

impl Conn {
    /// A connection over `pipe`; `log_path` is the browser's output, quoted in errors. Must be
    /// called inside a Tokio runtime, which runs its reader.
    pub(crate) fn new(pipe: Pipe, log_path: PathBuf) -> Arc<Self> {
        let shared = Arc::new(Shared::default());
        let (stop, stopped) = oneshot::channel();
        let sender = pipe.sender();
        tokio::spawn(read_loop(pipe, Arc::clone(&shared), stopped));
        Arc::new(Conn {
            sender,
            next_id: AtomicU64::new(1),
            shared,
            log_path,
            stop: Mutex::new(Some(stop)),
        })
    }

    pub(crate) fn guards(&self) -> &Mutex<fetch_guard::State> {
        &self.shared.guards
    }

    /// Starts answering pauses and guarding targets; false when that had already begun.
    pub(crate) fn start_guarding(self: &Arc<Self>) -> bool {
        let mut events = locked(&self.shared.events);
        if events.is_some() {
            return false;
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        *events = Some(sender);
        tokio::spawn(fetch_guard::run(Arc::downgrade(self), receiver));
        true
    }

    pub(crate) fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// The service is ending this browser on purpose.
    pub(crate) fn set_retired(&self) {
        self.shared.retired.store(true, Ordering::SeqCst);
        self.shared.closed.store(true, Ordering::SeqCst);
        drop(locked(&self.stop).take());
    }

    /// Whether the service ended this browser on purpose (settings changed, session ended).
    pub(crate) fn retired(&self) -> bool {
        self.shared.retired.load(Ordering::SeqCst)
    }

    /// Starts remembering the frames that attach under a tab's session. The oldest session
    /// watched is forgotten if there is no room.
    pub(crate) fn watch(&self, session: &str) {
        let mut attached = locked(&self.shared.attached);
        if attached.iter().any(|(known, _)| known == session) {
            return;
        }
        if attached.len() >= ATTACHED_SESSIONS {
            attached.remove(0);
        }
        attached.push((session.to_string(), Vec::new()));
    }

    /// The ids of the frames of other processes attached under a tab's session.
    pub(crate) fn attached_under(&self, session: &str) -> Vec<String> {
        locked(&self.shared.attached)
            .iter()
            .find(|(known, _)| known == session)
            .map(|(_, frames)| frames.clone())
            .unwrap_or_default()
    }

    /// Keeps the events of tab `tab`, on debugger session `session`, in its browser's `log`.
    pub(crate) fn watch_diagnostics(&self, session: &str, tab: u32, log: Log) {
        let mut watched = locked(&self.shared.diagnostics);
        watched.retain(|(known, ..)| known != session);
        if watched.len() >= ATTACHED_SESSIONS {
            watched.remove(0);
        }
        watched.push((session.to_string(), tab, log));
    }

    /// Forgets what attached under a tab's session, which has ended; frames that attach later
    /// under it are ignored.
    pub(crate) fn forget_attached(&self, session: &str) {
        locked(&self.shared.attached).retain(|(known, _)| known != session);
        locked(&self.shared.diagnostics).retain(|(known, ..)| known != session);
    }

    /// Where the screencast frames of a tab go from now on; one already there is ended.
    pub(crate) fn cast(&self, session: &str) -> Arc<Slot> {
        let slot = Arc::new(Slot::default());
        let mut casts = locked(&self.shared.casts);
        casts.retain(|(known, old)| {
            if known == session {
                old.end();
            }
            known != session
        });
        casts.push((session.to_string(), Arc::clone(&slot)));
        if self.closed() {
            slot.end();
        }
        slot
    }

    /// Forgets a screencast; false if another one has taken its tab over.
    pub(crate) fn uncast(&self, session: &str, slot: &Arc<Slot>) -> bool {
        let mut casts = locked(&self.shared.casts);
        let before = casts.len();
        casts.retain(|(known, other)| known != session || !Arc::ptr_eq(other, slot));
        casts.len() < before
    }

    #[cfg(test)]
    pub(crate) fn frames_taken_in(&self) -> u64 {
        self.shared.frames.load(Ordering::SeqCst)
    }

    /// Whether the browser closed the pipe.
    pub(crate) fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::SeqCst)
    }

    /// The sessions using this connection now.
    pub(crate) fn live(&self) -> usize {
        self.shared.live.load(Ordering::SeqCst)
    }

    /// Counts a session as using this connection until the guard is dropped.
    pub(crate) fn enter(self: &Arc<Self>) -> LiveGuard {
        self.shared.live.fetch_add(1, Ordering::SeqCst);
        LiveGuard {
            conn: Arc::clone(self),
        }
    }

    /// Sends a CDP command, to the page `session` names or to the browser itself, and waits for
    /// its result for at most `limit`.
    pub(crate) async fn call(
        &self,
        limit: Duration,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let (id, reply) = self.send(session, method, params, true)?;
        let Some(reply) = reply else {
            return Err("the browser closed".into());
        };
        match tokio::time::timeout(limit, reply).await {
            Err(_) => {
                locked(&self.shared.pending).remove(&id);
                Err(format!(
                    "{method} timed out; browser output: {}",
                    log_tail(&self.log_path)
                ))
            }
            Ok(Err(_)) => Err("the browser closed".into()),
            Ok(Ok(answer)) => answer,
        }
    }

    /// Sends a command whose answer is not wanted (closing a page, ending a context).
    pub(crate) fn fire(&self, session: Option<&str>, method: &str, params: Value) {
        let _ = self.send(session, method, params, false);
    }

    fn send(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        wait: bool,
    ) -> Result<(u64, Option<AnswerReceiver>), String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        let receiver = wait.then(|| {
            let (reply, receiver) = oneshot::channel();
            locked(&self.shared.pending).insert(
                id,
                Waiter {
                    method: method.to_string(),
                    reply,
                },
            );
            receiver
        });
        if let Err(error) = self.sender.send(&message) {
            self.shared.closed.store(true, Ordering::SeqCst);
            locked(&self.shared.pending).remove(&id);
            return Err(error);
        }
        // A browser that closed after the pipe took the message answers no one.
        if self.closed() {
            locked(&self.shared.pending).remove(&id);
            return Ok((id, None));
        }
        Ok((id, receiver))
    }

    /// The downloads the browser refused since the last look that `mine` accepts; the others
    /// stay for the session they belong to.
    pub(crate) fn take_downloads(&self, mine: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut downloads = locked(&self.shared.downloads);
        downloads.retain(|(at, _)| at.elapsed() < DOWNLOAD_TTL);
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut *downloads)
            .into_iter()
            .partition(|(_, params)| mine(params));
        *downloads = kept;
        taken.into_iter().map(|(_, params)| params).collect()
    }

    /// Whether any refused download waits to be claimed.
    pub(crate) fn has_downloads(&self) -> bool {
        !locked(&self.shared.downloads).is_empty()
    }

    /// The never-reused id of the execution context `id` that `session` reported for the world
    /// `name` of `frame`, if it reported one and it still exists.
    pub(crate) fn unique_context(
        &self,
        session: &str,
        id: i64,
        frame: &str,
        name: &str,
    ) -> Option<String> {
        locked(&self.shared.contexts)
            .iter()
            .rev()
            .find(|context| {
                context.session == session
                    && context.id == id
                    && context.frame == frame
                    && context.name == name
            })
            .map(|context| context.unique.clone())
    }
}

/// A session counted as using a connection.
#[derive(Debug)]
pub(crate) struct LiveGuard {
    conn: Arc<Conn>,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        self.conn.shared.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Reads the browser's messages: answers go to their callers, downloads are kept. Ends when the
/// browser closes the pipe or the connection is dropped.
async fn read_loop(mut pipe: Pipe, shared: Arc<Shared>, mut stopped: oneshot::Receiver<()>) {
    let sender = pipe.sender();
    loop {
        let frame = tokio::select! {
            frame = pipe.next() => frame,
            _ = &mut stopped => break,
        };
        let Some(frame) = frame else {
            tracing::debug!("the browser's debugging pipe closed");
            break;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&frame) else {
            continue;
        };
        let method = value["method"].as_str().unwrap_or_default();
        if matches!(
            method,
            "Fetch.requestPaused" | "Target.attachedToTarget" | "Target.detachedFromTarget"
        ) {
            let delivered = locked(&shared.events)
                .as_ref()
                .is_some_and(|events| events.send(value.clone()).is_ok());
            // A pause nothing will answer is failed. Id 0 is no call's, so its answer is let go.
            if !delivered && method == "Fetch.requestPaused" {
                let _ = sender.send(&json!({
                    "id": 0,
                    "sessionId": value["sessionId"],
                    "method": "Fetch.failRequest",
                    "params": fetch_guard::fail(&value["params"]["requestId"]),
                }));
            }
        }
        if let Some(id) = value["id"].as_u64() {
            let waiter = locked(&shared.pending).remove(&id);
            if let Some(waiter) = waiter {
                let answer = match value.get("error") {
                    Some(error) => Err(format!(
                        "{}: {}",
                        waiter.method,
                        error["message"].as_str().unwrap_or("failed")
                    )),
                    None => Ok(value["result"].clone()),
                };
                let _ = waiter.reply.send(answer);
            }
        } else if value["method"] == "Page.screencastFrame" {
            let casts = locked(&shared.casts);
            let slot = casts
                .iter()
                .find(|(known, _)| value["sessionId"].as_str() == Some(known.as_str()));
            if let Some((_, slot)) = slot {
                slot.push(&value["params"]);
                shared.frames.fetch_add(1, Ordering::SeqCst);
            }
        } else if value["method"] == "Target.attachedToTarget" {
            if let (Some(parent), Some(target)) = (
                value["sessionId"].as_str(),
                value["params"]["targetInfo"]["targetId"].as_str(),
            ) {
                // Only for a session still watched: a late event of an ended one is ignored.
                let mut attached = locked(&shared.attached);
                if let Some((_, frames)) = attached.iter_mut().find(|(known, _)| known == parent)
                    && frames.len() < ATTACHED_PER_SESSION
                {
                    frames.push(target.to_string());
                }
            }
        } else if value["method"] == "Target.detachedFromTarget" {
            let gone = value["params"]["sessionId"].as_str().unwrap_or_default();
            let mut attached = locked(&shared.attached);
            attached.retain(|(known, _)| known != gone);
            if let Some(target) = value["params"]["targetId"].as_str() {
                for (_, frames) in attached.iter_mut() {
                    frames.retain(|frame| frame != target);
                }
            }
        } else if value["method"] == "Runtime.executionContextCreated" {
            let context = &value["params"]["context"];
            if let (Some(session), Some(id), Some(unique)) = (
                value["sessionId"].as_str(),
                context["id"].as_i64(),
                context["uniqueId"].as_str(),
            ) {
                let mut contexts = locked(&shared.contexts);
                contexts.push(Context {
                    session: session.to_string(),
                    id,
                    frame: context["auxData"]["frameId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    name: context["name"].as_str().unwrap_or_default().to_string(),
                    unique: unique.to_string(),
                });
                if contexts.len() > CONTEXTS {
                    contexts.remove(0);
                }
            }
        } else if value["method"] == "Runtime.executionContextDestroyed" {
            if let Some(unique) = value["params"]["executionContextUniqueId"].as_str() {
                locked(&shared.contexts).retain(|context| context.unique != unique);
            }
        } else if value["method"] == "Runtime.executionContextsCleared" {
            if let Some(session) = value["sessionId"].as_str() {
                locked(&shared.contexts).retain(|context| context.session != session);
            }
        } else if let Some(method) = value["method"].as_str()
            && diagnostics::kept(method)
        {
            let session = value["sessionId"].as_str().unwrap_or_default();
            let watched = locked(&shared.diagnostics);
            if let Some((_, tab, log)) = watched.iter().find(|(known, ..)| known == session) {
                locked(log).event(*tab, method, &value["params"]);
            }
        } else if value["method"] == "Browser.downloadWillBegin" {
            let mut downloads = locked(&shared.downloads);
            downloads.push((Instant::now(), value["params"].clone()));
            if downloads.len() > DOWNLOAD_EVENTS {
                downloads.remove(0);
            }
        }
    }
    shared.closed.store(true, Ordering::SeqCst);
    drop(locked(&shared.events).take());
    for (_, slot) in locked(&shared.casts).iter() {
        slot.end();
    }
    let waiting: Vec<Waiter> = locked(&shared.pending).drain().map(|(_, w)| w).collect();
    for waiter in waiting {
        let _ = waiter.reply.send(Err("the browser closed".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::Pipe;

    fn attached_event(parent: &str, target: &str) -> Vec<u8> {
        json!({"method": "Target.attachedToTarget", "sessionId": parent,
               "params": {"targetInfo": {"targetId": target}}})
        .to_string()
        .into_bytes()
    }

    /// Waits until `condition` holds, for at most 10 s.
    async fn until(condition: impl Fn() -> bool) {
        for _ in 0..200 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the connection did not get there");
    }

    #[tokio::test]
    async fn frames_attach_only_under_a_session_that_is_watched_and_stay_until_it_is_forgotten() {
        let (pipe, remote) = Pipe::pair();
        let conn = Conn::new(pipe, PathBuf::from("log"));
        // Not watched yet: ignored.
        remote
            .replies
            .send(attached_event("S1", "F0"))
            .await
            .unwrap();
        // Events are read in order: once this one is seen, the ignored one before it was too.
        conn.watch("SYNC0");
        remote
            .replies
            .send(attached_event("SYNC0", "FS"))
            .await
            .unwrap();
        until(|| conn.attached_under("SYNC0") == ["FS"]).await;
        conn.watch("S1");
        remote
            .replies
            .send(attached_event("S1", "F1"))
            .await
            .unwrap();
        until(|| conn.attached_under("S1") == ["F1"]).await;
        // A late event of a session that has ended is ignored, not remembered.
        conn.forget_attached("S1");
        remote
            .replies
            .send(attached_event("S1", "F2"))
            .await
            .unwrap();
        remote
            .replies
            .send(attached_event("S2", "F3"))
            .await
            .unwrap();
        // Events are read in order: once this one is seen, the ignored ones before it were too.
        conn.watch("SYNC");
        remote
            .replies
            .send(attached_event("SYNC", "FS"))
            .await
            .unwrap();
        until(|| conn.attached_under("SYNC") == ["FS"]).await;
        conn.watch("S2");
        remote
            .replies
            .send(attached_event("S2", "F4"))
            .await
            .unwrap();
        until(|| conn.attached_under("S2") == ["F4"]).await;
        assert!(conn.attached_under("S1").is_empty());
        // The browser saying a session detached forgets it too.
        let detached =
            json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "S2"}});
        remote
            .replies
            .send(detached.to_string().into_bytes())
            .await
            .unwrap();
        until(|| conn.attached_under("S2").is_empty()).await;
    }

    #[tokio::test]
    async fn the_oldest_session_makes_room_so_later_ones_are_still_known() {
        let (pipe, remote) = Pipe::pair();
        let conn = Conn::new(pipe, PathBuf::from("log"));
        // More sessions than are remembered, each one opened and left behind.
        for n in 0..ATTACHED_SESSIONS * 2 {
            conn.watch(&format!("S{n}"));
        }
        let last = format!("S{}", ATTACHED_SESSIONS * 2 - 1);
        remote
            .replies
            .send(attached_event(&last, "FRAME"))
            .await
            .unwrap();
        until(|| conn.attached_under(&last) == ["FRAME"]).await;
        // The first ones were let go to make room; the last is not refused.
        assert!(locked(&conn.shared.attached).len() <= ATTACHED_SESSIONS);
        conn.watch("S0");
        remote
            .replies
            .send(attached_event("S0", "AGAIN"))
            .await
            .unwrap();
        until(|| conn.attached_under("S0") == ["AGAIN"]).await;
    }
}
