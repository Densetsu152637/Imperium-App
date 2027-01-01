//! A session's events: the history, the stream subscribers hear, and the brokers of what a
//! turn waits on (permissions and questions).

pub(crate) use imperium_api::sync::lock;

use super::*;

/// Journals, records, and broadcasts events, attributing each to an agent.
#[derive(Debug)]
pub(crate) struct Emitter {
    pub(super) session_id: String,
    pub(super) journal: Mutex<Journal>,
    /// Held from the status an event causes until the event is journaled, and to close the
    /// journal: nobody who saw a request answered closes it before the line that says so.
    pub(super) settling: Mutex<()>,
    pub(super) history: History,
    pub(super) events: broadcast::Sender<AgentEvent>,
    pub(crate) controls: Arc<Controls>,
    pub(super) agents: Arc<AgentStore>,
    /// Masks Imperium keys before an event is journaled, kept or sent.
    pub(super) mask: Mutex<KeyMask>,
    /// Whether the last event could not be written to the journal.
    pub(super) journal_failed: AtomicBool,
    /// Makes every flush of the journal fail (tests only): the disk is full, or gone.
    pub(super) journal_fault: AtomicBool,
}

/// Masks Imperium Cloud keys (`imk_live_…`, `imk_test_…`) in every event a session records, so a
/// key never reaches the journal (and so an export or a resumed session), the history or a
/// client, `permission_requested` included. A streamed reply can split a
/// key across two `text_delta`s (or `thinking_delta`s), so each agent's stream is passed through
/// a [`StreamRedactor`], which holds back a tail that could still grow into a key until the next
/// piece, or until another event of that agent ends the stream. A status change does not end
/// it: it can come between two pieces of one reply. A forming answer (`question_delta`) is a
/// stream of its own per question under the asker: it does not end the asker's streams, nor they
/// it, and a tail still held when the question ends is dropped, as `question_answered` carries
/// the answer.
#[derive(Debug, Default)]
pub(super) struct KeyMask {
    pub(super) streams: HashMap<String, Streams>,
}

#[derive(Debug, Default)]
pub(super) struct Streams {
    pub(super) text: StreamRedactor,
    pub(super) thinking: StreamRedactor,
    pub(super) thinking_at: Option<u64>,
    /// The answers forming for this agent, by question id.
    pub(super) questions: HashMap<String, StreamRedactor>,
}

impl Streams {
    pub(super) fn flush_text(&mut self, agent_id: &str, out: &mut Vec<AgentEvent>) {
        let text = self.text.finish();
        if !text.is_empty() {
            out.push(AgentEvent {
                agent_id: agent_id.to_string(),
                event: SessionEvent::TextDelta { text },
            });
        }
    }

    pub(super) fn flush_thinking(&mut self, agent_id: &str, out: &mut Vec<AgentEvent>) {
        let text = self.thinking.finish();
        if !text.is_empty() {
            out.push(AgentEvent {
                agent_id: agent_id.to_string(),
                event: SessionEvent::ThinkingDelta {
                    text,
                    at_ms: self.thinking_at,
                },
            });
        }
    }
}

impl KeyMask {
    /// The events to record in place of `event`: none (a piece held back), one, or a held tail
    /// followed by the event.
    pub(super) fn mask(&mut self, event: AgentEvent) -> Vec<AgentEvent> {
        let AgentEvent { agent_id, event } = event;
        let mut out = Vec::new();
        let streams = self.streams.entry(agent_id.clone()).or_default();
        match event {
            SessionEvent::TextDelta { text } => {
                streams.flush_thinking(&agent_id, &mut out);
                let text = streams.text.push(&text);
                if !text.is_empty() {
                    out.push(AgentEvent {
                        agent_id: agent_id.clone(),
                        event: SessionEvent::TextDelta { text },
                    });
                }
            }
            SessionEvent::ThinkingDelta { text, at_ms } => {
                streams.flush_text(&agent_id, &mut out);
                streams.thinking_at = at_ms;
                let text = streams.thinking.push(&text);
                if !text.is_empty() {
                    out.push(AgentEvent {
                        agent_id: agent_id.clone(),
                        event: SessionEvent::ThinkingDelta { text, at_ms },
                    });
                }
            }
            SessionEvent::QuestionDelta { question_id, text } => {
                // An empty piece starts the answer over, so what was held goes with it.
                let restart = text.is_empty();
                let text = if restart {
                    streams.questions.remove(&question_id);
                    text
                } else {
                    let held = streams.questions.entry(question_id.clone()).or_default();
                    held.push(&text)
                };
                if restart || !text.is_empty() {
                    out.push(AgentEvent {
                        agent_id: agent_id.clone(),
                        event: SessionEvent::QuestionDelta { question_id, text },
                    });
                }
            }
            // The user's question to a knowledge agent is under the root, whose reply may be
            // streaming: neither end of it ends that stream.
            event @ (SessionEvent::StatusChanged { .. }
            | SessionEvent::QuestionAsked { .. }
            | SessionEvent::QuestionAnswered { .. }) => {
                if let SessionEvent::QuestionAnswered { question_id, .. } = &event {
                    streams.questions.remove(question_id);
                }
                out.push(AgentEvent {
                    agent_id: agent_id.clone(),
                    event: masked(event),
                });
            }
            event => {
                streams.flush_text(&agent_id, &mut out);
                streams.flush_thinking(&agent_id, &mut out);
                out.push(AgentEvent {
                    agent_id: agent_id.clone(),
                    event: masked(event),
                });
            }
        }
        if !streams.text.is_holding()
            && !streams.thinking.is_holding()
            && streams.questions.is_empty()
        {
            self.streams.remove(&agent_id);
        }
        out
    }
}

