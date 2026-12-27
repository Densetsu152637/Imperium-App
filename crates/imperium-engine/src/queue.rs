//! Messages waiting for an agent while it is busy. Queued messages become the agent's next
//! turns, in order; steering messages join its running turn at the next safe point (after a
//! model response and its tool calls, before the next model call). Every change is journalled
//! as `queue_changed`, so a resumed session restores the root agent's queue, except a message
//! that may only run under a permission limit the daemon held for it ([`turn_capped_id`]).
//!
//! A queued message can be turned into steering in place ([`Inboxes::steer`]): one lock covers
//! the change, so the message is never both waiting as a turn and delivered as steering, and it
//! is never lost. If the turn ends before its next safe point, the steering message runs as the
//! next turn, ahead of the other queued messages, whose order is kept.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use imperium_protocol::session::{
    AgentEvent, Attachment, QueuedMessage, ROOT_AGENT, SessionEvent, StopCause, TurnPriority,
};

use tokio::sync::watch;

use crate::breakdown::PART_SEPARATOR;
use crate::session::{Emitter, lock};

#[cfg(test)]
mod wording {
    use super::QueueError;

    #[test]
    fn an_unknown_agent_is_reported_with_the_shared_wording() {
        let text = QueueError::UnknownAgent("t1".into()).to_string();
        assert_eq!(
            text,
            format!(
                "{} \"t1\" in this session",
                imperium_protocol::errors::NO_RUNNING_AGENT
            )
        );
    }
}

/// Why a message could not be queued, edited, or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    Closed,
    UnknownAgent(String),
    UnknownMessage(String),
    Empty,
    Steering(String),
    /// The message was taken off the queue and its turn is starting.
    Starting(String),
}

// By hand, not derived: the unknown-agent wording is shared with clients that match on it
// (`imperium_protocol::errors::NO_RUNNING_AGENT`), and an attribute cannot name a constant.
impl std::fmt::Display for QueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueError::Closed => write!(f, "the session has stopped"),
            QueueError::UnknownAgent(id) => write!(
                f,
                "{} {id:?} in this session",
                imperium_protocol::errors::NO_RUNNING_AGENT
            ),
            QueueError::UnknownMessage(id) => write!(
                f,
                "no queued message {id:?}; it may have been delivered already"
            ),
            QueueError::Empty => write!(f, "the message is empty"),
            QueueError::Starting(id) => write!(
                f,
                "the turn of message {id:?} is starting; it can still be removed"
            ),
            QueueError::Steering(id) => write!(
                f,
                "message {id:?} is steering the running turn and can no longer be edited"
            ),
        }
    }
}

impl std::error::Error for QueueError {}

/// Host-owned durable storage of the root agent's waiting messages. The engine still delivers
/// them; the store is what a restart restores them from.
pub trait QueueStore: Send + Sync + std::fmt::Debug {
    /// The messages to restore the queue with, given those the journal holds.
    fn restore(&self, journalled: Vec<QueuedMessage>) -> Vec<QueuedMessage>;
    /// The queue as it now is. On disk before this returns.
    fn keep(&self, queued: &[QueuedMessage]);
}

/// One agent's waiting messages.
#[derive(Debug)]
pub(crate) struct Inbox {
    agent_id: String,
    emitter: Arc<Emitter>,
    /// The root agent's durable store, when the host keeps one.
    store: Option<Arc<dyn QueueStore>>,
    state: Mutex<InboxState>,
    /// Counts steering messages as they arrive, so a waiting agent wakes for one (the root
    /// in `await_tasks`) and running subagents pause for one sent to the root.
    steering: watch::Sender<u64>,
}

#[derive(Debug, Default)]
struct InboxState {
    messages: VecDeque<QueuedMessage>,
    /// The agent finished for good (a subagent that reported); nothing more is accepted.
    closed: bool,
    /// The root's message a turn is being made for, until that turn is journalled, and whether
    /// it came off the queue. It stays in what a restart restores the queue from.
    taking: Option<(QueuedMessage, bool)>,
    /// The user removed the message being taken: its turn must not run.
    withdrawn: bool,
}

