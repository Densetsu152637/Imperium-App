//! A session's events: the history, the stream subscribers hear, and the brokers of what a
//! turn waits on (permissions and questions).

use super::*;

/// Journals, records, and broadcasts events, attributing each to an agent.
#[derive(Debug)]
pub(crate) struct Emitter {
    pub(super) session_id: String,
    pub(super) journal: Mutex<Journal>,
    pub(super) history: History,
    pub(super) events: broadcast::Sender<AgentEvent>,
    pub(super) controls: Arc<Controls>,
    pub(super) agents: Arc<AgentStore>,
    /// Masks Imperium keys before an event is journaled, kept or sent.
    pub(super) mask: Mutex<KeyMask>,
}

/// Masks Imperium Cloud keys (`imk_live_…`, `imk_test_…`) in every event a session records, so a
/// key never reaches the journal (and so an export or a resumed session), the history or a
/// client, `permission_requested` included. A streamed reply can split a
/// key across two `text_delta`s (or `thinking_delta`s), so each agent's stream is passed through
/// a [`StreamRedactor`], which holds back a tail that could still grow into a key until the next
/// piece, or until another event of that agent ends the stream. A status change does not end
/// it: it can come between two pieces of one reply.
#[derive(Debug, Default)]
pub(super) struct KeyMask {
    pub(super) streams: HashMap<String, Streams>,
}