/// `event` with every key in its text masked ([`imperium_cloud_client::key::redact`] over its JSON
/// form, which keeps the JSON valid: a key is base62 inside one string).
pub(super) fn masked(event: SessionEvent) -> SessionEvent {
    let Ok(text) = serde_json::to_string(&event) else {
        return event;
    };
    match imperium_cloud_client::key::redact(&text) {
        std::borrow::Cow::Borrowed(_) => event,
        std::borrow::Cow::Owned(masked) => {
            serde_json::from_str(&masked).unwrap_or_else(|_| SessionEvent::Notice {
                message: "An event that held an Imperium key was withheld.".into(),
            })
        }
    }
}

impl Emitter {
    /// Reads the events recorded so far.
    pub(crate) fn with_history<R>(&self, read: impl FnOnce(&[AgentEvent]) -> R) -> R {
        read(&self.history.lock())
    }

    /// Makes sure everything recorded so far is on the disk: the last event was written to the
    /// journal, and the journal is flushed. Called before a call that changes something runs, so
    /// that a restart, also after a power cut, finds the call recorded as started.
    ///
    /// # Errors
    ///
    /// When the last event could not be written, or the journal cannot be flushed.
    pub(crate) fn sync_journal(&self) -> std::io::Result<()> {
        if self.journal_failed.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(
                "the last event could not be written to the journal",
            ));
        }
        if self.journal_fault.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("the journal cannot be flushed"));
        }
        lock(&self.journal).sync()
    }

    /// Keeps at most [`HISTORY_LIMIT`] events in memory from the next one on.
    pub(super) fn bound_history(&self) {
        self.history.bound(HISTORY_LIMIT);
    }

    pub(super) fn rotate_journal(&self, bytes: u64) {
        lock(&self.journal).rotate_at(bytes);
    }

    /// How many events the session has recorded.
    pub(crate) fn event_count(&self) -> usize {
        self.history.lock().recorded()
    }

    /// Reads the history with where in it the events recorded since there were `count` begin.
    pub(crate) fn with_history_since<R>(
        &self,
        count: usize,
        read: impl FnOnce(&[AgentEvent], usize) -> R,
    ) -> R {
        let history = self.history.lock();
        read(&history, history.position(count))
    }

    /// Records and broadcasts an event, followed by a status change it causes.
    pub(crate) fn emit(&self, agent_id: &str, event: SessionEvent) {
        let event = AgentEvent {
            agent_id: agent_id.to_string(),
            event,
        };
        let changed = {
            let _settling = lock(&self.settling);
            let changed = self.controls.observe(&event);
            self.record(event);
            changed
        };
        if let Some(status) = changed {
            self.emit_raw(ROOT_AGENT, status);
        }
    }

    /// Records and broadcasts an event without updating the status from it.
    pub(crate) fn emit_raw(&self, agent_id: &str, event: SessionEvent) {
        self.record(AgentEvent {
            agent_id: agent_id.to_string(),
            event,
        });
    }

    pub(super) fn record(&self, event: AgentEvent) {
        // Under the mask's lock, so an agent's held piece and what follows it keep their order.
        let mut mask = lock(&self.mask);
        for event in mask.mask(event) {
            self.record_masked(event);
        }
    }

    pub(super) fn record_masked(&self, event: AgentEvent) {
        // A forming answer is live only: neither the journal nor the history holds a piece.
        // Sent under the history lock, so it keeps its order with what is recorded.
        if matches!(event.event, SessionEvent::QuestionDelta { .. }) {
            let _history = self.history.lock();
            let _ = self.events.send(event);
            return;
        }
        let written = lock(&self.journal).record(&event);
        self.journal_failed
            .store(written.is_err(), Ordering::SeqCst);
        if let Err(error) = written {
            tracing::warn!(session = %self.session_id, %error, "could not write the session journal");
        }
        // Record and broadcast under the history lock so subscribe_with_history sees each
        // event exactly once. No subscribers is fine: the journal still has the event.
        let mut history = self.history.lock();
        // Under the history lock, so agent records follow events in journal order.
        self.agents.observe(&event);
        history.add(event.clone());
        let _ = self.events.send(event);
    }
}

