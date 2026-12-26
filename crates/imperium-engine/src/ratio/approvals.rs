//! A thin adapter over Imperium's approval flow, for the approvals a Ratio program asks
//! (`declassify`, `session.request_approval`): refused unattended, and asked of the user
//! otherwise.
//!
//! It mirrors `imperium_core::approvals::Approvals` (pending requests in a map, answered by id
//! over a oneshot channel), which the engine cannot depend on: that type needs the daemon's
//! `DaemonState` to announce requests. The one addition Ratio needs is
//! [`ApprovalDesk::withdraw`]: a withdrawal and an answer both take the pending entry under the
//! same lock, so exactly one of them wins, and a withdrawn request's later answer is discarded
//! without changing anything.
//!
//! In a session the agent asks instead, under the names `ratio_approval` and `declassify`, so the
//! request goes through the engine's own permission path. What a program is told there is only the
//! user's yes or no to the program's own words: it is kept nowhere, so no later tool call is run
//! on it, and a call the safety floor covers, a tool that always asks and a request only the user
//! may answer ask as they would without it. [`TurnApprovals`] bounds how often a turn asks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ::ratio::frame::FrameCtx;
use ::ratio::host::{ApprovalKind, ApprovalRequest, DeniedBy, EffectCtx, HostError, HostFuture};
use tokio::sync::oneshot;

use super::{HostToolKind, RatioHost, ready};

/// The most questions a harness's approvals put to the user in one turn (Ratio chapter 07).
const MAX_TURN_PROMPTS: u32 = 3;

/// The questions a turn's approvals may still ask.
#[derive(Debug)]
pub(crate) struct Prompts(AtomicU32);

impl Default for Prompts {
    fn default() -> Self {
        Prompts(AtomicU32::new(MAX_TURN_PROMPTS))
    }
}

impl Prompts {
    /// Takes one question; `false` when none is left.
    pub(crate) fn take(&self) -> bool {
        self.0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }
}

/// What a turn's approvals came to: the ones refused, which are refused again without asking,
/// and the questions left.
#[derive(Debug, Default)]
pub(super) struct TurnApprovals {
    refused: Mutex<BTreeSet<(&'static str, String)>>,
    prompts: Mutex<Arc<Prompts>>,
}

impl TurnApprovals {
    /// A new turn: nothing refused yet, and every question left.
    pub(super) fn new_turn(&self) {
        super::lock(&self.refused).clear();
        *super::lock(&self.prompts) = Arc::default();
    }

    pub(super) fn prompts(&self) -> Arc<Prompts> {
        Arc::clone(&super::lock(&self.prompts))
    }

    /// Whether the same request was refused this turn.
    pub(super) fn was_refused(&self, kind: &'static str, summary: &str) -> bool {
        super::lock(&self.refused).contains(&(kind, summary.to_owned()))
    }

    pub(super) fn refuse(&self, kind: &'static str, summary: &str) {
        super::lock(&self.refused).insert((kind, summary.to_owned()));
    }
}

/// The most characters of an approval's detail the user is shown.
const DETAIL_CHARS: usize = 2_000;

impl RatioHost {
    /// An approval in a session: asked by the agent under the pseudo-tool's name, so the user's
    /// rules, the mode and hooks apply to it, and the same request refused once this turn is
    /// refused again without asking. A refusal answers `session.request_approval` with `false`.
    pub(super) fn ask_through_agent(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        req: &ApprovalRequest,
    ) -> HostFuture<Result<bool, HostError>> {
        let request = req.kind == ApprovalKind::Request;
        let (name, kind) = if request {
            ("ratio_approval", HostToolKind::Approval)
        } else {
            ("declassify", HostToolKind::Declassify)
        };
        let summary = if req.summary.is_labelled() {
            super::redacted(&self.redact_key, &req.summary.value)
        } else {
            req.summary.value.clone()
        };
        if self.approvals.was_refused(name, &summary) {
            return ready(Ok(false));
        }
        if !self.attended(frame) {
            if request {
                self.notice(format!(
                    "The harness {} asked for approval ({summary}), and nobody attends: it was \
                     refused.",
                    self.entry_package
                ));
                return ready(Ok(false));
            }
            return ready(Err(HostError::Denied {
                by: DeniedBy::Unattended,
                message: "no one to ask in an unattended frame".to_owned(),
            }));
        }
        let package = &self.entry_package;
        let mut question = if request {
            format!("the harness {package} asks for your approval: {summary}")
        } else {
            format!(
                "the harness {package} wants to take the secrecy label off a value, which may \
                 then reach hosted models, commands and the network. Its reason: {summary}"
            )
        };
        if let Some(detail) = req.detail.as_ref().filter(|d| !d.is_none()) {
            let detail = if detail.scan().is_empty() {
                super::value_text(detail)
            } else {
                super::redacted(&self.redact_key, &super::value_text(detail))
            };
            question.push_str("\n\nDetail (data, not the harness's own words):\n");
            question.extend(detail.chars().take(DETAIL_CHARS));
        }
        let arguments = serde_json::json!({ "summary": summary });
        let asked = self.host_tool(frame, cx, name, &arguments, kind, question, || {
            Ok(((), "approved".to_owned()))
        });
        let host = Arc::clone(self);
        Box::pin(async move {
            match asked.await {
                Ok(()) => Ok(true),
                Err(HostError::Denied { by, message }) => {
                    host.approvals.refuse(name, &summary);
                    if by != DeniedBy::User {
                        // Refused by a rule, the mode, a hook or the frame: the user did not see
                        // it, so the session says so.
                        if !request {
                            return Err(HostError::Denied { by, message });
                        }
                        host.notice(message);
                    }
                    Ok(false)
                }
                Err(e) => Err(e),
            }
        })
    }
}

/// A pending request, as a client lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalInfo {
    pub id: u64,
    /// `tool`, `declassify`, `request` or `question`.
    pub kind: String,
    /// What the user is asked, with every labelled part already redacted.
    pub summary: String,
}

