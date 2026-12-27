//! Fitting a conversation to its model's context window as a `model.chat` is rendered.
//!
//! A program's conversation only grows while its turn runs, and nothing but the program may change
//! it: `context.mark`, `context.rollback` and the chained digest read what is stored. So the
//! older messages give way in the request alone. When a conversation no longer fits, the request
//! carries a [`Draft`] of it: one message with a summary of the older ones and what
//! [`kept`] keeps word for word (the task, the files, the notices), then the stored messages
//! that follow.
//!
//! That one message is remembered as a [`Prefix`] under the digest of the messages it stands for.
//! The next request on the conversation, or on a copy of it, starts from it and needs no new
//! summary until it is full again; after a rollback behind it the digest is another one, and the
//! stored messages are sent as they are.
//!
//! A summary is a model call like the others: the budgets are asked before it, the session is
//! charged for it, and the compactor meter reports the call and its usage to the frame's ledger.
//! When no summary can be had, what needs no model gives way in the request
//! ([`compact::ladder`]): tool results, then the oldest rounds, then the newest results. A request
//! that still has no room for a reply is not sent: the call fails as blocked.
//!
//! The window is read from the runtime at every fit, and lowered to what a server reported when it
//! refused a request as too large.
//!
//! The references the turn requires ([`super::SafePoints::required_references`]) are kept before
//! every other text. When a request has to go out without one of them all the same, the agent is told before the model answers
//! ([`super::SafePoints::references_left_out`]), and its gate holds the next write.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ::ratio::Labels;
use ::ratio::host::{Digest, Finish, HostError, Labelled};
use imperium_api::framing::ratio::{DATA_LINE, frame_data};
use imperium_api::{ChatMessage, ToolSpec};
use imperium_protocol::session::TokenCountMethod;

use super::ProfileHook;
use super::chat::{ChatCall, chat_message, collect};
use super::conv::Snapshot;
use super::lock;
use super::models::ModelEntry;
use crate::breakdown::{Measured, Spans, estimate_tokens};
use crate::compact::{self, kept, ladder};

/// What `runtime::estimate` counts for one message's chat template and for a whole prompt, before
/// its margin on a local model.
const MESSAGE_TOKENS: u64 = 7;
const PROMPT_TOKENS: u64 = 52;
/// The margin the local runtime reserves a prompt with (`runtime::estimate`).
const LOCAL_MARGIN: f64 = 1.25;
/// The most a model's reported prompt sizes raise the estimates.
const MAX_FACTOR: f64 = 3.0;
/// After a conversation could not be fitted, how many more messages it holds before a summary is
/// asked for again.
const RETRY_AFTER: usize = 4;

/// The first message of a fitted request: the summary and what is kept beside it.
struct Prefix {
    /// How many stored messages it stands for.
    covers: usize,
    text: String,
    spans: Spans,
    /// The labels of every message it stands for.
    labels: Labels,
}

#[derive(Default)]
struct Memory {
    /// By the digest of the stored messages each stands for.
    prefixes: HashMap<Digest, Arc<Prefix>>,
    /// By model spec: reported prompt tokens for one estimated token, where that is more.
    factors: HashMap<String, f64>,
    /// By conversation: how many messages it held when it could not be fitted.
    stalled: HashMap<i64, usize>,
    /// By model spec: the window its server reported when it refused a request.
    limits: HashMap<String, u64>,
    /// By conversation: how many messages it held at its last compaction ahead of the budget.
    early: HashMap<i64, usize>,
    /// The compaction hook failed this turn: it is not asked, and nobody is told, again.
    hook_failed: bool,
}

/// How many more messages a conversation holds before it is compacted ahead of its budget again.
const EARLY_AGAIN_AFTER: usize = 2;

/// What a host remembers of the fits of its turn.
#[derive(Default)]
pub(super) struct Fits(Mutex<Memory>);

impl Fits {
    /// The longest remembered prefix of a conversation with these digests after each message.
    fn prefix(&self, heads: &[Digest]) -> Option<Arc<Prefix>> {
        let memory = lock(&self.0);
        heads
            .iter()
            .rev()
            .find_map(|head| memory.prefixes.get(head).cloned())
    }