/// The id the permission requests and questions of a rebuilt session start after, so a client that
/// still shows one from before never has an answer to it taken for a new one's: the highest id in
/// `history`, or the time in seconds when that is higher. The journal is only ever added to, but a
/// line it could not write or that cannot be read again is missing from it; a run asks far less
/// than once a second, so the time is above every id of the runs before.
pub(super) fn requests_before(history: &[AgentEvent]) -> u64 {
    history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::PermissionRequested { request_id, .. }
            | SessionEvent::QuestionsAsked { request_id, .. }
            | SessionEvent::PlanReviewRequested { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .max(imperium_api::time::unix_ms() / 1000)
}

/// Pending permission requests from any agent, answered by the user through the session.
#[derive(Default)]
pub(crate) struct PermissionBroker {
    pub(super) next_id: AtomicU64,
    pub(super) denying: AtomicBool,
    pub(super) pending: Mutex<HashMap<u64, oneshot::Sender<Reply>>>,
    /// The latest requests taken back unanswered ([`PermissionBroker::cancel`]), oldest first and
    /// at most [`WITHDRAWN_KEPT`]: an answer to one is expired.
    pub(super) withdrawn: Mutex<std::collections::VecDeque<u64>>,
    /// Requests the program that started the session answers, not the user
    /// ([`PermissionBroker::note_program`]).
    pub(super) by_program: Mutex<std::collections::HashSet<u64>>,
    /// Calls `dont_ask` refused instead of asking about, until [`super::Session::take_unasked`]
    /// reads them; the latest [`UNASKED_KEPT`].
    pub(super) unasked: Mutex<std::collections::VecDeque<UnaskedCall>>,
}

/// How many refused calls are kept for a reader that may never come.
const UNASKED_KEPT: usize = 512;

/// A call that would have asked, refused because the session never asks (`dont_ask`): no
/// permission request was made for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnaskedCall {
    pub agent: String,
    pub tool: String,
    pub summary: String,
}

/// How many withdrawn requests the broker remembers, to refuse a late answer as expired. An
/// answer to an older one finds no pending request and is ignored all the same.
pub(super) const WITHDRAWN_KEPT: usize = 64;

/// How a permission request ended, as the engine sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    /// A client answered it.
    Decided(PermissionDecision),
    /// Nobody did: the session was stopped, every client went away or a wake was given up, and
    /// the broker denied it. The model sees a denial all the same, but no person declined.
    Unanswered,
}

/// What became of an answer to a permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resolved {
    /// The request was pending and gets the answer.
    Answered,
    /// The request had been withdrawn: the answer came too late and is ignored.
    Late,
    /// No such request is pending (already answered, or never made).
    Unknown,
}

impl PermissionBroker {
    /// A broker whose first request has the id after `id`.
    pub(super) fn starting_after(id: u64) -> Self {
        Self {
            next_id: AtomicU64::new(id),
            ..Self::default()
        }
    }

    /// Takes an id from the requests' sequence without registering a permission request.
    pub(crate) fn next_request_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Registers a request; the receiver resolves with the user's answer.
    pub(crate) fn request(&self) -> (u64, oneshot::Receiver<Reply>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (answer, receiver) = oneshot::channel();
        let mut pending = lock(&self.pending);
        if self.denying.load(Ordering::Relaxed) {
            let _ = answer.send(Reply::Unanswered);
        } else {
            pending.insert(id, answer);
        }
        (id, receiver)
    }

    /// Notes that the answer about to come for a pending request is a program's. Called before the
    /// answer is sent, so it is never taken for the user's; one of theirs that is on its way at
    /// that moment counts as the program's.
    /// Records a call `dont_ask` refused.
    pub(crate) fn note_unasked(&self, agent: &str, tool: &str, summary: &str) {
        let mut unasked = lock(&self.unasked);
        if unasked.len() == UNASKED_KEPT {
            unasked.pop_front();
        }
        unasked.push_back(UnaskedCall {
            agent: agent.to_string(),
            tool: tool.to_string(),
            summary: summary.to_string(),
        });
    }

    pub(super) fn note_program(&self, id: u64) {
        if self.is_pending(id) {
            lock(&self.by_program).insert(id);
        }
    }