impl InboxState {
    /// The queue as clients know it.
    fn announced(&self) -> impl Iterator<Item = &QueuedMessage> {
        let popped = self.taking.iter();
        popped
            .filter(|(_, queued)| *queued && !self.withdrawn)
            .map(|(message, _)| message)
            .chain(&self.messages)
    }

    fn is_taking(&self, id: &str) -> bool {
        !self.withdrawn
            && self
                .taking
                .as_ref()
                .is_some_and(|(message, queued)| *queued && message.id == id)
    }
}

impl Inbox {
    /// Adds a message to the end of the queue. Events are emitted under the queue's lock, so
    /// the journal sees every change in order.
    fn push(&self, message: QueuedMessage) -> Result<(), QueueError> {
        let mut state = lock(&self.state);
        if state.closed {
            return Err(QueueError::UnknownAgent(self.agent_id.clone()));
        }
        if merge(&mut state.messages, &message) {
            self.changed(&state);
            return Ok(());
        }
        self.emit(SessionEvent::MessageQueued {
            id: message.id.clone(),
            text: message.text.clone(),
            steer: message.steer,
        });
        let steer = message.steer;
        state.messages.push_back(message);
        self.changed(&state);
        if steer {
            self.signal_steering();
        }
        Ok(())
    }

    /// Puts a popped message back before the others: it could not be taken yet.
    pub(crate) fn push_front(&self, message: QueuedMessage) {
        let mut state = lock(&self.state);
        state.taking = None;
        state.messages.push_front(message);
        self.changed(&state);
    }

    /// [`pop`](Self::pop) for the root's next turn. Until [`taken`](Self::taken) the message is
    /// still announced and stored as queued, so a restart before its turn does not lose it.
    pub(crate) fn pop_for_turn(&self) -> Option<QueuedMessage> {
        let mut state = lock(&self.state);
        let message = take_next(&mut state.messages)?;
        state.taking = Some((message.clone(), true));
        Some(message)
    }

    /// Stores a message that goes to its turn without having been queued, until
    /// [`taken`](Self::taken). Only a durable store needs it: the queue announced is as it was.
    pub(crate) fn hold(&self, message: &QueuedMessage) {
        let mut state = lock(&self.state);
        state.taking = Some((message.clone(), false));
        self.keep(&state);
    }

    /// The held message's turn has to wait (a lane, a hook, a model): without a durable store
    /// the journal is what a restart restores it from, so it is announced as queued.
    pub(crate) fn announce_held(&self) {
        if self.store.is_some() {
            return;
        }
        let mut state = lock(&self.state);
        match &mut state.taking {
            Some((_, queued @ false)) => *queued = true,
            _ => return,
        }
        self.changed(&state);
    }

    /// The held message's turn starts, or it is given up: it leaves the queue for good.
    /// Returns whether the user removed it meanwhile, so no turn may run for it.
    pub(crate) fn taken(&self) -> bool {
        let mut state = lock(&self.state);
        match state.taking.take() {
            Some((_, true)) => self.changed(&state),
            Some((_, false)) => self.keep(&state),
            None => {}
        }
        std::mem::take(&mut state.withdrawn)
    }

    /// Takes the next message to run as a turn: a steering message that missed the turn it
    /// was meant for comes first, then the oldest; the others keep their order.
    pub(crate) fn pop(&self) -> Option<QueuedMessage> {
        let mut state = lock(&self.state);
        let message = take_next(&mut state.messages)?;
        self.changed(&state);
        Some(message)
    }

    /// Like [`pop`](Self::pop), but when nothing waits the inbox closes, so a message cannot
    /// slip in after the agent's last look.
    pub(crate) fn pop_or_close(&self) -> Option<QueuedMessage> {
        let mut state = lock(&self.state);
        match take_next(&mut state.messages) {
            Some(message) => {
                self.changed(&state);
                Some(message)
            }
            None => {
                state.closed = true;
                None
            }
        }
    }

    /// Closes the inbox and takes whatever still waits in it (a subagent that paused).
    pub(crate) fn close_and_drain(&self) -> Vec<QueuedMessage> {
        let mut state = lock(&self.state);
        state.closed = true;
        if state.messages.is_empty() {
            return Vec::new();
        }
        let messages = state.messages.drain(..).collect();
        self.changed(&state);
        messages
    }

