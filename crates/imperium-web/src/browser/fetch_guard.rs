//! The site grants at the network layer. Every `Document` request of a guarded tab, popup, frame
//! or worker is paused (`Fetch.requestPaused`) and judged before anything reaches its host;
//! redirect hops pause again. Nothing is asked here: a refused request is failed, and the URL is
//! given back to the agent, which calls `browser_navigate` and is asked as usual.
//!
//! Pauses arrive while no call holds the browser, so they are answered by a task of their own.
//! New targets wait for the debugger until `Fetch.enable` has been answered on them.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, Weak};

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::REQUEST_TIMEOUT;
use super::conn::Conn;

/// Why `url`, asked for by the tab labelled `tab` (`None` for a popup, a worker or a tab not
/// yet listed), may not load; `None` lets it.
pub(crate) type Judge = Arc<dyn Fn(Option<u32>, &str) -> Option<String> + Send + Sync>;

/// The most refused URLs kept for one owner until a call reports them.
const REFUSED: usize = 8;
/// The longest URL repeated back.
const URL_CHARS: usize = 500;

struct Owner {
    judge: Judge,
    /// Refused URLs and why, waiting to be reported.
    refused: Vec<(String, String)>,
}

/// What an attached debugger session is.
#[derive(Default)]
struct Attached {
    target: String,
    opener: Option<String>,
    parent: Option<String>,
    context: String,
}

/// The guards of one browser process.
#[derive(Default)]
pub(crate) struct State {
    owners: HashMap<u64, Owner>,
    next: u64,
    /// Page targets a session listed as its tabs: the owner and the tab's label.
    tabs: HashMap<String, (u64, u32)>,
    /// Browser contexts that belong to one session.
    contexts: HashMap<String, u64>,
    sessions: HashMap<String, Attached>,
}

impl State {
    pub(crate) fn add(&mut self, judge: Judge, context: Option<&str>) -> u64 {
        self.next += 1;
        self.owners.insert(
            self.next,
            Owner {
                judge,
                refused: Vec::new(),
            },
        );
        if let Some(context) = context {
            self.contexts.insert(context.to_string(), self.next);
        }
        self.next
    }

    pub(crate) fn remove(&mut self, owner: u64) {
        self.owners.remove(&owner);
        self.tabs.retain(|_, (known, _)| *known != owner);
        self.contexts.retain(|_, known| *known != owner);
    }

    /// Notes a tab's own debugger session, attached by this program. Its attach event may
    /// have come before the guarding began, and would then never have been seen.
    pub(crate) fn attached(&mut self, session: &str, target: &str) {
        self.sessions
            .entry(session.to_string())
            .or_insert_with(|| Attached {
                target: target.to_string(),
                opener: None,
                parent: None,
                context: String::new(),
            });
    }

    pub(crate) fn tab(&mut self, owner: u64, target: &str, label: u32) {
        self.tabs.insert(target.to_string(), (owner, label));
    }

    /// The refused URLs not yet reported to `owner`.
    pub(crate) fn take_refused(&mut self, owner: u64) -> Vec<(String, String)> {
        self.owners
            .get_mut(&owner)
            .map(|owner| std::mem::take(&mut owner.refused))
            .unwrap_or_default()
    }

    /// Whose tab a session is, and its label: its own page, the page that opened it, the page it
    /// is in, or its context's session.
    fn owner_of(&self, session: &str) -> (Option<u64>, Option<u32>) {
        let mut current = session;
        // Bounded: parents form a short chain.
        for _ in 0..8 {
            let Some(info) = self.sessions.get(current) else {
                break;
            };
            if let Some((owner, label)) = self.tabs.get(&info.target) {
                return (Some(*owner), Some(*label));
            }
            if let Some(opener) = &info.opener
                && let Some((owner, _)) = self.tabs.get(opener)
            {
                return (Some(*owner), None);
            }
            if let Some(owner) = self.contexts.get(&info.context) {
                return (Some(*owner), None);
            }
            match &info.parent {
                Some(parent) => current = parent,
                None => break,
            }
        }
        (None, None)
    }