    /// Whether a program answered the request; forgets it.
    pub(crate) fn take_by_program(&self, id: u64) -> bool {
        lock(&self.by_program).remove(&id)
    }

    pub(super) fn resolve(&self, id: u64, decision: PermissionDecision) -> Resolved {
        if let Some(answer) = lock(&self.pending).remove(&id) {
            let _ = answer.send(Reply::Decided(decision));
            return Resolved::Answered;
        }
        if self.expired(id) {
            Resolved::Late
        } else {
            Resolved::Unknown
        }
    }

    /// Takes a pending request back without an answer (a program waited too long for it); an
    /// answer that arrives later is ignored and [`PermissionBroker::expired`] says so. Returns
    /// false when the request was no longer pending: an answer took it first (the caller still
    /// denies, see `Agent::withdraw_request`).
    pub(crate) fn cancel(&self, id: u64) -> bool {
        // Both locks are held together, so `expired` never misses a request that has left
        // `pending` but is not yet in `withdrawn`.
        let mut pending = lock(&self.pending);
        if pending.remove(&id).is_none() {
            return false;
        }
        let mut withdrawn = lock(&self.withdrawn);
        withdrawn.push_back(id);
        while withdrawn.len() > WITHDRAWN_KEPT {
            withdrawn.pop_front();
        }
        true
    }

    /// Whether the request still waits for an answer.
    pub(crate) fn is_pending(&self, id: u64) -> bool {
        lock(&self.pending).contains_key(&id)
    }

    /// Whether the request was taken back unanswered (among the latest [`WITHDRAWN_KEPT`]).
    pub(crate) fn expired(&self, id: u64) -> bool {
        lock(&self.withdrawn).contains(&id)
    }

    /// Denies the requests pending now; later ones are asked as usual.
    pub(super) fn deny_pending(&self) {
        let mut pending = lock(&self.pending);
        for (_, answer) in pending.drain() {
            let _ = answer.send(Reply::Unanswered);
        }
    }

    /// Denies every pending request and any made from now on.
    pub(super) fn deny_all(&self) {
        let mut pending = lock(&self.pending);
        self.denying.store(true, Ordering::Relaxed);
        for (_, answer) in pending.drain() {
            let _ = answer.send(Reply::Unanswered);
        }
    }
}

/// Pending `ask_user` batches, answered by the user through the session.
#[derive(Default)]
pub(crate) struct QuestionBroker {
    pub(super) next_id: AtomicU64,
    pub(super) closed: AtomicBool,
    pub(super) pending: Mutex<HashMap<u64, oneshot::Sender<Vec<String>>>>,
}

impl QuestionBroker {
    /// A broker whose first batch has the id after `id`.
    pub(super) fn starting_after(id: u64) -> Self {
        Self {
            next_id: AtomicU64::new(id),
            ..Self::default()
        }
    }

    /// Registers a batch; the receiver resolves with the answers, or errors when nobody can
    /// answer any more.
    pub(crate) fn request(&self) -> (u64, oneshot::Receiver<Vec<String>>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (answer, receiver) = oneshot::channel();
        let mut pending = lock(&self.pending);
        if !self.closed.load(Ordering::Relaxed) {
            pending.insert(id, answer);
        }
        (id, receiver)
    }

    pub(super) fn resolve(&self, id: u64, answers: Vec<String>) {
        if let Some(answer) = lock(&self.pending).remove(&id) {
            let _ = answer.send(answers);
        }
    }

    /// Forgets a batch nobody answered in time.
    pub(crate) fn cancel(&self, id: u64) {
        lock(&self.pending).remove(&id);
    }

    /// Fails every pending batch and any asked from now on.
    pub(super) fn close(&self) {
        let mut pending = lock(&self.pending);
        self.closed.store(true, Ordering::Relaxed);
        pending.clear();
    }
}