    /// Takes every steering message, in order, for the running turn. The agent announces
    /// each with `steered` once it has added them to its conversation.
    pub(crate) fn take_steering(&self) -> Vec<QueuedMessage> {
        let mut state = lock(&self.state);
        if !state.messages.iter().any(|message| message.steer) {
            return Vec::new();
        }
        let (steering, rest) = state
            .messages
            .drain(..)
            .partition::<Vec<_>, _>(|message| message.steer);
        state.messages = rest.into();
        self.changed(&state);
        steering
    }

    /// Turns a queued message into steering, in place. Steering one that already steers
    /// changes nothing.
    fn steer(&self, id: &str) -> Result<(), QueueError> {
        let mut state = lock(&self.state);
        if state.is_taking(id) {
            return Err(QueueError::Starting(id.to_string()));
        }
        let message = state
            .messages
            .iter_mut()
            .find(|message| message.id == id)
            .ok_or_else(|| QueueError::UnknownMessage(id.to_string()))?;
        if message.steer {
            return Ok(());
        }
        message.steer = true;
        self.changed(&state);
        self.signal_steering();
        Ok(())
    }

    /// Follows steering messages as they arrive: the value changes with each one.
    pub(crate) fn steering_signal(&self) -> watch::Receiver<u64> {
        self.steering.subscribe()
    }

    fn signal_steering(&self) {
        self.steering.send_modify(|count| *count += 1);
    }

    pub(crate) fn has_steering(&self) -> bool {
        lock(&self.state)
            .messages
            .iter()
            .any(|message| message.steer)
    }

    /// What waits for a turn: a message taken off the queue counts until its turn starts.
    pub(crate) fn list(&self) -> Vec<QueuedMessage> {
        let state = lock(&self.state);
        state.announced().cloned().collect()
    }

    /// Whether a message other than the one being taken is a user's.
    pub(crate) fn user_waits(&self) -> bool {
        let state = lock(&self.state);
        state
            .messages
            .iter()
            .any(|message| message.priority.is_user())
    }

    fn edit(&self, id: &str, text: String) -> Result<(), QueueError> {
        let mut state = lock(&self.state);
        if state.is_taking(id) {
            return Err(QueueError::Starting(id.to_string()));
        }
        let message = state
            .messages
            .iter_mut()
            .find(|message| message.id == id)
            .ok_or_else(|| QueueError::UnknownMessage(id.to_string()))?;
        if message.steer {
            return Err(QueueError::Steering(id.to_string()));
        }
        message.text = text;
        self.changed(&state);
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<(), QueueError> {
        let mut state = lock(&self.state);
        if state.is_taking(id) {
            state.withdrawn = true;
            self.changed(&state);
            // Under the lock, so `taken` cannot run between the mark and the cancel. Nobody
            // waits for the answer.
            let (reply, _) = tokio::sync::oneshot::channel();
            self.emitter.controls.ask_cancel(StopCause::User, reply);
            return Ok(());
        }
        let index = state
            .messages
            .iter()
            .position(|message| message.id == id)
            .ok_or_else(|| QueueError::UnknownMessage(id.to_string()))?;
        state.messages.remove(index);
        self.changed(&state);
        Ok(())
    }

    /// Emits the event and lets the session's status see it: a resume asks whether messages wait.
    fn emit(&self, event: SessionEvent) {
        self.emitter.emit(&self.agent_id, event);
    }

    fn changed(&self, state: &InboxState) {
        self.keep(state);
        let messages = state.announced().cloned().collect();
        self.emit(SessionEvent::QueueChanged { messages });
    }

    fn keep(&self, state: &InboxState) {
        if let Some(store) = &self.store {
            let held = state.taking.iter().filter(|_| !state.withdrawn);
            let held = held.map(|(message, _)| message);
            let messages: Vec<QueuedMessage> = held.chain(&state.messages).cloned().collect();
            store.keep(&messages);
        }
    }
}

/// Every agent's inbox in a session, shared by the session's handle and its agents.
#[derive(Debug)]
pub(crate) struct Inboxes {
    emitter: Arc<Emitter>,
    next_id: AtomicU64,
    /// A restored queue held a message whose permission limit ended with the daemon; it was
    /// left out, and [`Inboxes::announce_dropped`] has not said so yet.
    dropped: AtomicBool,
    /// The store's messages differ from the journal's: the journal is told at the start.
    resync: AtomicBool,
    store: Option<Arc<dyn QueueStore>>,
    agents: Mutex<HashMap<String, Arc<Inbox>>>,
}

impl Inboxes {
    /// The inboxes for a session, with the root agent's queue as `history` left it. A message
    /// that may only run under a permission limit is left out: nothing holds the limit now.
    pub(crate) fn new(
        emitter: Arc<Emitter>,
        history: &[AgentEvent],
        store: Option<Arc<dyn QueueStore>>,
    ) -> Self {
        let mut last_id = 0;
        let mut root_queue = None;
        for event in history {
            match &event.event {
                SessionEvent::MessageQueued { id, .. } => {
                    last_id = last_id.max(id_number(id));
                }
                SessionEvent::QueueChanged { messages } if event.agent_id == ROOT_AGENT => {
                    root_queue = Some(messages.clone());
                }
                _ => {}
            }
        }
        let journalled: Vec<QueuedMessage> = root_queue.unwrap_or_default();
        let capped = journalled.iter().any(|message| is_turn_capped(&message.id));
        let restored = match &store {
            Some(store) => store.restore(journalled.clone()),
            None => journalled.clone(),
        };
        // A journal that was lost does not let new ids repeat the stored ones.
        for message in &restored {
            last_id = last_id.max(id_number(&message.id));
        }
        let mut root_queue: VecDeque<QueuedMessage> = restored.into();
        root_queue.retain(|message| !is_turn_capped(&message.id));
        let resync = store.is_some() && !root_queue.iter().eq(journalled.iter());
        let inboxes = Inboxes {
            emitter,
            next_id: AtomicU64::new(last_id),
            dropped: AtomicBool::new(capped),
            resync: AtomicBool::new(resync),
            store,
            agents: Mutex::new(HashMap::new()),
        };
        let root = inboxes.open(ROOT_AGENT);
        lock(&root.state).messages = root_queue;
        inboxes
    }