    fn remember(&self, heads: &[Digest], draft: &Draft) {
        let Some(head) = draft.covers.checked_sub(1).and_then(|at| heads.get(at)) else {
            return;
        };
        if let Some(prefix) = draft.prefix() {
            lock(&self.0).prefixes.insert(*head, Arc::new(prefix));
        }
    }

    /// Takes in what `model` reported a prompt of `estimated` tokens really took.
    pub(super) fn observe(&self, model: &str, estimated: u64, reported: u64) {
        if estimated == 0 {
            return;
        }
        let seen = (reported as f64 / estimated as f64).clamp(1.0, MAX_FACTOR);
        let mut memory = lock(&self.0);
        let factor = memory.factors.entry(model.to_owned()).or_insert(1.0);
        *factor = seen.max(*factor);
    }

    /// Takes in the window `model`'s server reported in a refusal.
    pub(super) fn learn_limit(&self, model: &str, limit: u64) {
        let mut memory = lock(&self.0);
        let known = memory.limits.entry(model.to_owned()).or_insert(limit);
        *known = limit.min(*known);
    }

    fn limit(&self, model: &str) -> Option<u64> {
        lock(&self.0).limits.get(model).copied()
    }

    fn factor(&self, entry: &ModelEntry) -> f64 {
        let base = if entry.model.local { LOCAL_MARGIN } else { 1.0 };
        lock(&self.0)
            .factors
            .get(&entry.spec)
            .map_or(base, |seen| base.max(*seen))
    }

    /// Whether `conv` may be compacted ahead of its budget now, noting that it is: never twice
    /// without progress. A rollback starts afresh.
    fn try_early(&self, conv: i64, messages: usize) -> bool {
        let mut memory = lock(&self.0);
        let waiting = memory
            .early
            .get(&conv)
            .is_some_and(|then| (*then..then + EARLY_AGAIN_AFTER).contains(&messages));
        if !waiting {
            memory.early.insert(conv, messages);
        }
        !waiting
    }

    fn stall(&self, conv: i64, messages: usize) {
        lock(&self.0).stalled.insert(conv, messages);
    }

    /// Whether `conv` could not be fitted a few messages ago. A rollback starts afresh.
    fn stalled(&self, conv: i64, messages: usize) -> bool {
        lock(&self.0)
            .stalled
            .get(&conv)
            .is_some_and(|then| (*then..then + RETRY_AFTER).contains(&messages))
    }
}

/// The tokens a request may take, in the units of [`measure`].
#[derive(Clone, Copy)]
struct Room {
    /// The model's window in the provider's tokens, for a blocked message.
    window: u64,
    /// Where a summary is asked for.
    budget: u64,
    /// The most a request may be: the window less the reply's reserve.
    limit: u64,
    /// What trimming and dropping shrink to.
    target: u64,
}

impl Room {
    /// The room of the call's model, read from the runtime now; `None` when its window is
    /// unknown. With `below`, the size of a request a server refused, the room ends under it.
    fn of(call: &ChatCall, below: Option<u64>) -> Option<Room> {
        let entry = &call.entry;
        let window = window_of(call)?;
        let reply = call.max_tokens.unwrap_or_else(|| reply_headroom(entry));
        let budget = compact::budget(window).min(compact::trigger_tokens(window, 1.0, reply));
        let room = ladder::room(window, reply, Some(budget));
        let factor = call.host.fits.factor(entry);
        let plain = |tokens: u64| (tokens as f64 / factor) as u64;
        let mut room = Room {
            window,
            budget: plain(budget),
            limit: plain(room.limit),
            target: plain(room.target),
        };
        if let Some(refused) = below {
            room.limit = room.limit.min(refused.saturating_sub(1));
            room.target = room.target.min(refused * 80 / 100);
            room.budget = room.budget.min(room.target);
        }
        Some(room)
    }
}