impl Emitter {
    /// Whether the root's model was switched after its last turn started (or with no turn yet).
    pub(super) fn switched_since_last_turn(&self) -> bool {
        self.history
            .lock()
            .iter()
            .rev()
            .filter(|event| event.agent_id == ROOT_AGENT)
            .find_map(|event| match event.event {
                SessionEvent::ModelChanged { .. } => Some(true),
                SessionEvent::TurnStarted { .. } => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    }

    /// What became of the root's last recorded turn.
    pub(super) fn cut_off_turn(&self) -> CutOff {
        let history = self.history.lock();
        // The newest of `work_stopped` and `work_resumed`, if any. One from before the turn
        // began counts too: a stop can arrive between a message being taken off the queue and
        // its turn starting.
        let mut stopped = None;
        let mut began = false;
        for event in history.iter().rev().filter(|e| e.agent_id == ROOT_AGENT) {
            match event.event {
                SessionEvent::WorkStopped {} => {
                    stopped.get_or_insert(true);
                }
                SessionEvent::WorkResumed {} => {
                    stopped.get_or_insert(false);
                }
                SessionEvent::TurnStarted { .. } => began = true,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } if !began => {
                    break;
                }
                _ => {}
            }
            if began && stopped.is_some() {
                break;
            }
        }
        match (began, stopped) {
            (false, _) => CutOff::No,
            (true, Some(true)) => CutOff::Stopped,
            (true, _) => CutOff::Running,
        }
    }

    /// What a restart found of the root's last turn. Read as the session starts, before anyone
    /// can act on it (a resume would otherwise read as a turn that was running), and tells the
    /// session which message a held turn answers, which the daemon holds to limits.
    pub(super) fn restart(&self, scopes_dir: &Path, conversation: &Path, saved: Saved) -> Restart {
        let cut_off = self.cut_off_turn();
        // The turn as its last round left it. It counts only when it is newer than the saved
        // conversation: an older one is the trace of a turn that ended since (a restart came
        // before the copy was removed, or an earlier version of the daemon ran turns that it
        // knew nothing of), and going on from it would undo them. When the saved conversation
        // cannot be parsed, the kept turn is all there is and stands in for it.
        let running = (saved.kept_stands_in || running_turn_is_newer(scopes_dir, conversation))
            .then(|| read_kept_turn(scopes_dir, Kept::Running))
            .flatten();
        // A stopped turn goes on from the copy the stop held it as. Without one (a tool was
        // still running when the daemon went down, so the turn never reached its hold), the
        // rounds it had kept are what it goes on from: they are not thrown away.
        let (held, running) = match cut_off {
            CutOff::Stopped => (read_kept_turn(scopes_dir, Kept::Held).or(running), None),
            CutOff::Running | CutOff::No => (None, running),
        };
        let goes_on = match cut_off {
            CutOff::Stopped => held.as_ref(),
            CutOff::Running => running.as_ref(),
            CutOff::No => None,
        };
        if let Some(turn) = goes_on {
            self.controls.set_turn_message(turn.message_id.clone());
        }
        Restart {
            cut_off,
            held,
            running,
            conversation: saved.conversation,
            fallback: saved.notice,
            end_cut_off: false,
        }
    }
}

/// Whether, and how, a restart cut off the root's last turn.
#[derive(Debug, PartialEq, Eq, Default)]
pub(super) enum CutOff {
    /// The turn finished, or there was none.
    #[default]
    No,
    /// It was running.
    Running,
    /// The user had it stopped.
    Stopped,
}

/// The root's conversation as a stop halted it in the middle of a turn, kept so the turn can go
/// on after a daemon restart.
#[derive(Debug, serde::Deserialize)]
pub(super) struct HeldTurn {
    /// The message the turn answers: the daemon holds some messages' turns to limits.
    pub(super) message_id: Option<String>,
    pub(super) messages: Vec<crate::stored::StoredMessage>,
    /// A streamed assistant reply was interrupted and is waiting for its steering event.
    /// `None` in older kept-turn files.
    #[serde(default)]
    pub(super) interrupted_model: bool,
    /// What the workflow gate knew; `None` in a file of an earlier version.
    #[serde(default)]
    pub(super) gate: Option<crate::agent::GateRecord>,
    /// How many events the session had recorded when the copy was written: what the journal
    /// holds after them happened since. `None` in a file that does not say.
    #[serde(default)]
    pub(super) events: Option<usize>,
}

/// [`HeldTurn`] as it is written.
#[derive(serde::Serialize)]
struct KeptTurn<'a> {
    message_id: Option<String>,
    messages: Vec<crate::stored::MessageToStore<'a>>,
    gate: crate::agent::GateRecord,
    interrupted_model: bool,
}

/// The root's last turn as a restart left it. The default is a new session's: none.
#[derive(Debug, Default)]
pub(super) struct Restart {
    pub(super) cut_off: CutOff,
    /// The conversation of a stopped turn, when it was kept.
    pub(super) held: Option<HeldTurn>,
    /// The conversation of the last turn as its last round left it, when it was kept and no
    /// stop holds the turn.
    pub(super) running: Option<HeldTurn>,
    /// The root conversation as the last turn boundary saved it; `None` when it was never saved.
    pub(super) conversation: Option<Vec<crate::stored::StoredMessage>>,
    /// Why the saved conversation was read from another copy than the file itself, to tell.
    pub(super) fallback: Option<String>,
    /// A turn the restart cut off ends there instead of going on.
    pub(super) end_cut_off: bool,
}