#[derive(Debug, Default)]
pub(super) struct Streams {
    pub(super) text: StreamRedactor,
    pub(super) thinking: StreamRedactor,
    pub(super) thinking_at: Option<u64>,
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
            event @ SessionEvent::StatusChanged { .. } => out.push(AgentEvent {
                agent_id: agent_id.clone(),
                event: masked(event),
            }),
            event => {
                streams.flush_text(&agent_id, &mut out);
                streams.flush_thinking(&agent_id, &mut out);
                out.push(AgentEvent {
                    agent_id: agent_id.clone(),
                    event: masked(event),
                });
            }
        }
        if !streams.text.is_holding() && !streams.thinking.is_holding() {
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

    /// How many events the session has recorded.
    pub(crate) fn event_count(&self) -> usize {
        self.history.lock().len()
    }

    /// Records and broadcasts an event, followed by a status change it causes.
    pub(crate) fn emit(&self, agent_id: &str, event: SessionEvent) {
        let event = AgentEvent {
            agent_id: agent_id.to_string(),
            event,
        };
        let changed = self.controls.observe(&event);
        self.record(event);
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
        if let Err(error) = lock(&self.journal).record(&event) {
            tracing::warn!(session = %self.session_id, %error, "could not write the session journal");
        }
        // Record and broadcast under the history lock so subscribe_with_history sees each
        // event exactly once. No subscribers is fine: the journal still has the event.
        let mut history = self.history.lock();
        // Under the history lock, so agent records follow events in journal order.
        self.agents.observe(&event);
        history.push(event.clone());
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
            | SessionEvent::QuestionsAsked { request_id, .. } => Some(*request_id),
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

/// The session's events so far, shared between its agents and its handles.
#[derive(Debug, Clone, Default)]
pub(super) struct History(Arc<Mutex<Vec<AgentEvent>>>);

impl History {
    pub(super) fn lock(&self) -> MutexGuard<'_, Vec<AgentEvent>> {
        lock(&self.0)
    }
}

/// Locks a mutex, recovering from poisoning: every value guarded here stays valid if a panic
/// interrupts its holder.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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
    pub(super) fn restart(&self, scopes_dir: &Path, conversation: &Path) -> Restart {
        let cut_off = self.cut_off_turn();
        let held = (cut_off == CutOff::Stopped)
            .then(|| read_kept_turn(scopes_dir, Kept::Held))
            .flatten();
        // The turn as its last round left it: to go on from when the restart cut it off as it
        // ran, and the newest conversation when it had ended and the restart came before the
        // conversation was saved. A stopped turn goes on from its held copy alone.
        // A turn that ended leaves its kept copy behind only when the restart came before it was
        // removed: the copy counts when it is newer than the conversation the turn's end saved.
        let running = match cut_off {
            CutOff::Stopped => None,
            CutOff::Running => read_kept_turn(scopes_dir, Kept::Running),
            CutOff::No => running_turn_is_newer(scopes_dir, conversation)
                .then(|| read_kept_turn(scopes_dir, Kept::Running))
                .flatten(),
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
            conversation: None,
            fallback: None,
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
    /// What the workflow gate knew; `None` in a file of an earlier version.
    #[serde(default)]
    pub(super) gate: Option<crate::agent::GateRecord>,
}

/// [`HeldTurn`] as it is written.
#[derive(serde::Serialize)]
struct KeptTurn<'a> {
    message_id: Option<String>,
    messages: Vec<crate::stored::MessageToStore<'a>>,
    gate: crate::agent::GateRecord,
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

/// Reads the root conversation a resumed session continues, before anything of the session
/// starts. A file that was cut short reads as its previous good copy, and `fallback` says so; the
/// damaged file is then set aside, never written over. With no good copy the error says why, and
/// nothing was changed: the session must not start on an empty conversation.
pub(super) fn read_conversation(
    path: &Path,
) -> std::io::Result<(Option<Vec<crate::stored::StoredMessage>>, Option<String>)> {
    use crate::durable::{Loaded, Source};
    let parse = |bytes: &[u8]| {
        serde_json::from_slice::<Vec<crate::stored::StoredMessage>>(bytes)
            .map_err(|error| error.to_string())
    };
    match crate::durable::load(path, parse) {
        Loaded::Missing => Ok((None, None)),
        Loaded::Good {
            value,
            source,
            damage,
        } => {
            if damage.is_some() {
                crate::durable::set_aside(path);
            }
            let fallback = match (source, damage) {
                // The file itself, or the whole replacement a crash kept from taking its place.
                (Source::Current, _) | (Source::Unfinished, None) => None,
                (_, Some(damage)) => Some(format!(
                    "The saved conversation could not be read ({damage}). An earlier good copy \
                     was loaded instead, so the last turn may be missing; the unreadable file \
                     was kept beside it."
                )),
                (Source::Previous, None) => Some(
                    "The saved conversation was missing. Its previous copy was loaded instead, \
                     so the last turn may be missing."
                        .into(),
                ),
            };
            Ok((Some(value), fallback))
        }
        Loaded::Damaged(damage) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "the saved conversation cannot be read and has no good copy ({damage}); the \
                 session was not started and the file was left as it is"
            ),
        )),
    }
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
        if let Err(error) = self.write_kept_turn(Kept::Held, messages, parts, gate, None) {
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
    ) {
        let last = {
            let keeping = lock(&self.turn_keeping);
            if !keeping.on {
                return;
            }
            keeping.last
        };
        match self.write_kept_turn(Kept::Running, messages, parts, gate, last) {
            Ok(written) => lock(&self.turn_keeping).last = Some(written),
            Err(error) => {
                let path = kept_turn_path(&self.scopes_dir, Kept::Running);
                tracing::warn!(path = %path.display(), %error, "could not keep the running turn");
                // An older copy would run again what the turn did since.
                self.drop_running_turn();
            }
        }
    }

    /// Removes the kept running turn; the next round writes it afresh.
    pub(crate) fn drop_running_turn(&self) {
        lock(&self.turn_keeping).last = None;
        self.remove_kept_turn(Kept::Running);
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
        unless: Option<u64>,
    ) -> std::io::Result<u64> {
        use std::hash::{Hash, Hasher};
        let turn = KeptTurn {
            message_id: self.controls.turn_message(),
            messages: crate::stored::store(messages, parts),
            gate,
        };
        let bytes = serde_json::to_vec(&turn)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut hasher);
        let hash = hasher.finish();
        if unless == Some(hash) {
            return Ok(hash);
        }
        std::fs::create_dir_all(agents_dir(&self.scopes_dir))?;
        crate::durable::replace(&kept_turn_path(&self.scopes_dir, kept), &bytes, false)?;
        Ok(hash)
    }

    fn remove_kept_turn(&self, kept: Kept) {
        let path = kept_turn_path(&self.scopes_dir, kept);
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %error, "could not remove the kept turn");
        }
    }
}