/// The window the call's model has now: what a local runtime plans, else the model table's, and
/// never more than what its server reported in a refusal.
fn window_of(call: &ChatCall) -> Option<u64> {
    let entry = &call.entry;
    let runtime = &entry.calls.runtime;
    let planned = entry.model.local
        && runtime
            .local_for(&entry.model)
            .and_then(|local| local.planned_context(&entry.model.model))
            .is_some();
    let window = if planned {
        Some(runtime.window(&entry.model, None))
    } else {
        entry.card.window
    };
    // A hosted model without a table value is planned with what its refusal reported.
    match (window, call.host.fits.limit(&entry.spec)) {
        (Some(window), Some(learned)) => Some(window.min(learned)),
        (window, learned) => window.or(learned),
    }
}

/// The conversation size above which the call's request is compacted, in the units of
/// [`measure`]: the pinned package's hook may name one under `room`'s budget, and never over
/// it. A hook that fails leaves the budget, with one notice.
fn trigger(call: &ChatCall, room: &Room, size: u64) -> u64 {
    let Some(hooks) = &call.host.compact_hook else {
        return room.budget;
    };
    let fits = &call.host.fits;
    if lock(&fits.0).hook_failed {
        return room.budget;
    }
    let factor = fits.factor(&call.entry);
    let window = call.entry.card.window.unwrap_or_default();
    let hooked = hooks.compact((size as f64 * factor) as u64, window);
    if let Some(notice) = hooked.notice {
        lock(&fits.0).hook_failed = true;
        call.notice(notice);
    }
    hooked.value.at_tokens.map_or(room.budget, |at| {
        ((at as f64 / factor) as u64).min(room.budget)
    })
}

/// The tokens left free for a reply the program sets no limit for: a local model's reserve, as
/// the native loop leaves it; none for a hosted model.
fn reply_headroom(entry: &ModelEntry) -> u64 {
    if !entry.model.local {
        return 0;
    }
    entry
        .calls
        .runtime
        .local_for(&entry.model)
        .and_then(|local| local.reply_reserve(&entry.model.model))
        .unwrap_or(compact::REPLY_HEADROOM_TOKENS)
}

/// The estimated size of a request, message by message.
fn measure(messages: &[ChatMessage], tools: &[ToolSpec]) -> Measured {
    let messages = messages
        .iter()
        .map(|message| {
            // An image counts as an image, not as the base64 text of its `data:` URL.
            let (texts, image_tokens) = super::chat::countable(std::slice::from_ref(message));
            let text = texts
                .first()
                .and_then(|message| serde_json::to_string(message).ok())
                .unwrap_or_default();
            estimate_tokens(&text) + image_tokens + MESSAGE_TOKENS
        })
        .collect();
    let tools: u64 = tools
        .iter()
        .map(|tool| estimate_tokens(&tool.to_wire().to_string()))
        .sum();
    Measured {
        messages,
        fixed: PROMPT_TOKENS + tools,
        method: TokenCountMethod::Estimated,
        window: None,
    }
}

/// The estimated size of a request, for [`Fits::observe`].
pub(super) fn request_tokens(messages: &[ChatMessage], tools: &[ToolSpec]) -> u64 {
    measure(messages, tools).total()
}

/// A conversation as a request may carry it.
pub(super) struct Draft {
    /// The system message first, empty when the conversation has none.
    messages: Vec<ChatMessage>,
    /// Categories by place in `messages`.
    spans: HashMap<usize, Spans>,
    /// The labels of each message.
    labels: Vec<Labels>,
    /// How many stored messages the one after the system message stands for; 0 when every
    /// message is the stored one.
    covers: usize,
}

/// What a compaction of a draft keeps beside the summary.
struct Keep {
    limits: kept::Limits,
    /// The most tokens loaded reference text takes.
    references: u64,
    /// The references the turn requires, kept before every other.
    required: Vec<String>,
}

impl Draft {
    /// The whole conversation.
    fn whole(snapshot: &Snapshot) -> Draft {
        let view = &snapshot.view;
        let system = ChatMessage::System {
            content: view.system.clone(),
        };
        Draft {
            messages: std::iter::once(system)
                .chain(view.messages.iter().map(chat_message))
                .collect(),
            spans: snapshot.spans.clone(),
            labels: std::iter::once(Labels::NONE)
                .chain(view.messages.iter().map(|message| message.labels))
                .collect(),
            covers: 0,
        }
    }