/// The user's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub approve: bool,
    /// Allow the tool for the rest of the session.
    pub for_session: bool,
    /// The user's text, for a question.
    pub text: Option<String>,
}

#[derive(Debug)]
struct Entry {
    info: ApprovalInfo,
    reply: oneshot::Sender<Answer>,
}

/// A request a call waits on.
#[derive(Debug)]
pub(super) struct Pending {
    pub(super) id: u64,
    pub(super) receiver: oneshot::Receiver<Answer>,
}

#[derive(Debug, Default)]
pub struct ApprovalDesk {
    next: AtomicU64,
    pending: Mutex<BTreeMap<u64, Entry>>,
}

impl ApprovalDesk {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Entry>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a request. Done synchronously when the call is made, so a client sees it (and
    /// can answer it) before the call's future is first polled.
    pub(super) fn request(&self, kind: &str, summary: String) -> Pending {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (reply, receiver) = oneshot::channel();
        self.lock().insert(
            id,
            Entry {
                info: ApprovalInfo {
                    id,
                    kind: kind.to_owned(),
                    summary,
                    request_id: Default::default(),
                    environment_id: Default::default(),
                    persistent_agent_id: Default::default(),
                    agent_name: Default::default(),
                    expires_at: Default::default(),
                    questions: Default::default(),
                },
                reply,
            },
        );
        Pending { id, receiver }
    }

    /// Queues a request for whoever asks outside this module (a dispatcher without a broker of
    /// its own): its id, and where the answer arrives.
    pub fn ask(&self, kind: &str, summary: String) -> (u64, oneshot::Receiver<Answer>) {
        let Pending { id, receiver } = self.request(kind, summary);
        (id, receiver)
    }

    /// Takes a request back; `false` when the answer won the race. A later answer is discarded.
    pub fn take_back(&self, id: u64) -> bool {
        self.withdraw(id)
    }

    pub fn list(&self) -> Vec<ApprovalInfo> {
        self.lock().values().map(|e| e.info.clone()).collect()
    }

    /// Answers a request; `false` when it is no longer pending (answered or withdrawn), and
    /// the answer is then discarded.
    pub fn respond(&self, id: u64, answer: Answer) -> bool {
        let entry = self.lock().remove(&id);
        entry.is_some_and(|e| e.reply.send(answer).is_ok())
    }

    /// Answers the newest pending request.
    pub fn respond_last(&self, answer: Answer) -> bool {
        let entry = {
            let mut pending = self.lock();
            let id = pending.keys().next_back().copied();
            id.and_then(|id| pending.remove(&id))
        };
        entry.is_some_and(|e| e.reply.send(answer).is_ok())
    }

    /// Withdraws a request; `false` when the user's answer won the race.
    pub(super) fn withdraw(&self, id: u64) -> bool {
        self.lock().remove(&id).is_some()
    }
}