    /// Journals the queue without the messages [`Inboxes::new`] left out, and tells the user.
    /// Does nothing when there were none.
    pub(crate) fn announce_dropped(&self) {
        let dropped = self.dropped.swap(false, Ordering::SeqCst);
        if !self.resync.swap(false, Ordering::SeqCst) && !dropped {
            return;
        }
        let root = self.open(ROOT_AGENT);
        root.changed(&lock(&root.state));
        if !dropped {
            return;
        }
        root.emit(SessionEvent::Notice {
            message: "A review wake was still waiting when the daemon stopped. It was removed \
                      from the queue, because its permission limit ended with the daemon. Ask \
                      for the review comments to be handled if they still need work."
                .into(),
        });
    }

    /// A fresh message id, `q1`, `q2`, ...
    pub(crate) fn next_id(&self) -> String {
        format!("q{}", self.next_id.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// The agent's inbox, created when it has none.
    pub(crate) fn open(&self, agent_id: &str) -> Arc<Inbox> {
        Arc::clone(
            lock(&self.agents)
                .entry(agent_id.to_string())
                .or_insert_with(|| {
                    Arc::new(Inbox {
                        agent_id: agent_id.to_string(),
                        emitter: Arc::clone(&self.emitter),
                        store: self.store.clone().filter(|_| agent_id == ROOT_AGENT),
                        state: Mutex::default(),
                        steering: watch::Sender::new(0),
                    })
                }),
        )
    }

    /// Forgets an agent that finished for good.
    pub(crate) fn close(&self, agent_id: &str) {
        lock(&self.agents).remove(agent_id);
    }

    fn get(&self, agent_id: &str) -> Result<Arc<Inbox>, QueueError> {
        lock(&self.agents)
            .get(agent_id)
            .cloned()
            .ok_or_else(|| QueueError::UnknownAgent(agent_id.to_string()))
    }

    /// Queues `text` (and its attachments) for a running subagent, or as steering for its
    /// running turn.
    pub(crate) fn send(
        &self,
        agent_id: &str,
        id: String,
        text: String,
        steer: bool,
        attachments: Vec<Attachment>,
    ) -> Result<QueuedMessage, QueueError> {
        if text.trim().is_empty() && attachments.is_empty() {
            return Err(QueueError::Empty);
        }
        // A subagent's message is never expanded as a slash command.
        let message = QueuedMessage {
            id,
            text,
            steer,
            attachments,
            user_typed: false,
            priority: Default::default(),
            sender: Default::default(),
            count: Default::default(),
        };
        self.get(agent_id)?.push(message.clone())?;
        // A message the user sends to a subagent raises the running turn.
        self.emitter.controls.set_turn_priority(TurnPriority::User);
        Ok(message)
    }

    /// Adds a message to the root agent's queue (it is busy).
    pub(crate) fn queue_for_root(&self, message: QueuedMessage) {
        // A user waiting behind an unattended turn makes that turn the user's.
        if message.priority.is_user() {
            self.emitter.controls.set_turn_priority(TurnPriority::User);
        }
        // Held across the push, so a sender never sees the message in neither place.
        let mut in_transit = self.emitter.controls.in_transit();
        if in_transit.remove(&message.id) == Some(true) {
            return;
        }
        // The root's inbox never closes.
        let _ = self.open(ROOT_AGENT).push(message);
    }

    pub(crate) fn list(&self, agent_id: &str) -> Result<Vec<QueuedMessage>, QueueError> {
        Ok(self.get(agent_id)?.list())
    }

    pub(crate) fn edit(&self, agent_id: &str, id: &str, text: String) -> Result<(), QueueError> {
        if text.trim().is_empty() {
            return Err(QueueError::Empty);
        }
        self.get(agent_id)?.edit(id, text)
    }

    pub(crate) fn remove(&self, agent_id: &str, id: &str) -> Result<(), QueueError> {
        self.get(agent_id)?.remove(id)
    }

    pub(crate) fn steer(&self, agent_id: &str, id: &str) -> Result<(), QueueError> {
        self.get(agent_id)?.steer(id)
    }
}

/// The first steering message, else the oldest; the rest keep their order.
fn take_next(messages: &mut VecDeque<QueuedMessage>) -> Option<QueuedMessage> {
    let index = messages
        .iter()
        .position(|message| message.steer)
        .unwrap_or(0);
    messages.remove(index)
}

/// What the id of a message starts with that may only run while the daemon limits the session's
/// permissions for it.
const TURN_CAPPED: &str = "capped-";

/// The id, made from a reserved one (`Session::reserve_message_id`), for a message that may only
/// run while the sender holds a permission limit on the session. The limit lives in the daemon's
/// memory; the id is journalled with the message, so a restart that ends the limit also removes
/// the message instead of running it without.
pub fn turn_capped_id(reserved: &str) -> String {
    format!("{TURN_CAPPED}{reserved}")
}

/// What the id of a message starts with that the daemon sent on its own (a review, a report).
const TURN_DAEMON: &str = "daemon-";

/// A message id, from `reserved`, for a message the daemon wrote rather than a person. It is
/// journalled with the message, so a restart does not turn it into a typed one.
pub fn daemon_turn_id(reserved: &str) -> String {
    format!("{TURN_DAEMON}{reserved}")
}

/// Whether the message with this id was sent by the daemon (or runs capped), not typed.
pub fn is_daemon_turn(id: &str) -> bool {
    id.starts_with(TURN_DAEMON) || is_turn_capped(id)
}

/// Whether `id` was made by [`turn_capped_id`].
pub(crate) fn is_turn_capped(id: &str) -> bool {
    id.starts_with(TURN_CAPPED)
}

/// Folds `message` into a waiting one of the same sender and the same restrictions: the newest
/// text, with the number of times it was sent. Steering, capped and attached messages are never
/// merged.
fn merge(waiting: &mut VecDeque<QueuedMessage>, message: &QueuedMessage) -> bool {
    let plain = |m: &QueuedMessage| !m.steer && !is_turn_capped(&m.id) && m.attachments.is_empty();
    if message.sender.is_none() || !plain(message) {
        return false;
    }
    let Some(found) = waiting.iter_mut().find(|m| {
        plain(m)
            && m.sender == message.sender
            && m.priority == message.priority
            && m.user_typed == message.user_typed
    }) else {
        return false;
    };
    found.count = found.count.max(1).saturating_add(message.count.max(1));
    found.text = format!("{} (fired {} times)", message.text, found.count);
    true
}

#[cfg(test)]
mod merging {
    use super::*;

    fn from(id: &str, sender: &str, text: &str) -> QueuedMessage {
        QueuedMessage {
            id: id.into(),
            text: text.into(),
            steer: false,
            attachments: Vec::new(),
            user_typed: false,
            priority: Default::default(),
            sender: Some(sender.into()),
            count: 0,
        }
    }

    #[test]
    fn fifty_messages_of_one_sender_wait_as_one_and_others_stay_apart() {
        let mut waiting = VecDeque::from([from("q1", "schedule:a", "run 1")]);
        for n in 2..=50 {
            assert!(merge(
                &mut waiting,
                &from("q9", "schedule:a", &format!("run {n}"))
            ));
        }
        assert!(!merge(&mut waiting, &from("q9", "schedule:b", "other")));
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].id, "q1");
        assert_eq!(waiting[0].text, "run 50 (fired 50 times)");
        // What an older journal holds has no sender and is never merged.
        let old: QueuedMessage =
            serde_json::from_str(r#"{"id":"q2","text":"t","steer":false}"#).unwrap();
        assert!(!merge(&mut waiting, &old));
    }
}

/// The number in a message id such as `q12`; 0 for anything else.
fn id_number(id: &str) -> u64 {
    id.strip_prefix(TURN_DAEMON)
        .unwrap_or(id)
        .strip_prefix('q')
        .and_then(|number| number.parse().ok())
        .unwrap_or(0)
}

/// What the model reads for a steering message: marked, so it knows the message arrived while
/// it was working and the turn goes on.
pub(crate) fn steering_text(text: &str) -> String {
    format!(
        "{STEERING_OPEN}
A message sent while you were working on this turn. Take it into account and carry on from where you are; nothing was cancelled.

{text}
</steering>"
    )
}

const STEERING_OPEN: &str = "<steering>";

/// What a steering message is followed by when subagents stopped for it: the engine's own words,
/// a part of their own in the message.
pub(crate) const STOPPED_STATUS: &str = "The subagents you were running stopped for this message:";

/// Whether `message` is a report about a finished background command
/// (`<background-notice>`), added by the harness and not a turn of the user's.
pub(crate) fn is_background_notice(message: &imperium_api::ChatMessage) -> bool {
    matches!(
        message,
        imperium_api::ChatMessage::User { content, .. }
            if content.starts_with("<background-notice>")
    )
}

/// Whether `message` is a steering message added mid-turn (see [`steering_text`]); attachment
/// text may come before the wrapper.
pub(crate) fn is_steering_message(message: &imperium_api::ChatMessage) -> bool {
    matches!(
        message,
        imperium_api::ChatMessage::User { content, .. }
            if content.starts_with(STEERING_OPEN)
                || content.contains(&format!("{PART_SEPARATOR}{STEERING_OPEN}"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str, steer: bool) -> QueuedMessage {
        QueuedMessage {
            id: format!("q-{text}"),
            text: text.into(),
            steer,
            attachments: Vec::new(),
            user_typed: false,
            priority: Default::default(),
            sender: Default::default(),
            count: Default::default(),
        }
    }

    #[test]
    fn a_message_the_daemon_sent_is_told_from_a_typed_one() {
        assert!(is_daemon_turn(&daemon_turn_id("q3")));
        assert!(is_daemon_turn(&turn_capped_id("q4")));
        assert!(!is_daemon_turn("q5"));
        assert_eq!(id_number(&daemon_turn_id("q3")), 3);
    }

    #[test]
    fn steering_text_wraps_the_message_with_its_exact_wording() {
        assert_eq!(
            steering_text("use tabs"),
            "<steering>\nA message sent while you were working on this turn. Take it into account \
             and carry on from where you are; nothing was cancelled.\n\nuse tabs\n</steering>"
        );
    }

    #[test]
    fn a_steering_message_that_missed_its_turn_runs_next_and_the_rest_keep_their_order() {
        let mut messages: VecDeque<QueuedMessage> = [
            message("a", false),
            message("b", false),
            message("c", true),
            message("d", false),
        ]
        .into();
        let order: Vec<String> = std::iter::from_fn(|| take_next(&mut messages))
            .map(|message| message.text)
            .collect();
        assert_eq!(order, ["c", "a", "b", "d"]);
    }
}