    /// The whole conversation `self` with the messages `prefix` stands for replaced by it.
    fn starting_with(&self, prefix: &Prefix) -> Draft {
        let rest = prefix.covers + 1;
        let mut messages = vec![
            self.messages[0].clone(),
            ChatMessage::user(prefix.text.clone()),
        ];
        messages.extend_from_slice(&self.messages[rest..]);
        let mut labels = vec![self.labels[0], prefix.labels];
        labels.extend_from_slice(&self.labels[rest..]);
        let mut spans: HashMap<usize, Spans> = self
            .spans
            .iter()
            .filter(|(at, _)| **at >= rest)
            .map(|(at, spans)| (at - rest + 2, spans.clone()))
            .collect();
        if let Some(system) = self.spans.get(&0) {
            spans.insert(0, system.clone());
        }
        spans.insert(1, prefix.spans.clone());
        Draft {
            messages,
            spans,
            labels,
            covers: prefix.covers,
        }
    }

    /// What stands for the older messages, to remember.
    fn prefix(&self) -> Option<Prefix> {
        let ChatMessage::User { content, .. } = self.messages.get(1)? else {
            return None;
        };
        Some(Prefix {
            covers: self.covers,
            text: content.clone(),
            spans: self.spans.get(&1).cloned().unwrap_or_default(),
            labels: self.labels[1],
        })
    }

    /// `messages[1..cut]` replaced by `summary` and what is kept beside it.
    fn replaced(&self, cut: usize, summary: &str, keep: &Keep) -> Draft {
        let older = &self.messages[1..cut];
        let written = kept::defang(summary);
        // The summary repeats what the messages held, so it is trusted no more than they are.
        let written = if older.iter().any(holds_data) {
            frame_data("conversation summary", &written)
        } else {
            written
        };
        // Only the files of the messages replaced: a later path may be secret, or rolled back,
        // when these are neither, and the kept calls hold it.
        let notes = kept::join(&[
            &kept::task_block(&self.messages, &self.spans, cut, keep.limits.task),
            &kept::files_block(&self.messages[..cut], &self.spans, keep.limits.files),
            &kept::notices_block(&self.messages, &self.spans, cut, keep.limits.files),
        ]);
        let references = kept::fit_references(
            &compact::pinned_context(&self.messages, &self.spans, cut),
            keep.references,
            &keep.required,
        );
        let block = compact::summary_block(&written, &notes);
        self.rebuilt(cut, &block, &references.text)
    }

    /// `messages[1..cut]` replaced by `block` and the reference text kept from them.
    fn rebuilt(&self, cut: usize, block: &str, references: &str) -> Draft {
        let (messages, spans) =
            compact::rebuild(&self.messages, &self.spans, cut, block, references);
        let rest = cut + usize::from(compact::merges(&self.messages, cut));
        let replaced = self.labels[1..rest]
            .iter()
            .fold(Labels::NONE, |all, labels| all | *labels);
        let mut labels = vec![self.labels[0], replaced];
        labels.extend_from_slice(&self.labels[rest..]);
        Draft {
            messages,
            spans,
            labels,
            covers: self.stored_before(rest),
        }
    }

    /// How many stored messages come before the message at `at` (after the first).
    fn stored_before(&self, at: usize) -> usize {
        if self.covers == 0 {
            at - 1
        } else {
            self.covers + at - 2
        }
    }