/// Which copy of the root's running turn a file keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
    /// As a stop halted it: written when the turn halts, removed when it goes on.
    Held,
    /// As its last round left it: written at every round of a turn, removed when the turn ends.
    Running,
}

/// Beside the subagents' conversations, so it is deleted with the session. Not `.json`, which
/// is read as a subagent's record.
fn kept_turn_path(scopes_dir: &Path, kept: Kept) -> PathBuf {
    agents_dir(scopes_dir).join(match kept {
        Kept::Held => "root.held",
        Kept::Running => "root.turn",
    })
}

/// A kept turn, or `None` when there is none or it cannot be read. A turn file has no previous
/// copy to fall back on: going on from an older round would run again what a later round did.
fn read_kept_turn(scopes_dir: &Path, kept: Kept) -> Option<HeldTurn> {
    let bytes = std::fs::read(kept_turn_path(scopes_dir, kept)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Whether the kept running turn was written after `conversation` was last saved (or that was
/// never saved): its rounds are then newer than the saved conversation.
fn running_turn_is_newer(scopes_dir: &Path, conversation: &Path) -> bool {
    let written = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|file| file.modified())
            .ok()
    };
    match (
        written(&kept_turn_path(scopes_dir, Kept::Running)),
        written(conversation),
    ) {
        (Some(turn), Some(saved)) => turn > saved,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// The root conversation a resumed session starts from, as [`read_conversation`] found it.
#[derive(Debug, Default)]
pub(super) struct Saved {
    /// The conversation the last turn boundary saved; `None` when none was, or when the kept
    /// turn stands in for it.
    pub(super) conversation: Option<Vec<crate::stored::StoredMessage>>,
    /// What the user is told of how it was read, when not simply from its file.
    pub(super) notice: Option<String>,
    /// The saved conversation cannot be parsed, and a kept turn can: that turn holds the whole
    /// conversation and is read in its place, whatever their ages.
    pub(super) kept_stands_in: bool,
}

/// What is wrong with a session's saved conversation, when the session cannot start from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationFault {
    /// Why the file cannot be used, naming it.
    pub reason: String,
    /// Whether the content the file held before its last write is there and can be read: it can
    /// be opened in the file's place ([`Recovery::PreviousCopy`]), at the cost of what the last
    /// write added (usually the last turn).
    pub previous_copy: bool,
}

/// What the user chose to do about a conversation that cannot be read
/// ([`recover_conversation`]). Neither deletes anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// Open the previous copy in the file's place. The unreadable file is kept beside it.
    PreviousCopy,
    /// Start again with an empty conversation. The unreadable file, its previous copy and any
    /// unreadable kept turn are kept beside it under names of their own; the journal (and so
    /// the transcript) and every file the session made stay as they are.
    Empty,
}

fn parse_conversation(bytes: &[u8]) -> Result<Vec<crate::stored::StoredMessage>, String> {
    serde_json::from_slice(bytes).map_err(|error| error.to_string())
}

/// Whether a kept turn of the session can be read: it holds the whole conversation.
fn kept_turn_readable(scopes_dir: &Path) -> bool {
    [Kept::Held, Kept::Running]
        .into_iter()
        .any(|kept| read_kept_turn(scopes_dir, kept).is_some())
}

/// What keeps a session from starting from its saved conversation, if anything does: the file
/// cannot be parsed, no newer whole content lies beside it, and no kept turn stands in for it.
/// Nothing is changed.
///
/// # Errors
///
/// When a file cannot be read at all (as opposed to holding content that does not parse).
pub fn conversation_fault(journal: &Path) -> std::io::Result<Option<ConversationFault>> {
    use crate::durable::Loaded;
    let path = crate::journal::messages_path(journal);
    Ok(match crate::durable::load(&path, parse_conversation)? {
        Loaded::Damaged { reason, previous }
            if !kept_turn_readable(&crate::scope_store::scopes_dir(journal)) =>
        {
            Some(ConversationFault {
                reason,
                previous_copy: previous.is_some(),
            })
        }
        _ => None,
    })
}

/// Makes a session whose saved conversation cannot be read startable again, the way the user
/// chose. Nothing is deleted: files that are replaced are first moved to names of their own.
///
/// # Errors
///
/// When the conversation is not at fault ([`conversation_fault`] is `None`), when there is no
/// readable previous copy to open, or when a file cannot be read, moved or written.
pub fn recover_conversation(journal: &Path, recovery: Recovery) -> std::io::Result<()> {
    use crate::durable::Loaded;
    let refused = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, why.to_owned());
    let path = crate::journal::messages_path(journal);
    let scopes_dir = crate::scope_store::scopes_dir(journal);
    let Loaded::Damaged { .. } = crate::durable::load(&path, parse_conversation)? else {
        return Err(refused(
            "the saved conversation can be read; nothing to recover",
        ));
    };
    if kept_turn_readable(&scopes_dir) {
        return Err(refused(
            "a kept turn holds the conversation; the session starts from it",
        ));
    }
    let previous = crate::durable::previous_of(&path);
    match recovery {
        Recovery::PreviousCopy => {
            let bytes = std::fs::read(&previous)?;
            parse_conversation(&bytes)
                .map_err(|_| refused("there is no previous copy that can be read"))?;
            crate::durable::set_aside(&path)?;
            // The previous copy stays where it is: the next save keeps the same content there.
            crate::durable::replace(&path, &bytes, false)
        }
        Recovery::Empty => {
            crate::durable::set_aside(&path)?;
            crate::durable::set_aside(&previous)?;
            for kept in [Kept::Held, Kept::Running] {
                crate::durable::set_aside(&kept_turn_path(&scopes_dir, kept))?;
            }
            crate::durable::replace(&path, b"[]", false)
        }
    }
}

