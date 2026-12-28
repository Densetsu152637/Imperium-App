//! Conversations a Ratio program owns through handles: the session's main conversation, ones a
//! frame makes (`context.new`, `fork`, `fork_at`) and each frame's own (`context: fresh` and
//! `fork`). The engine owns them, so the invariants hold whoever writes:
//!
//! - **One writer.** Only the frame that made a conversation appends to it, rolls it back or
//!   runs a model on it; the main conversation belongs to the entry that is running the turn.
//! - **A chained digest.** Each message has a digest of its role, text and labels, chained to
//!   the one before it: `d(k) = H(d(k-1), H(message k))`. The head after every message is kept,
//!   so the head is O(1) to read and a rollback truncates instead of recomputing.
//! - **Labels.** A conversation is labelled while it holds a labelled message, and every reply
//!   produced after one is labelled too ([`Conversations::append_reply`]), so removing messages
//!   never unlabels what depends on a secret.
//! - **Pins.** A pin names messages of one conversation (no compaction reads pins yet)
//!   ([`Conversations::pins`]). It lasts as long as the conversation's handle: for the turn. A
//!   rollback ends a pin at the mark, or removes it; a copy of a conversation has none.
//! - **Marks.** A mark is a length; a rollback never goes past the start of the turn on the
//!   main conversation (earlier turns are the journal's record).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, PoisonError};

use ::ratio::frame::Context;
use ::ratio::host::{ConvId, Digest, HostError};
use ::ratio::{Labels, Value};

use imperium_api::ChatMessage;

use crate::breakdown::{Category, PART_SEPARATOR, Spans};

/// The handle `context.main()` answers: the agent's main conversation.
pub const MAIN_CONVERSATION: i64 = 1;

/// A tool call a model made in an assistant message: its id, the tool and the arguments as JSON
/// text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// One message of a conversation. An assistant message may carry the tool calls its model made
/// (`calls`); a `tool` message answers one of them (`answers`, the call's id); a user message may
/// carry `images` (`data:` URLs) beside its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvMessage {
    pub role: &'static str,
    pub text: String,
    pub images: Vec<String>,
    pub labels: Labels,
    pub calls: Vec<ConvCall>,
    pub answers: Option<String>,
}

impl ConvMessage {
    pub fn new(role: &'static str, text: impl Into<String>, labels: Labels) -> ConvMessage {
        ConvMessage {
            role,
            text: text.into(),
            images: Vec::new(),
            labels,
            calls: Vec::new(),
            answers: None,
        }
    }

    /// The message with `images` (`data:` URLs) beside its text.
    #[must_use]
    pub fn with_images(self, images: Vec<String>) -> ConvMessage {
        ConvMessage { images, ..self }
    }

    /// A `tool` message: the result of the call `id`.
    pub fn result(id: &str, text: impl Into<String>, labels: Labels) -> ConvMessage {
        ConvMessage {
            answers: Some(id.to_owned()),
            ..ConvMessage::new("tool", text, labels)
        }
    }
}

/// The digest of one message, with its labels, its images, its calls and the call it answers.
/// Only a message with images, calls or an answer adds to the text digested, so a plain message's
/// digest is unchanged.
fn message_digest(m: &ConvMessage) -> Digest {
    let mut text = format!("{}\n{:08x}\n{}", m.role, m.labels.bits(), m.text);
    for image in &m.images {
        let digest = ::ratio::tape::value_digest(&Value::text(image));
        text.push_str(&format!("\n\u{1f}image {}", digest.hex()));
    }
    for c in &m.calls {
        // Lengths first, so no id, name or arguments can pass for another split.
        text.push_str(&format!(
            "\n\u{1f}call {}:{}:{}:{}{}{}",
            c.id.len(),
            c.name.len(),
            c.arguments.len(),
            c.id,
            c.name,
            c.arguments
        ));
    }
    if let Some(id) = &m.answers {
        text.push_str(&format!("\n\u{1f}answers {}:{id}", id.len()));
    }
    ::ratio::tape::value_digest(&Value::text(&text))
}

/// The calls models made in `messages` that no later `tool` message answers, in order.
fn pending_in(messages: &[ConvMessage]) -> Vec<ConvCall> {
    let mut pending: Vec<ConvCall> = Vec::new();
    for m in messages {
        if let Some(id) = &m.answers {
            pending.retain(|c| &c.id != id);
        }
        pending.extend(m.calls.iter().cloned());
    }
    pending
}