    /// Whether the request `url` of `session` is refused, and remembers it for the report. A
    /// target that no session can be said to own needs every session's leave; with no session
    /// left, nothing loads.
    pub(crate) fn refuses(&mut self, session: &str, url: &str) -> bool {
        let (owner, label) = self.owner_of(session);
        let ids: Vec<u64> = match owner {
            Some(owner) => vec![owner],
            None => self.owners.keys().copied().collect(),
        };
        if ids.is_empty() {
            return true;
        }
        let why = ids.iter().find_map(|id| match self.owners.get(id) {
            Some(owner) => (owner.judge)(label, url),
            None => Some("its browser has closed".to_string()),
        });
        let Some(why) = why else {
            return false;
        };
        let shown: String = url
            .chars()
            .filter(|c| !c.is_control())
            .take(URL_CHARS)
            .collect();
        for id in ids {
            if let Some(owner) = self.owners.get_mut(&id)
                && owner.refused.len() < REFUSED
                && owner.refused.iter().all(|(known, _)| *known != shown)
            {
                owner.refused.push((shown.clone(), why.clone()));
            }
        }
        true
    }
}

/// The command that answers a paused request by failing it.
pub(crate) fn fail(request: &Value) -> Value {
    json!({"requestId": request, "errorReason": "BlockedByClient"})
}

/// The `Fetch.enable` parameters: only documents are judged; other requests are the proxy's.
pub(crate) fn patterns() -> Value {
    json!({"patterns": [{"urlPattern": "*", "resourceType": "Document", "requestStage": "Request"}]})
}

/// The auto-attach that stops a new target until it is guarded.
pub(crate) fn auto_attach() -> Value {
    json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true})
}

/// Answers the pauses and guards the targets the browser reports, until the connection ends.
pub(crate) async fn run(conn: Weak<Conn>, mut events: UnboundedReceiver<Value>) {
    while let Some(event) = events.recv().await {
        let Some(conn) = conn.upgrade() else {
            return;
        };
        let session = event["sessionId"].as_str().map(str::to_string);
        let params = &event["params"];
        match event["method"].as_str().unwrap_or_default() {
            "Fetch.requestPaused" => {
                let url = params["request"]["url"].as_str().unwrap_or_default();
                let session = session.as_deref().unwrap_or_default();
                let refused = conn
                    .guards()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .refuses(session, url);
                let request = &params["requestId"];
                if refused {
                    conn.fire(Some(session), "Fetch.failRequest", fail(request));
                } else {
                    let go = json!({"requestId": request});
                    conn.fire(Some(session), "Fetch.continueRequest", go);
                }
            }
            "Target.attachedToTarget" => {
                let Some(child) = params["sessionId"].as_str().map(str::to_string) else {
                    continue;
                };
                let info = &params["targetInfo"];
                let text = |key: &str| info[key].as_str().unwrap_or_default().to_string();
                conn.guards()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .sessions
                    .insert(
                        child.clone(),
                        Attached {
                            target: text("targetId"),
                            opener: info["openerId"].as_str().map(str::to_string),
                            parent: session,
                            context: text("browserContextId"),
                        },
                    );
                // Each target on its own, so a slow one holds back no other's pauses.
                tokio::spawn(guard_target(
                    conn,
                    child,
                    text("targetId"),
                    text("type"),
                    params["waitingForDebugger"] == true,
                ));
            }
            "Target.detachedFromTarget" => {
                if let Some(gone) = params["sessionId"].as_str() {
                    conn.guards()
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .sessions
                        .remove(gone);
                }
            }
            _ => {}
        }
    }
}

/// Turns the pauses on for a new target, then lets it run. A page or frame that will not be
/// guarded is closed; a worker that will not (it asks for no documents) runs.
async fn guard_target(
    conn: Arc<Conn>,
    session: String,
    target: String,
    kind: String,
    waiting: bool,
) {
    let documents = matches!(kind.as_str(), "page" | "iframe");
    if documents || kind.ends_with("worker") {
        let enabled = conn
            .call(REQUEST_TIMEOUT, Some(&session), "Fetch.enable", patterns())
            .await;
        if let Err(error) = enabled {
            tracing::debug!(%kind, %error, "a target would not pause its requests");
            if documents && !conn.closed() {
                conn.fire(None, "Target.closeTarget", json!({"targetId": target}));
                return;
            }
        }
        // Frames and workers it starts wait to be guarded too.
        let _ = conn
            .call(
                REQUEST_TIMEOUT,
                Some(&session),
                "Target.setAutoAttach",
                auto_attach(),
            )
            .await;
    }
    if waiting {
        conn.fire(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}));
    }
}