/// Reads the root conversation a resumed session continues, before anything of the session
/// starts. Read in this order: the file; a whole replacement a crash kept from taking its place
/// (nothing is lost); a kept turn, which holds the whole conversation. The previous copy is
/// older, so it is never read unasked. When none of these can be read the error says why and
/// whether a previous copy can be opened instead ([`conversation_fault`],
/// [`recover_conversation`]), and nothing was changed: a session never starts on an empty
/// conversation because its file is damaged. A file that could not be parsed is moved to a name
/// of its own once other content takes its place, never written over.
///
/// # Errors
///
/// As above, and when a file cannot be read at all: that is returned as it is, and no file is
/// renamed because of it.
pub(super) fn read_conversation(path: &Path, scopes_dir: &Path) -> std::io::Result<Saved> {
    use crate::durable::Loaded;
    Ok(match crate::durable::load(path, parse_conversation)? {
        Loaded::Missing => Saved::default(),
        Loaded::Good {
            value,
            damage: None,
            ..
        } => Saved {
            conversation: Some(value),
            ..Saved::default()
        },
        Loaded::Good {
            value,
            damage: Some(damage),
            ..
        } => {
            let aside = crate::durable::set_aside(path)?;
            Saved {
                conversation: Some(value),
                notice: Some(format!(
                    "The saved conversation could not be read ({damage}). A complete newer copy \
                     that had not yet taken its place was loaded, so nothing is lost; the \
                     unreadable file was kept{}.",
                    kept_as(aside.as_deref())
                )),
                kept_stands_in: false,
            }
        }
        Loaded::Damaged { reason, .. } if kept_turn_readable(scopes_dir) => {
            let aside = crate::durable::set_aside(path)?;
            Saved {
                conversation: None,
                notice: Some(format!(
                    "The saved conversation could not be read ({reason}). The last turn was \
                     kept on disk with the whole conversation and was loaded in its place; the \
                     unreadable file was kept{}.",
                    kept_as(aside.as_deref())
                )),
                kept_stands_in: true,
            }
        }
        Loaded::Damaged { reason, previous } => {
            let choice = if previous.is_some() {
                "its previous copy can be opened in its place, without what the last write added"
            } else {
                "there is no earlier copy"
            };
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "the saved conversation cannot be read ({reason}); {choice}. The session \
                     was not started and no file was changed"
                ),
            ));
        }
    })
}

/// " as <name>" for a file that was set aside.
fn kept_as(aside: Option<&Path>) -> String {
    aside
        .and_then(|path| path.file_name())
        .map(|name| format!(" as {}", name.to_string_lossy()))
        .unwrap_or_default()
}

/// What a turn's conversation was last kept as, so the same content is not written twice.
#[derive(Debug, Default)]
pub(super) struct Keeping {
    /// Whether the root runs a turn of the native loop, whose rounds are kept.
    on: bool,
    /// A hash of the content last written as the running turn.
    last: Option<u64>,
}

impl Shared {
    /// Keeps the running turn's conversation while the root waits out a stop.
    pub(crate) fn keep_held_turn(
        &self,
        messages: &[imperium_api::ChatMessage],
        parts: &HashMap<usize, crate::breakdown::Spans>,
        gate: crate::agent::GateRecord,
    ) {
        if let Err(error) = self.write_kept_turn(Kept::Held, messages, parts, gate, false, None) {
            let path = kept_turn_path(&self.scopes_dir, Kept::Held);
            tracing::warn!(path = %path.display(), %error, "could not keep the stopped turn");
            // An older copy would repeat work already done.
            self.drop_held_turn();
        }
    }

    pub(crate) fn drop_held_turn(&self) {
        self.remove_kept_turn(Kept::Held);
    }