    /// The references whose loaded text the messages hold.
    fn held(&self) -> HashSet<String> {
        let pinned = compact::pinned_context(&self.messages, &self.spans, self.messages.len());
        kept::held_references(&pinned)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// The required references a request with summarised messages does not hold. The main
    /// conversation has to hold every one; another one, only those it held before it was shortened
    /// (a program may give a conversation of its own none).
    fn lacks(&self, call: &ChatCall) -> Vec<String> {
        if self.covers == 0 {
            return Vec::new();
        }
        let mut required = required_references(call);
        if required.is_empty() {
            return required;
        }
        let held = self.held();
        required.retain(|name| !held.contains(name));
        if !call.main && !required.is_empty() {
            let before = Draft::whole(&call.snapshot).held();
            required.retain(|name| before.contains(name));
        }
        required
    }

    /// Tells the watch when the text that stands for older messages is labelled as they were.
    fn tell(&self, call: &ChatCall) {
        if let Some(ChatMessage::User { content, .. }) = self.messages.get(1) {
            call.tell_secret(content, self.labels[1]);
        }
    }

    /// The estimated size of the draft as a request with `tools`.
    pub(super) fn tokens(&self, tools: &[ToolSpec]) -> u64 {
        request_tokens(&self.messages, tools)
    }

    /// The request's messages and their categories, without an empty system message.
    pub(super) fn into_request(self) -> (Vec<ChatMessage>, HashMap<usize, Spans>) {
        let Draft {
            mut messages,
            spans,
            ..
        } = self;
        let empty = matches!(
            messages.first(),
            Some(ChatMessage::System { content }) if content.is_empty()
        );
        if !empty {
            return (messages, spans);
        }
        messages.remove(0);
        let spans = spans
            .into_iter()
            .filter_map(|(at, spans)| Some((at.checked_sub(1)?, spans)))
            .collect();
        (messages, spans)
    }
}

/// Whether a message holds text from outside the conversation's own writers: a tool's result, or
/// text framed as data.
fn holds_data(message: &ChatMessage) -> bool {
    match message {
        ChatMessage::Tool { .. } => true,
        ChatMessage::User { content, .. } => content.contains(DATA_LINE),
        _ => false,
    }
}

/// Whether every tool result from `cut` on follows its call there. A program may write a notice
/// between a call and its result, and a request with a result alone is refused.
fn calls_whole(messages: &[ChatMessage], cut: usize) -> bool {
    let mut made: HashSet<&str> = HashSet::new();
    messages[cut..].iter().all(|message| match message {
        ChatMessage::Assistant { tool_calls, .. } => {
            made.extend(tool_calls.iter().map(|call| call.id.as_str()));
            true
        }
        ChatMessage::Tool { tool_call_id, .. } => made.contains(tool_call_id.as_str()),
        _ => true,
    })
}

/// Where the kept messages may start at first: as [`compact::choose_cut`] has it, but never past
/// the last exchange, whose results the model is about to read.
fn first_cut(messages: &[ChatMessage], measured: &Measured, room: u64) -> usize {
    let cut = compact::choose_cut(messages, measured, room, None);
    (2..messages.len())
        .rev()
        .find(|&at| compact::can_cut(messages, at))
        .map_or(cut, |last| cut.min(last))
}

/// The references the turn requires, as the agent has them on record. The messages do not say it: a
/// rule an earlier compaction kept stands there like any other loaded text.
fn required_references(call: &ChatCall) -> Vec<String> {
    call.host
        .safe_points
        .as_ref()
        .map(|points| points.required_references())
        .unwrap_or_default()
}

/// The conversation as the call's request carries it ([`fit`]). The agent is told which required
/// references the request lacks before it is sent, so nothing the model answers runs without them,
/// and before each fit that there is one, so it can tell the user of a window that has changed.
///
/// # Errors
///
/// As [`fit`].
pub(super) async fn fitted(call: &ChatCall, below: Option<u64>) -> Result<Draft, HostError> {
    if let Some(points) = &call.host.safe_points {
        points.before_fit();
    }
    let draft = fit(call, below).await?;
    let lacking = draft.lacks(call);
    if !lacking.is_empty()
        && let Some(points) = &call.host.safe_points
    {
        points.references_left_out(&lacking);
    }
    Ok(draft)
}

/// The conversation as the call's request carries it: whole while it fits its model's window,
/// else with its older messages summarised, else with what needs no model given way
/// ([`give_way`]). The stored conversation never changes.
///
/// # Errors
///
/// A call cancelled or past its deadline while a summary was written, a budget that is used
/// up, and a conversation that cannot be made to fit.
async fn fit(call: &ChatCall, below: Option<u64>) -> Result<Draft, HostError> {
    let whole = Draft::whole(&call.snapshot);
    let Some(room) = Room::of(call, below) else {
        return Ok(whole);
    };
    let size = |draft: &Draft| measure(&draft.messages, &call.tools).total();
    let fits = &call.host.fits;
    let heads = &call.snapshot.heads;
    let resumed = fits
        .prefix(heads)
        .map(|prefix| whole.starting_with(&prefix));
    let current = size(resumed.as_ref().unwrap_or(&whole));
    let trigger = trigger(call, &room, current);
    if size(&whole) <= trigger {
        return Ok(whole);
    }
    let resumed = match resumed {
        Some(draft) if current <= trigger => {
            draft.tell(call);
            return Ok(draft);
        }
        resumed => resumed,
    };
    let stored = call.snapshot.view.messages.len();
    if current <= room.budget {
        // Over the hook's trigger and within the budget: compacted if that can be done, and
        // sent as it is otherwise, which never counts against the compaction at the budget.
        let early = Room {
            window: room.window,
            budget: trigger,
            limit: room.limit,
            target: room.target.min(trigger),
        };
        if fits.try_early(call.conv, stored)
            && let Some(shrunk) = shrink(call, resumed.as_ref().unwrap_or(&whole), &early).await?
        {
            return finish(call, heads, shrunk);
        }
        return Ok(match resumed {
            Some(draft) => {
                draft.tell(call);
                draft
            }
            None => whole,
        });
    }
    let current = resumed.unwrap_or(whole);
    let mut shrunk = None;
    if !fits.stalled(call.conv, stored) {
        shrunk = shrink(call, &current, &room).await?;
        if shrunk.is_none() {
            fits.stall(call.conv, stored);
        }
    }
    if let Some(shrunk) = shrunk {
        return finish(call, heads, shrunk);
    }
    // Over the budget is not over the limit: what still leaves room for a reply is sent.
    if size(&current) <= room.limit {
        current.tell(call);
        return Ok(current);
    }
    match give_way(call, current, &room) {
        Ok(draft) => {
            fits.remember(heads, &draft);
            draft.tell(call);
            call.notice(
                "the conversation reached its context limit inside the turn: older tool results \
                 and messages were left out of the request, and the turn goes on"
                    .to_owned(),
            );
            call.admit()?;
            Ok(draft)
        }
        Err(blocked) => {
            call.host.requests.block();
            Err(HostError::ModelFailed {
                message: Labelled::plain(blocked.to_string()),
            })
        }
    }
}

/// `draft` shrunk without a model ([`ladder`]), each step only as far as needed, so that it is at
/// or under the limit of `room`.
fn give_way(call: &ChatCall, mut draft: Draft, room: &Room) -> Result<Draft, ladder::Blocked> {
    let size = |draft: &Draft| measure(&draft.messages, &call.tools).total();
    let required = required_references(call);
    for current_references in [false, true] {
        let now = size(&draft);
        if now <= room.limit {
            return Ok(draft);
        }
        let stubs = ladder::trim_rounds(
            &draft.messages,
            now.saturating_sub(room.target),
            &|_| false,
            &|_| false,
            &required,
            current_references,
        );
        for stale in stubs {
            if let Some(ChatMessage::Tool { content, .. }) = draft.messages.get_mut(stale.index) {
                *content = stale.stub;
            }
        }
    }
    if size(&draft) > room.limit
        && let Some(dropped) = drop_rounds(call, &draft, room, &required)?
    {
        draft = dropped;
    }
    for head in [ladder::NEWEST_HEAD_CHARS, ladder::MIN_HEAD_CHARS] {
        let now = size(&draft);
        if now <= room.limit {
            return Ok(draft);
        }
        let cuts = ladder::newest_results(
            &draft.messages,
            ladder::newest_round_start(&draft.messages),
            now.saturating_sub(room.target),
            head,
            &|_| false,
            &required,
        );
        for cut in cuts {
            if let Some(ChatMessage::Tool { content, .. }) = draft.messages.get_mut(cut.index) {
                let short = ladder::head_notice(&cut.tool, content, None, head);
                if short.len() < content.len() {
                    *content = short;
                }
            }
        }
    }
    let tokens = size(&draft);
    if tokens <= room.limit {
        return Ok(draft);
    }
    Err(ladder::Blocked::Fixed {
        tokens,
        window: room.window,
        limit: room.limit,
    })
}

/// `draft` with its oldest whole rounds dropped and a record in their place, which keeps what the
/// user wrote word for word; `None` when nothing can be dropped.
fn drop_rounds(
    call: &ChatCall,
    draft: &Draft,
    room: &Room,
    required: &[String],
) -> Result<Option<Draft>, ladder::Blocked> {
    let messages = &draft.messages;
    let newest = ladder::newest_round_start(messages);
    if newest < 2 {
        return Ok(None);
    }
    let measured = measure(messages, &call.tools);
    let cap = room.limit * ladder::USER_MESSAGES_PERCENT / 100;
    let files = kept::files_block(messages, &draft.spans, kept::limits(room.limit).files);
    let earlier = kept::earlier_summary(messages, &draft.spans).to_string();
    let block = |cut: usize| -> Result<String, ladder::Blocked> {
        let task = kept::task_block_whole(messages, &draft.spans, cut, cap).map_err(|needed| {
            ladder::Blocked::UserMessages {
                needed,
                cap,
                window: room.window,
            }
        })?;
        let older = &messages[1..cut];
        // What an earlier summary repeated is trusted no more than what it stood for.
        let earlier = if !earlier.is_empty()
            && !earlier.starts_with("[older messages dropped]")
            && !earlier.contains(DATA_LINE)
            && older.iter().any(holds_data)
        {
            frame_data("conversation summary", &kept::defang(&earlier))
        } else {
            earlier.clone()
        };
        let dropped = ladder::Dropped {
            messages: cut.saturating_sub(1) as u64,
            rounds: ladder::rounds_in(older),
            tokens: measured.messages.iter().take(cut).skip(1).sum(),
        };
        let (record, _) = ladder::drop_record(dropped, &earlier);
        Ok(compact::summary_block(
            &record,
            &kept::join(&[task.as_str(), files.as_str()]),
        ))
    };
    let references = |cut: usize| {
        kept::fit_references(
            &compact::pinned_context(messages, &draft.spans, cut),
            u64::MAX,
            required,
        )
    };
    let base = measured.fixed
        + measured.messages.first().copied().unwrap_or(0)
        + estimate_tokens(&block(newest)?)
        + references(newest).tokens()
        + MESSAGE_TOKENS;
    let Some(mut cut) = ladder::drop_cut(
        messages,
        &measured.messages,
        room.target.saturating_sub(base),
        &|_| 0,
    ) else {
        return Ok(None);
    };
    while !calls_whole(messages, cut) {
        match compact::next_cut(messages, cut) {
            Some(next) => cut = next,
            None => return Ok(None),
        }
    }
    let next = draft.rebuilt(cut, &block(cut)?, &references(cut).text);
    let smaller = measure(&next.messages, &call.tools).total() < measured.total();
    Ok(smaller.then_some(next))
}

/// Takes up a compaction that was written: remembered, and said.
fn finish(call: &ChatCall, heads: &[Digest], shrunk: Draft) -> Result<Draft, HostError> {
    call.host.fits.remember(heads, &shrunk);
    shrunk.tell(call);
    call.notice(format!(
        "the conversation reached its context limit inside the turn: its {} oldest messages \
         were summarised for the model, and the turn goes on",
        shrunk.covers
    ));
    // The summary may have used up a budget.
    call.admit()?;
    Ok(shrunk)
}

/// `draft` with more of its older messages summarised, so it fits `room`; `None` when that cannot
/// be done: what never gives way leaves no room for a useful summary, or none could be written.
async fn shrink(call: &ChatCall, draft: &Draft, room: &Room) -> Result<Option<Draft>, HostError> {
    let messages = &draft.messages;
    let len = messages.len();
    // The task alone is not summarised.
    if len <= 2 {
        return Ok(None);
    }
    let budget = room.budget;
    let measured = measure(messages, &call.tools);
    let limits = kept::limits(budget);
    let notes = kept::join(&[
        &kept::notes(messages, &draft.spans, len, limits),
        &kept::notices_block(messages, &draft.spans, len, limits.files),
    ]);
    let base = measured.fixed + measured.messages[0] + MESSAGE_TOKENS + estimate_tokens(&notes);
    let pinned = compact::pinned_context(messages, &draft.spans, len);
    let required = required_references(call);
    let Some(shares) = kept::shares(
        budget,
        None,
        base,
        kept::required_tokens(&pinned, &required),
        |room| kept::fit_references(&pinned, room, &required).tokens(),
    ) else {
        return Ok(None);
    };
    let keep = Keep {
        limits,
        references: shares.references,
        required,
    };
    // The cut is settled before anything is spent: what is kept must leave a useful summary room.
    let useful = kept::useful_summary(budget);
    let mut cut = first_cut(messages, &measured, shares.recent);
    let left = loop {
        if calls_whole(messages, cut) {
            let bare = draft.replaced(cut, "", &keep);
            let taken = request_tokens(&bare.messages, &call.tools);
            if taken + useful <= budget {
                break budget - taken;
            }
        }
        match compact::next_cut(messages, cut) {
            Some(next) => cut = next,
            None => return Ok(None),
        }
    };
    let allowance = shares.summary.min(left);
    let turn = &call.host.requests;
    if !turn.may_summarise() {
        return Ok(None);
    }
    // The summariser's whole window, in the estimate's units: the budget already leaves
    // room for a reply, which the parts reserve again.
    let window = (room.window as f64 / call.host.fits.factor(&call.entry)) as u64;
    let Some(mut summary) = summarise(call, &messages[1..cut], allowance, window).await? else {
        turn.summary_failed();
        return Ok(None);
    };
    let before = measured.total();
    for _ in 0..compact::MAX_ATTEMPTS {
        let next = draft.replaced(cut, &summary, &keep);
        let over = request_tokens(&next.messages, &call.tools).saturating_sub(budget);
        if over == 0 {
            if ladder::stalled(before, request_tokens(&next.messages, &call.tools)) {
                turn.summary_failed();
            }
            return Ok(Some(next));
        }
        let size = estimate_tokens(&summary);
        summary = compact::shorten(&summary, size.saturating_sub(over), size);
    }
    turn.summary_failed();
    Ok(None)
}

/// A summary of `older` in about `allowance` tokens by the call's own model, which may read what
/// the conversation holds, asked in parts that fit `window`; `None`, with a notice, when it wrote
/// none.
async fn summarise(
    call: &ChatCall,
    older: &[ChatMessage],
    allowance: u64,
    window: u64,
) -> Result<Option<String>, HostError> {
    let words = allowance * 3 / 4;
    let turn = &call.host.requests;
    let parts = compact::summary_parts(older, words, Some(window), turn.summaries_left());
    let mut so_far: Option<String> = None;
    let mut retried = false;
    let mut failed = compact::NO_SUMMARY.to_owned();
    'parts: for part in &parts {
        let written = loop {
            if compact::summaries_made_to_fail() {
                failed = "IMPERIUM_TEST_FAIL_SUMMARY is set".to_owned();
                break 'parts;
            }
            if turn.summaries_left() == 0 {
                failed = "this turn made its summary calls already".to_owned();
                break 'parts;
            }
            call.admit()?;
            turn.summary_asked();
            let request = compact::summary_request_part(part, words, so_far.as_deref());
            let mut stream = call.start_summary(request);
            match collect(&mut stream, None, Some(&call.cx.compactor)).await {
                Ok(got) => {
                    if got.end.finish == Finish::Cancelled {
                        return Err(call.cancelled());
                    }
                    let text = got.text.trim();
                    if !text.is_empty() {
                        break text.to_owned();
                    }
                    if retried {
                        failed = "the model wrote no summary".to_owned();
                        break 'parts;
                    }
                    retried = true;
                }
                Err(error @ (HostError::Cancelled(_) | HostError::Timeout { .. })) => {
                    return Err(error);
                }
                Err(HostError::ModelFailed {
                    message: Labelled { value, .. },
                }) => {
                    failed = value;
                    break 'parts;
                }
                Err(error) => {
                    failed = format!("{error:?}");
                    break 'parts;
                }
            }
        };
        so_far = Some(written);
        if std::ptr::eq(part, &parts[parts.len() - 1]) {
            return Ok(so_far);
        }
    }
    call.notice(format!(
        "the conversation reached its context limit inside the turn and could not be summarised: \
         {failed}"
    ));
    Ok(None)
}