fn link(prev: &Digest, message: &Digest) -> Digest {
    ::ratio::tape::value_digest(&Value::text(&format!("{}{}", prev.hex(), message.hex())))
}

/// The chained digest of `messages`, computed in full (the head [`Conversations`] keeps must
/// equal this after any sequence of appends and rollbacks).
pub fn chain(messages: &[ConvMessage]) -> Digest {
    messages
        .iter()
        .fold(Digest([0; 32]), |prev, m| link(&prev, &message_digest(m)))
}

/// Messages of a conversation marked with `context.pin`. The pin is recorded and listed; fitting a
/// request and compacting do not read it yet, so it does not keep a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pinned {
    /// The pin's handle.
    pub id: i64,
    /// The messages, by index.
    pub messages: std::ops::Range<usize>,
    /// Why, in the program's words.
    pub reason: String,
    /// Their size, estimated.
    pub tokens: u64,
}

fn tokens_of(messages: &[ConvMessage]) -> u64 {
    messages
        .iter()
        .map(|m| {
            let calls: u64 = m
                .calls
                .iter()
                .map(|c| super::estimate_tokens(&c.name) + super::estimate_tokens(&c.arguments))
                .sum();
            super::estimate_tokens(&m.text) + calls
        })
        .sum()
}

struct Conversation {
    /// The frame that made it; `None` for the main conversation.
    owner: Option<String>,
    system: String,
    system_spans: Spans,
    messages: Vec<ConvMessage>,
    /// Prompt categories supplied by the engine, indexed into `messages`.
    spans: HashMap<usize, Spans>,
    /// `heads[k]` is the digest after message `k`.
    heads: Vec<Digest>,
    /// `labels[k]` is the union of the labels of messages `0..=k`.
    labels: Vec<Labels>,
    /// The length a rollback may not go below (the main conversation's start of turn).
    floor: usize,
    /// In the order they were made.
    pins: Vec<Pinned>,
    /// Whether it may hold something else than on the tape a replay answers from
    /// ([`Conversations::depart`]).
    departed: bool,
}

impl Conversation {
    fn new(owner: Option<String>, system: String) -> Conversation {
        Conversation {
            owner,
            system,
            system_spans: Vec::new(),
            messages: Vec::new(),
            spans: HashMap::new(),
            heads: Vec::new(),
            labels: Vec::new(),
            floor: 0,
            pins: Vec::new(),
            departed: false,
        }
    }

    fn push(&mut self, message: ConvMessage) {
        let prev = self.heads.last().copied().unwrap_or(Digest([0; 32]));
        let seen = self.labels.last().copied().unwrap_or(Labels::NONE);
        self.heads.push(link(&prev, &message_digest(&message)));
        self.labels.push(seen | message.labels);
        self.messages.push(message);
    }

    fn truncate(&mut self, len: usize) {
        self.messages.truncate(len);
        self.spans.retain(|index, _| *index < len);
        self.heads.truncate(len);
        self.labels.truncate(len);
        self.pins.retain_mut(|pin| {
            pin.messages.end = pin.messages.end.min(len);
            if pin.messages.is_empty() {
                return false;
            }
            pin.tokens = tokens_of(&self.messages[pin.messages.clone()]);
            true
        });
    }

    fn labels(&self) -> Labels {
        self.labels.last().copied().unwrap_or(Labels::NONE)
    }

    fn copy_for(&self, owner: &str, upto: usize) -> Conversation {
        let mut copy = Conversation::new(Some(owner.to_owned()), self.system.clone());
        copy.system_spans.clone_from(&self.system_spans);
        copy.departed = self.departed;
        for m in &self.messages[..upto] {
            copy.push(m.clone());
        }
        copy.spans = self
            .spans
            .iter()
            .filter(|(index, _)| **index < upto)
            .map(|(&index, spans)| (index, spans.clone()))
            .collect();
        copy
    }

    fn view(&self) -> ConvView {
        ConvView {
            system: self.system.clone(),
            messages: self.messages.clone(),
            labels: self.labels(),
        }
    }
}

/// What a frame's `context.current()` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Anchor {
    /// The main conversation (an entry with `context: main`, or a block under one).
    Main,
    /// No conversation (`context: none`).
    None,
    /// The conversation of the frame that owns it (`fresh` or `fork`), made on first use.
    Own,
}