    /// The root starts (or goes on with) a turn of the native loop: its rounds are kept from
    /// here until [`Shared::end_running_turn`].
    pub(crate) fn begin_running_turn(&self) {
        *lock(&self.turn_keeping) = Keeping {
            on: true,
            last: None,
        };
    }

    /// Whether the root runs a turn whose rounds are kept.
    pub(crate) fn keeps_running_turn(&self) -> bool {
        lock(&self.turn_keeping).on
    }

    /// Keeps the running turn's conversation as it stands, so a daemon restart goes on from it:
    /// written whole beside the old copy, flushed, and renamed over it. Content that is already
    /// on disk is not written again. Nothing is kept outside a turn of the native loop.
    pub(crate) fn keep_running_turn(
        &self,
        messages: &[imperium_api::ChatMessage],
        parts: &HashMap<usize, crate::breakdown::Spans>,
        gate: crate::agent::GateRecord,
        interrupted_model: bool,
    ) {
        let last = {
            let keeping = lock(&self.turn_keeping);
            if !keeping.on {
                return;
            }
            keeping.last
        };
        match self.write_kept_turn(
            Kept::Running,
            messages,
            parts,
            gate,
            interrupted_model,
            last,
        ) {
            Ok(written) => lock(&self.turn_keeping).last = Some(written),
            // The copy of an earlier round stays: it is the last good one, and a restart reads in
            // the journal what the turn did after it (`recover::unrecorded_calls`). The next
            // round tries again.
            Err(error) => {
                let path = kept_turn_path(&self.scopes_dir, Kept::Running);
                tracing::warn!(path = %path.display(), %error, "could not keep the running turn");
            }
        }
    }

    /// Removes the kept running turn; the next round writes it afresh.
    pub(crate) fn drop_running_turn(&self) {
        lock(&self.turn_keeping).last = None;
        self.remove_kept_turn(Kept::Running);
    }

    /// The root's turn has ended but its conversation was not saved: the kept copy stays.
    pub(crate) fn leave_running_turn(&self) {
        *lock(&self.turn_keeping) = Keeping::default();
    }

    /// The root's turn has ended and its conversation is saved: nothing is kept of it.
    pub(crate) fn end_running_turn(&self) {
        *lock(&self.turn_keeping) = Keeping::default();
        self.remove_kept_turn(Kept::Running);
    }

    /// Writes a kept turn and returns the hash of its content; `unless` is the hash of what the
    /// file already holds, which is then left alone.
    fn write_kept_turn(
        &self,
        kept: Kept,
        messages: &[imperium_api::ChatMessage],
        parts: &HashMap<usize, crate::breakdown::Spans>,
        gate: crate::agent::GateRecord,
        interrupted_model: bool,
        unless: Option<u64>,
    ) -> std::io::Result<u64> {
        use std::hash::{Hash, Hasher};
        let turn = KeptTurn {
            message_id: self.controls.turn_message(),
            messages: crate::stored::store(messages, parts),
            gate,
            interrupted_model,
        };
        let mut bytes = serde_json::to_vec(&turn)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        let hash = hasher.finish();
        if unless == Some(hash) {
            return Ok(hash);
        }
        // How far the journal had got, added after the hash: it grows with every event, also
        // when the conversation is the same. The object is never empty, so this stays JSON.
        if bytes.pop() == Some(b'}') {
            bytes.extend_from_slice(
                format!(",\"events\":{}}}", self.emitter.event_count()).as_bytes(),
            );
        }
        std::fs::create_dir_all(agents_dir(&self.scopes_dir))?;
        crate::durable::replace(&kept_turn_path(&self.scopes_dir, kept), &bytes, false)?;
        Ok(hash)
    }

    fn remove_kept_turn(&self, kept: Kept) {
        remove_kept_turn_in(&self.scopes_dir, kept);
    }
}

/// Removes a kept turn of the session whose scopes are stored at `scopes_dir`.
pub(super) fn remove_kept_turn_in(scopes_dir: &Path, kept: Kept) {
    let path = kept_turn_path(scopes_dir, kept);
    if let Err(error) = std::fs::remove_file(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %error, "could not remove the kept turn");
    }
}

#[cfg(test)]
mod tests {
    use super::HeldTurn;

    #[test]
    fn older_kept_turns_default_the_interruption_marker_to_false() {
        let old: HeldTurn = serde_json::from_value(serde_json::json!({
            "message_id": null,
            "messages": [],
        }))
        .unwrap();
        assert!(!old.interrupted_model);

        let interrupted: HeldTurn = serde_json::from_value(serde_json::json!({
            "message_id": null,
            "messages": [],
            "interrupted_model": true,
        }))
        .unwrap();
        assert!(interrupted.interrupted_model);
    }
}