impl Anchor {
    fn of(context: Context) -> Anchor {
        match context {
            Context::Main => Anchor::Main,
            Context::None => Anchor::None,
            Context::Fresh | Context::Fork => Anchor::Own,
        }
    }
}

/// A frame's place among the conversations: the frame that owns what it writes (a block's
/// nearest non-block ancestor) and what its `context.current()` is.
#[derive(Clone, Debug)]
struct FrameConv {
    owner: String,
    current: Anchor,
}

#[derive(Default)]
struct Table {
    next: i64,
    /// The last pin's handle: pins of every conversation are numbered together, so a handle
    /// names one pin only.
    last_pin: i64,
    convs: BTreeMap<i64, Conversation>,
    /// A frame's own conversation (`context: fresh` or `fork`), by the owning frame's path.
    current: HashMap<String, i64>,
    /// Each open frame's place, by path (a frame not here, the session's own, owns itself).
    frames: HashMap<String, FrameConv>,
}

impl Table {
    fn place(&self, frame: &str, context: Context) -> FrameConv {
        self.frames
            .get(frame)
            .cloned()
            .unwrap_or_else(|| FrameConv {
                owner: frame.to_owned(),
                current: Anchor::of(context),
            })
    }

    /// The conversation `owner` owns as its own, made empty on first use.
    fn own(&mut self, owner: &str) -> i64 {
        if let Some(id) = self.current.get(owner) {
            return *id;
        }
        let id = self.next;
        self.next += 1;
        self.convs
            .insert(id, Conversation::new(Some(owner.to_owned()), String::new()));
        self.current.insert(owner.to_owned(), id);
        id
    }
}

/// What a request on a conversation sends: its system prompt and messages, and the labels it
/// holds.
#[derive(Clone, Debug)]
pub struct ConvView {
    pub system: String,
    pub messages: Vec<ConvMessage>,
    pub labels: Labels,
}

/// A conversation as a request on it starts from.
pub(super) struct Snapshot {
    pub(super) view: ConvView,
    /// Categories by place in the request: the system message is 0, also when it is empty.
    pub(super) spans: HashMap<usize, Spans>,
    /// The digest after each message.
    pub(super) heads: Vec<Digest>,
}

/// The session's conversations.
pub struct Conversations {
    inner: Mutex<Table>,
}

fn not_found(id: i64) -> HostError {
    HostError::NotFound {
        message: format!("no conversation {id}"),
    }
}

fn invalid(message: impl Into<String>) -> HostError {
    HostError::Invalid {
        message: message.into(),
    }
}

impl Conversations {
    /// The session's, with an empty main conversation holding `system`.
    pub fn new(system: String) -> Conversations {
        Self::new_with_system_spans(system, Vec::new())
    }

    pub(super) fn new_with_system_spans(system: String, system_spans: Spans) -> Conversations {
        let mut table = Table {
            next: MAIN_CONVERSATION + 1,
            ..Table::default()
        };
        let mut main = Conversation::new(None, system);
        main.system_spans = system_spans;
        table.convs.insert(MAIN_CONVERSATION, main);
        Conversations {
            inner: Mutex::new(table),
        }
    }

    fn table(&self) -> std::sync::MutexGuard<'_, Table> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The handle of the main conversation.
    pub fn main(&self) -> ConvId {
        ConvId(MAIN_CONVERSATION as u64)
    }

    /// Whether `frame` may write to `conv`: the frame that made it, or anyone for the main
    /// conversation (Ratio lets only the entry's own frame reach its handle).
    fn writable<'a>(
        table: &'a mut Table,
        frame: &str,
        id: i64,
    ) -> Result<&'a mut Conversation, HostError> {
        let conv = table.convs.get_mut(&id).ok_or_else(|| not_found(id))?;
        match &conv.owner {
            Some(owner) if owner != frame => Err(HostError::Invalid {
                message: format!("conversation {id} belongs to another frame"),
            }),
            _ => Ok(conv),
        }
    }

    /// The start of a new turn: the main conversation's rollback floor is where it stands.
    pub fn new_turn(&self) {
        let mut table = self.table();
        if let Some(main) = table.convs.get_mut(&MAIN_CONVERSATION) {
            main.floor = main.messages.len();
        }
    }

    pub(super) fn seed_main_with_spans(
        &self,
        messages: impl IntoIterator<Item = ConvMessage>,
        spans: HashMap<usize, Spans>,
    ) {
        let mut table = self.table();
        if let Some(main) = table.convs.get_mut(&MAIN_CONVERSATION) {
            let start = main.messages.len();
            for m in messages {
                main.push(m);
            }
            main.floor = main.messages.len();
            let added = main.floor - start;
            main.spans.extend(
                spans
                    .into_iter()
                    .filter(|(index, _)| *index < added)
                    .map(|(index, spans)| (start + index, spans)),
            );
        }
    }

    /// Replaces the main conversation's system prompt and clears earlier categories.
    pub fn set_main_system(&self, system: String) {
        self.set_main_system_with_spans(system, Vec::new());
    }

    pub(super) fn set_main_system_with_spans(&self, system: String, spans: Spans) {
        if let Some(main) = self.table().convs.get_mut(&MAIN_CONVERSATION) {
            main.system = system;
            main.system_spans = spans;
        }
    }

    /// The main conversation's system prompt.
    pub fn main_system(&self) -> String {
        self.table()
            .convs
            .get(&MAIN_CONVERSATION)
            .map(|c| c.system.clone())
            .unwrap_or_default()
    }

    /// A frame opened under `parent`: where its conversation comes from. A block (one that
    /// keeps its parent's `context`) is its nearest non-block ancestor's, for `current` and for
    /// what it owns; a block with `context: none` has none. Any other frame owns what it makes:
    /// `fresh` starts empty on first use, `fork` copies the parent's current conversation now
    /// (the parent's own, made empty if it has none yet; nothing from `context: none`), `main`
    /// is the main conversation (Ratio allows it to an entry under `main` only). Never the main
    /// conversation by default.
    pub fn open_frame(
        &self,
        parent: &str,
        parent_context: Context,
        child: &str,
        block: bool,
        context: Context,
    ) {
        let mut table = self.table();
        let up = table.place(parent, parent_context);
        let place = if block && context == parent_context {
            up
        } else if block && context == Context::None {
            FrameConv {
                owner: up.owner,
                current: Anchor::None,
            }
        } else {
            if context == Context::Fork {
                let source = match up.current {
                    Anchor::Main => Some(MAIN_CONVERSATION),
                    Anchor::None => None,
                    Anchor::Own => Some(table.own(&up.owner)),
                };
                let copy = match source.and_then(|id| table.convs.get(&id)) {
                    Some(from) => from.copy_for(child, from.messages.len()),
                    None => Conversation::new(Some(child.to_owned()), String::new()),
                };
                let id = table.next;
                table.next += 1;
                table.convs.insert(id, copy);
                table.current.insert(child.to_owned(), id);
            }
            FrameConv {
                owner: child.to_owned(),
                current: Anchor::of(context),
            }
        };
        table.frames.insert(child.to_owned(), place);
    }

    /// `context.current()` for `frame` (whose own setting is `context`, for a frame that was
    /// never opened).
    ///
    /// # Errors
    ///
    /// A frame with no conversation (`context: none`).
    pub fn current(&self, frame: &str, context: Context) -> Result<ConvId, HostError> {
        let mut table = self.table();
        let place = table.place(frame, context);
        match place.current {
            Anchor::Main => Ok(self.main()),
            Anchor::None => Err(invalid(
                "this frame has `context: none`: it has no conversation",
            )),
            Anchor::Own => Ok(ConvId(table.own(&place.owner) as u64)),
        }
    }

    /// The frame that owns what `frame` writes and makes: a block's nearest non-block
    /// ancestor, any other frame itself.
    pub fn owner(&self, frame: &str) -> String {
        self.table()
            .frames
            .get(frame)
            .map_or_else(|| frame.to_owned(), |p| p.owner.clone())
    }

    /// A frame closed: every conversation it made is discarded.
    pub fn close(&self, frame: &str) {
        let mut table = self.table();
        table.convs.retain(|_, c| c.owner.as_deref() != Some(frame));
        table.current.remove(frame);
        table.frames.remove(frame);
    }

    /// `context.new`.
    pub fn create(&self, frame: &str, system: String) -> i64 {
        let mut table = self.table();
        let id = table.next;
        table.next += 1;
        table
            .convs
            .insert(id, Conversation::new(Some(frame.to_owned()), system));
        id
    }

    /// `context.fork` (`upto: None`) and `context.fork_at`: a copy owned by `frame`.
    ///
    /// # Errors
    ///
    /// An unknown conversation, or a mark past its end.
    pub fn fork(&self, frame: &str, id: i64, upto: Option<usize>) -> Result<i64, HostError> {
        let mut table = self.table();
        let source = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        let upto = match upto {
            None => source.messages.len(),
            Some(mark) if mark <= source.messages.len() => mark,
            Some(_) => return Err(invalid("a mark past the end of the conversation")),
        };
        let copy = source.copy_for(frame, upto);
        let new = table.next;
        table.next += 1;
        table.convs.insert(new, copy);
        Ok(new)
    }

    /// `context.mark`: the position at the end.
    pub fn mark(&self, id: i64) -> Result<i64, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(i64::try_from(conv.messages.len()).unwrap_or(i64::MAX))
    }

    /// `context.rollback`: removes the messages after `mark`, returning how many.
    ///
    /// # Errors
    ///
    /// Another frame's conversation, a mark past the end, or (on the main conversation) one
    /// from before this turn.
    pub fn rollback(&self, frame: &str, id: i64, mark: i64) -> Result<i64, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        let mark = usize::try_from(mark).map_err(|_| invalid("a negative mark"))?;
        if mark > conv.messages.len() {
            return Err(invalid("a mark past the end of the conversation"));
        }
        if mark < conv.floor {
            return Err(invalid(
                "a mark from before this turn: earlier turns are the journal's record",
            ));
        }
        let removed = conv.messages.len() - mark;
        conv.truncate(mark);
        Ok(i64::try_from(removed).unwrap_or(i64::MAX))
    }

    /// Appends a message written by the program or the engine. A user message is recorded as a
    /// notice, not as the user's words, unless it is steering or the conversation's first: that
    /// one is the task of a conversation the program made.
    ///
    /// # Errors
    ///
    /// Another frame's conversation.
    pub fn append(&self, frame: &str, id: i64, message: ConvMessage) -> Result<(), HostError> {
        let written = message.text.len();
        self.append_written(frame, id, message, written)
    }

    /// Appends a program's user message: its `text`, and after it the `data` block it framed.
    /// The data is never recorded as the user's words, whatever the text before it is.
    ///
    /// # Errors
    ///
    /// Another frame's conversation.
    pub(super) fn append_notice(
        &self,
        frame: &str,
        id: i64,
        mut text: String,
        data: Option<&str>,
        labels: Labels,
    ) -> Result<(), HostError> {
        let written = text.len();
        if let Some(data) = data {
            text.push_str(PART_SEPARATOR);
            text.push_str(data);
        }
        self.append_written(frame, id, ConvMessage::new("user", text, labels), written)
    }

    /// Appends `message`, of which the program or the engine wrote the first `written` bytes and
    /// the rest is a framed `data` block.
    fn append_written(
        &self,
        frame: &str,
        id: i64,
        message: ConvMessage,
        written: usize,
    ) -> Result<(), HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        if message.role == "user" {
            let whole = message.text.len();
            let first = conv.messages.iter().all(|m| m.role != "user");
            // Asked of the text alone: a steering tag inside the data is only data.
            let steering =
                crate::queue::is_steering_message(&ChatMessage::user(&message.text[..written]));
            let mut spans = Vec::new();
            if first || steering {
                spans.push((Category::User, 0..written));
                if written < whole {
                    spans.push((Category::Attachments, written + PART_SEPARATOR.len()..whole));
                }
            } else {
                // A notice keeps its data: one that is cut keeps its start, the frame's too.
                spans.push((Category::Notice, 0..whole));
            }
            conv.spans.insert(conv.messages.len(), spans);
        }
        conv.push(message);
        Ok(())
    }

    /// Appends a turn's user message and its categories in the same conversation update.
    pub(super) fn append_turn_message(
        &self,
        message: ConvMessage,
        spans: Spans,
    ) -> Result<(), HostError> {
        let mut table = self.table();
        let main = Self::writable(&mut table, "", MAIN_CONVERSATION)?;
        main.spans.insert(main.messages.len(), spans);
        main.push(message);
        Ok(())
    }

    /// Appends a model's reply, with the tool calls it made. Whatever it says, it is labelled as
    /// the conversation is, plus the request's own labels: a model that read a secret produced
    /// it.
    ///
    /// # Errors
    ///
    /// Another frame's conversation.
    pub fn append_reply(
        &self,
        frame: &str,
        id: i64,
        text: String,
        calls: Vec<ConvCall>,
        request: Labels,
    ) -> Result<Labels, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        let labels = conv.labels() | request;
        conv.push(ConvMessage {
            calls,
            ..ConvMessage::new("assistant", text, labels)
        });
        Ok(labels)
    }

    /// The tool calls on the conversation that no `tool` message answers yet, in order.
    ///
    /// # Errors
    ///
    /// An unknown conversation.
    pub fn pending_calls(&self, id: i64) -> Result<Vec<ConvCall>, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(pending_in(&conv.messages))
    }

    /// Appends the result of the pending call `call_id`, as a `tool` message.
    ///
    /// # Errors
    ///
    /// Another frame's conversation, or a call that is not pending on it.
    pub fn answer_call(
        &self,
        frame: &str,
        id: i64,
        call_id: &str,
        text: String,
        labels: Labels,
    ) -> Result<(), HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        if !pending_in(&conv.messages).iter().any(|c| c.id == call_id) {
            return Err(invalid(format!(
                "the tool call `{call_id}` is not pending on conversation {id}"
            )));
        }
        conv.push(ConvMessage::result(call_id, text, labels));
        Ok(())
    }

    /// What a request on the conversation sends.
    ///
    /// # Errors
    ///
    /// An unknown conversation, or another frame's.
    pub fn view(&self, frame: &str, id: i64) -> Result<ConvView, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        Ok(conv.view())
    }

    /// What a request on the conversation starts from: its view, categories and digests.
    pub(super) fn snapshot(&self, frame: &str, id: i64) -> Result<Snapshot, HostError> {
        let mut table = self.table();
        let conv = Self::writable(&mut table, frame, id)?;
        let mut spans: HashMap<_, _> = conv
            .spans
            .iter()
            .map(|(&index, spans)| (index + 1, spans.clone()))
            .collect();
        if !conv.system.is_empty() && !conv.system_spans.is_empty() {
            spans.insert(0, conv.system_spans.clone());
        }
        Ok(Snapshot {
            view: conv.view(),
            spans,
            heads: conv.heads.clone(),
        })
    }

    /// A read-only view for counting and digests (any frame).
    pub fn peek(&self, id: i64) -> Result<ConvView, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(conv.view())
    }

    /// `context.pin`: records a pin on the messages from `from` up to `to` (the end, when it gives
    /// none). Fitting and compaction do not honour pins yet. `budget` is the most tokens the conversation's pins
    /// may hold together, a message in two pins counted in both.
    ///
    /// # Errors
    ///
    /// Another frame's conversation, marks that hold no message or lie past the end, a tool call
    /// separated from its result, or pins over the budget.
    pub fn pin(
        &self,
        frame: &str,
        id: i64,
        (from, to): (i64, Option<i64>),
        reason: String,
        budget: Option<u64>,
    ) -> Result<i64, HostError> {
        let mut table = self.table();
        let pin = table.last_pin + 1;
        let conv = Self::writable(&mut table, frame, id)?;
        let mark = |mark: i64| usize::try_from(mark).map_err(|_| invalid("a negative mark"));
        let messages = mark(from)?..to.map_or(Ok(conv.messages.len()), mark)?;
        if messages.end > conv.messages.len() {
            return Err(invalid("a mark past the end of the conversation"));
        }
        if messages.is_empty() {
            return Err(invalid("there is no message between the two marks"));
        }
        // A call and its result stay together, or a request with the pinned messages alone would
        // hold an unpaired one.
        let open = pending_in(&conv.messages[..messages.start]);
        let pinned = &conv.messages[messages.clone()];
        let answers_outside = pinned
            .iter()
            .filter_map(|m| m.answers.as_ref())
            .any(|answered| open.iter().any(|call| call.id == *answered));
        let open = pending_in(pinned);
        let answered_after = conv.messages[messages.end..]
            .iter()
            .filter_map(|m| m.answers.as_ref())
            .any(|answered| open.iter().any(|call| call.id == *answered));
        if answers_outside || answered_after {
            return Err(invalid("a pin cannot separate a tool call from its result"));
        }
        let tokens = tokens_of(pinned);
        let held: u64 = conv.pins.iter().map(|pin| pin.tokens).sum();
        if let Some(budget) = budget.filter(|budget| held + tokens > *budget) {
            return Err(invalid(format!(
                "the pins would hold {} tokens, over the budget of {budget} (a quarter of the \
                 context window)",
                held + tokens
            )));
        }
        conv.pins.push(Pinned {
            id: pin,
            messages,
            reason,
            tokens,
        });
        table.last_pin = pin;
        Ok(pin)
    }

    /// `context.unpin`.
    ///
    /// # Errors
    ///
    /// No pin `pin` on a conversation `frame` may write to.
    pub fn unpin(&self, frame: &str, pin: i64) -> Result<(), HostError> {
        let mut table = self.table();
        let missing = || HostError::NotFound {
            message: format!("no pin {pin}"),
        };
        let id = table
            .convs
            .iter()
            .find(|(_, conv)| conv.pins.iter().any(|held| held.id == pin))
            .map(|(id, _)| *id)
            .ok_or_else(missing)?;
        // The main conversation is the entry's, which writes to it as the frame "".
        let owner = if id == MAIN_CONVERSATION { "" } else { frame };
        Self::writable(&mut table, owner, id)?
            .pins
            .retain(|held| held.id != pin);
        Ok(())
    }

    /// `context.pins`: the conversation's pins, in the order they were made.
    ///
    /// # Errors
    ///
    /// An unknown conversation.
    pub fn pins(&self, id: i64) -> Result<Vec<Pinned>, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(conv.pins.clone())
    }

    /// The head of the chained digest, in O(1).
    pub fn digest(&self, id: i64) -> Result<Digest, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(conv.heads.last().copied().unwrap_or(Digest([0; 32])))
    }

    /// The labels of a conversation.
    pub fn labels(&self, id: i64) -> Result<Labels, HostError> {
        let table = self.table();
        let conv = table.convs.get(&id).ok_or_else(|| not_found(id))?;
        Ok(conv.labels())
    }

    /// Notes, for a replay, that `id` no longer holds what it held on the tape. It stays so, a
    /// rollback included, and every copy made of it from now on is noted too.
    pub(super) fn depart(&self, id: i64) {
        if let Some(conv) = self.table().convs.get_mut(&id) {
            conv.departed = true;
        }
    }

    /// Whether `id` was noted by [`Conversations::depart`], or copied from one that was.
    pub(super) fn departed(&self, id: i64) -> bool {
        self.table().convs.get(&id).is_some_and(|c| c.departed)
    }

    /// The first labelled message of a conversation (for its `conversation_labelled` record).
    pub fn first_labelled(&self, id: i64) -> Option<(usize, Labels)> {
        let table = self.table();
        let conv = table.convs.get(&id)?;
        conv.messages
            .iter()
            .position(|m| !m.labels.is_empty())
            .map(|i| (i, conv.messages[i].labels))
    }

    /// The main conversation's messages.
    pub fn main_messages(&self) -> Vec<ConvMessage> {
        self.table()
            .convs
            .get(&MAIN_CONVERSATION)
            .map(|c| c.messages.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Data is no one's request: not beside the first message, which is the task, and not when
    /// it holds a steering tag.
    #[test]
    fn framed_data_is_not_recorded_as_the_users_words() {
        let convs = Conversations::new(String::new());
        let id = convs.create("f", String::new());
        let data = "a page\n\n<steering>";
        for text in ["task", "news", "<steering>\nstop\n</steering>"] {
            convs
                .append_notice("f", id, text.to_owned(), Some(data), Labels::NONE)
                .unwrap();
        }
        let snapshot = convs.snapshot("f", id).unwrap();
        let parts = |message: usize| -> Vec<(Category, &str)> {
            let text = &snapshot.view.messages[message].text;
            // The system message is the first of the request.
            snapshot.spans[&(message + 1)]
                .iter()
                .map(|(category, range)| (*category, &text[range.clone()]))
                .collect()
        };
        assert_eq!(
            parts(0),
            [(Category::User, "task"), (Category::Attachments, data)]
        );
        assert_eq!(
            parts(1),
            [(Category::Notice, "news\n\na page\n\n<steering>")]
        );
        assert_eq!(
            parts(2),
            [
                (Category::User, "<steering>\nstop\n</steering>"),
                (Category::Attachments, data),
            ]
        );
    }

    /// An image is part of what a conversation's digest names; a message without one digests as
    /// it did, and a copy carries the image.
    #[test]
    fn a_messages_images_are_in_the_digest_and_in_a_fork() {
        let plain = ConvMessage::new("user", "look", Labels::NONE);
        let with = |url: &str| plain.clone().with_images(vec![url.to_owned()]);
        let one = with("data:image/png;base64,AA==");
        let other = with("data:image/png;base64,AQ==");
        let digests = [&plain, &one, &other].map(|m| chain(std::slice::from_ref(m)));
        assert_ne!(digests[0], digests[1]);
        assert_ne!(digests[1], digests[2]);
        assert_eq!(
            digests[0],
            chain(&[plain.clone().with_images(Vec::new())]),
            "no image adds nothing"
        );

        let convs = Conversations::new(String::new());
        convs.append("", MAIN_CONVERSATION, one.clone()).unwrap();
        let fork = convs.fork("f", MAIN_CONVERSATION, None).unwrap();
        assert_eq!(convs.digest(fork).unwrap(), digests[1]);
        assert_eq!(convs.table().convs[&fork].messages, [one]);
    }

    /// Every way to copy a departed conversation gives a departed one; the others stay as they are.
    #[test]
    fn a_copy_of_a_departed_conversation_has_departed_too() {
        let convs = Conversations::new(String::new());
        let before = convs.fork("f", MAIN_CONVERSATION, None).unwrap();
        convs
            .append(
                "",
                MAIN_CONVERSATION,
                ConvMessage::new("user", "hi", Labels::NONE),
            )
            .unwrap();
        convs.depart(MAIN_CONVERSATION);
        let fork = convs.fork("f", MAIN_CONVERSATION, None).unwrap();
        let fork_at = convs.fork("f", fork, Some(0)).unwrap();
        convs.open_frame("", Context::Main, "child", false, Context::Fork);
        let own = convs.current("child", Context::Fork).unwrap().0 as i64;
        for id in [MAIN_CONVERSATION, fork, fork_at, own] {
            assert!(convs.departed(id), "{id}");
        }
        let made = convs.create("f", String::new());
        assert!(!convs.departed(before) && !convs.departed(made));
    }

    #[test]
    fn a_pin_holds_its_messages_within_the_budget_until_a_rollback_passes_it() {
        let convs = Conversations::new(String::new());
        let conv = convs.create("f", String::new());
        for text in ["aaaa", "bbbb", "cccc"] {
            convs
                .append("f", conv, ConvMessage::new("user", text, Labels::NONE))
                .unwrap();
        }
        let first = convs
            .pin("f", conv, (0, Some(2)), "why".to_owned(), None)
            .unwrap();
        let held = convs.pins(conv).unwrap();
        assert_eq!((held[0].id, held[0].messages.clone()), (first, 0..2));
        // Over the budget, empty, past the end, or another frame's: refused, and nothing changes.
        for (frame, marks, budget) in [
            ("f", (2, None), Some(held[0].tokens)),
            ("f", (3, None), None),
            ("f", (0, Some(4)), None),
            ("g", (0, None), None),
        ] {
            let refused = convs.pin(frame, conv, marks, String::new(), budget);
            assert!(
                matches!(refused, Err(HostError::Invalid { .. })),
                "{marks:?}: {refused:?}"
            );
        }
        let last = convs
            .pin("f", conv, (2, None), "end".to_owned(), None)
            .unwrap();
        assert_ne!(first, last);
        assert!(convs.unpin("g", first).is_err());
        let copy = convs.fork("f", conv, None).unwrap();
        assert!(convs.pins(copy).unwrap().is_empty());

        convs.rollback("f", conv, 1).unwrap();
        let held = convs.pins(conv).unwrap();
        assert_eq!(held.len(), 1, "the pin past the mark is gone");
        assert_eq!(held[0].messages, 0..1);
        convs.unpin("f", first).unwrap();
        assert!(convs.pins(conv).unwrap().is_empty());
        assert!(matches!(
            convs.unpin("f", first),
            Err(HostError::NotFound { .. })
        ));
    }

    #[test]
    fn a_pin_never_separates_a_tool_call_from_its_result() {
        let convs = Conversations::new(String::new());
        let conv = convs.create("f", String::new());
        let call = ConvCall {
            id: "c1".to_owned(),
            name: "read_file".to_owned(),
            arguments: "{}".to_owned(),
        };
        convs
            .append_reply("f", conv, String::new(), vec![call], Labels::NONE)
            .unwrap();
        convs
            .answer_call("f", conv, "c1", "text".to_owned(), Labels::NONE)
            .unwrap();
        for marks in [(0, Some(1)), (1, None)] {
            assert!(
                convs.pin("f", conv, marks, String::new(), None).is_err(),
                "{marks:?}"
            );
        }
        assert!(convs.pin("f", conv, (0, None), String::new(), None).is_ok());
    }
}
