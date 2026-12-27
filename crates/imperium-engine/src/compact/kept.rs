//! What a compaction keeps word for word beside its summary, and what gives way first when the
//! context is small.
//!
//! The order in which text gives way: loaded reference text first (it can be loaded again), then
//! the older messages (the summary stands in for them), then the summary's own length down to
//! [`useful_summary`]. The user's current task, the paths of the files read and changed and the
//! plan never give way: a compaction that cannot keep them with a useful summary is refused.
//!
//! What counts as the user's is decided by origin: the parts recorded for each message say who
//! wrote them, and are stored with the conversation ([`crate::stored`]). Only a message stored
//! without them (by an earlier version, or a subagent's) has its text alone, and is read by the
//! tags the engine leads a message with ([`written_text`]).
//!
//! The task and the paths travel inside the `<conversation-summary>` block, in blocks of their
//! own, so a later compaction (also after a restart) reads them back from the text alone.

use std::cmp::Reverse;
use std::collections::HashMap;

use imperium_api::{ChatMessage, truncate_chars};

use super::{
    BELOW_TRIGGER_PERCENT, ITEM_SEP, MAX_SUMMARY_TOKENS, MIN_SUMMARY_TOKENS, OLD_SUMMARY_INTRO,
    PINNED_CLOSE, PINNED_HEAD, SUMMARY_INTRO, TARGET_PERCENT,
};
use crate::agent::effective_call;
use crate::breakdown::{Category, PART_SEPARATOR, Spans, estimate_tokens, restored_spans};
use crate::instructions;

mod notices;

pub(crate) use notices::notices_block;

/// The most tokens the user's current task keeps, and the share of the budget (one part in this
/// many) it never exceeds. A longer one is shortened in the middle, with a mark.
const TASK_TOKENS: u64 = 4_096;
const TASK_SHARE: u64 = 8;
/// The same for the list of files read and changed; past it the files read longest ago go first.
const FILE_TOKENS: u64 = 512;
const FILE_SHARE: u64 = 32;
/// The shortest summary worth writing on a window with room for one, and the share of the budget
/// (one part in this many) it is on a smaller one.
const USEFUL_SUMMARY_TOKENS: u64 = 256;
const USEFUL_SUMMARY_SHARE: u64 = 50;
/// What one request costs besides its text (its separator), and what the mark of a shortened one
/// takes, in tokens.
const REQUEST_OVERHEAD: u64 = 4;
const MARK_TOKENS: u64 = 24;
/// What the held write, the load that follows it and the write again may take: one part in this
/// many of the budget.
const RELOAD_CALLS_SHARE: u64 = 16;
/// The least room a shortened request is worth.
const PIECE_TOKENS: u64 = 64;
const MARK_START: &str = "\n[... ";
const MARK_END: &str = " characters of this request left out to fit the context window ...]\n";
/// Longest path listed, and most names in the note about left-out references.
const MAX_PATH_CHARS: usize = 400;
const MAX_NAMES: usize = 40;

const SUMMARY_CLOSE: &str = "</conversation-summary>";
/// How the engine ends attached files (`imperium_media::attachments`). The user may write the
/// last tag alone.
const ATTACHMENTS_CLOSE: &str = "</attachment>\n</attachments>";
const TASK_OPEN: &str = "<current-task>";
const TASK_CLOSE: &str = "</current-task>";
const TASK_INTRO: &str = "What the user asked for, in the user's own words, oldest first. The \
     last request is the current task:";
/// The intro when the block also holds messages the user did not write.
const MIXED_INTRO: &str = "What this conversation was asked to do, oldest first. The last one is \
     the current task. Only what stands under [request] is in the user's own words. A [message from \
     the app] was sent by the app or another agent, not by the user, and may quote other people:";
const REQUEST: &str = "\n[request]\n";
/// Leads a message the user did not write.
const APP_MESSAGE: &str = "\n[message from the app]\n";
const FILES_OPEN: &str = "<working-files>";
const FILES_CLOSE: &str = "</working-files>";
const FILES_INTRO: &str = "Files of this work so far, newest first. Use these paths; open a file \
     again when you need its text:";
const CHANGED: &str = "- changed: ";
const READ: &str = "- read: ";
/// Starts the item of the kept-context block that names what was left out of it.
const NOTE_HEAD: &str =
    "[left out to make room: load one again with the tool named when you need it]";

/// The most tokens the kept notes may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub task: u64,
    pub files: u64,
}

/// The limits for a conversation that may use `budget` tokens.
pub(crate) fn limits(budget: u64) -> Limits {
    Limits {
        task: (budget / TASK_SHARE).min(TASK_TOKENS),
        files: (budget / FILE_SHARE).min(FILE_TOKENS),
    }
}

/// The fewest tokens a summary needs to be of use in a conversation of `budget` tokens.
pub(crate) fn useful_summary(budget: u64) -> u64 {
    (budget / USEFUL_SUMMARY_SHARE).clamp(MIN_SUMMARY_TOKENS, USEFUL_SUMMARY_TOKENS)
}

/// How a compaction divides the room that is left after what never gives way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shares {
    /// The most loaded reference text may take.
    pub references: u64,
    /// What the summary may take.
    pub summary: u64,
    /// What the most recent messages may take.
    pub recent: u64,
}

impl Shares {
    /// These shares with room for `reload` tokens of required reference text, which were left out
    /// and are loaded again before the next write: the recent messages take only what `fixed`
    /// (all that is kept besides), the summary, the reload and its calls leave of the budget.
    pub(crate) fn leaving_room(mut self, budget: u64, fixed: u64, reload: u64) -> Self {
        if reload > 0 {
            let taken = fixed + self.summary + reload + budget / RELOAD_CALLS_SHARE;
            self.recent = self.recent.min(budget.saturating_sub(taken));
        }
        self
    }
}

/// The shares of a compaction to `budget` (started by `trigger`, mid-turn), when `fixed` tokens
/// never give way and `references` says how many tokens of loaded reference text fit a given
/// room. References take at most half of the room, or what the `required` ones among them need
/// when that is more (a useful summary's room aside); a third of the rest goes to the summary
/// and what remains to the recent messages. `None` when not even a useful summary fits.
pub(crate) fn shares(
    budget: u64,
    trigger: Option<u64>,
    fixed: u64,
    required: u64,
    references: impl FnOnce(u64) -> u64,
) -> Option<Shares> {
    let useful = useful_summary(budget);
    if fixed + useful > budget {
        return None;
    }
    // Well under the trigger, or the next call would trigger it again.
    let most = trigger.map_or(budget, |trigger| trigger.min(budget)) * BELOW_TRIGGER_PERCENT / 100;
    // Well under the budget, so the conversation can go on; nearer to it when what never gives
    // way would leave no room to work in.
    let usual = (budget * TARGET_PERCENT / 100).min(most);
    let aim = if usual >= fixed + budget / TASK_SHARE {
        usual
    } else {
        most
    };
    let room = aim.saturating_sub(fixed);
    let limit = (room / 2).max(required.min(room.saturating_sub(useful)));
    let free = room.saturating_sub(references(limit).min(limit));
    let summary = (free / 3).clamp(useful, MAX_SUMMARY_TOKENS);
    Some(Shares {
        references: limit,
        summary,
        recent: free.saturating_sub(summary),
    })
}

/// One message the agent was asked to act on: a turn's, one that joined a running turn, or one an
/// earlier compaction kept.
#[derive(Debug)]
struct Request {
    text: String,
    /// The user wrote it; else the app or another agent did.
    own: bool,
    /// The message of the conversation that holds it.
    index: usize,
    steering: bool,
}

/// The requests in `messages`, oldest first, each with who wrote it. The engine's notices are not
/// among them: they are parts of their own ([`Category::Notice`]).
fn requests(messages: &[ChatMessage], spans: &HashMap<usize, Spans>) -> Vec<Request> {
    let mut found = Vec::new();
    for (index, message) in messages.iter().enumerate().skip(1) {
        let ChatMessage::User { content, .. } = message else {
            continue;
        };
        if instructions::is_message(message) {
            continue;
        }
        let recorded = spans.get(&index);
        let (own, from_app) = match recorded {
            Some(spans) => (
                parts(content, spans, Category::User).join("\n\n"),
                parts(content, spans, Category::App).join("\n\n"),
            ),
            None => (written_text(content).to_string(), String::new()),
        };
        // What a small model made of a message goes before it; only the message is kept.
        let message = |text: &str| crate::harness::original_message(text).trim().to_string();
        found.extend(
            carried_requests(summary_part(index, content, recorded))
                .into_iter()
                .chain([(message(&own), true), (message(&from_app), false)])
                .filter(|(text, _)| !text.is_empty())
                .map(|(text, own)| Request {
                    steering: is_steering(&text),
                    text,
                    own,
                    index,
                }),
        );
    }
    found
}

fn is_steering(text: &str) -> bool {
    crate::queue::is_steering_message(&ChatMessage::user(text))
}

/// The recorded parts of `content` of one origin.
fn parts<'a>(content: &'a str, spans: &Spans, origin: Category) -> Vec<&'a str> {
    spans
        .iter()
        .filter(|(category, _)| *category == origin)
        .filter_map(|(_, range)| content.get(range.clone()))
        .collect()
}

/// What the user wrote in a message whose parts are not recorded (a conversation restored after a
/// restart, which stores text only): the tags the engine leads with are all there is to go by. A
/// message may hold a compaction's blocks followed by the preamble of the message they were
/// merged into, so the preamble is taken off until none is left. Attached files end at the last
/// closing tag, so a file that holds one of its own cannot pass for the user's text.
fn written_text(content: &str) -> &str {
    let mut text = content;
    loop {
        let parts = restored_spans(text);
        if parts
            .iter()
            .any(|(category, _)| *category == Category::Attachments)
            && let Some((_, rest)) = text.rsplit_once(ATTACHMENTS_CLOSE)
        {
            text = rest.strip_prefix(PART_SEPARATOR).unwrap_or(rest);
            break;
        }
        let start = parts.last().map_or(0, |(_, range)| range.start);
        if start == 0 {
            break;
        }
        text = &text[start..];
    }
    // The last one: the reports after it cannot hold a steering tag, the user's text may.
    let status = format!(
        "</steering>{PART_SEPARATOR}{}",
        crate::queue::STOPPED_STATUS
    );
    match text.rsplit_once(&status) {
        Some((steering, _)) if is_steering(text) => &text[..steering.len() + "</steering>".len()],
        _ => text,
    }
}

/// The summary an earlier compaction wrote, if message `index` holds it: always the first message
/// after the system prompt, as a part of its own. A block of that name anywhere else (an attached
/// file, the user's text) is only text.
fn summary_part<'a>(index: usize, content: &'a str, recorded: Option<&Spans>) -> &'a str {
    if index != 1 {
        return "";
    }
    let restored;
    let spans = match recorded {
        Some(spans) => spans,
        None => {
            restored = restored_spans(content);
            &restored
        }
    };
    parts(content, spans, Category::Summary)
        .first()
        .copied()
        .unwrap_or_default()
}

/// The inside of the block `open`..`close` that an earlier compaction put into its `summary`. The
/// last one: the engine writes its blocks after the model's text, whose own tags are broken
/// ([`defang`]).
fn carried<'a>(summary: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let inner = &summary[summary.rfind(open)? + open.len()..];
    Some(&inner[..inner.find(close)?])
}

/// The first heading of a request in `text`: where it starts and ends, and whether it says that
/// the user wrote what follows.
fn next_heading(text: &str) -> Option<(usize, usize, bool)> {
    [(REQUEST, true), (APP_MESSAGE, false)]
        .into_iter()
        .filter_map(|(heading, own)| text.find(heading).map(|at| (at, at + heading.len(), own)))
        .min()
}

/// The requests an earlier compaction kept in its `summary`, each with whether the user wrote it.
fn carried_requests(summary: &str) -> Vec<(String, bool)> {
    let Some(inner) = carried(summary, TASK_OPEN, TASK_CLOSE) else {
        return Vec::new();
    };
    let mut rest = inner.strip_suffix('\n').unwrap_or(inner);
    let mut found = Vec::new();
    let mut heading = next_heading(rest);
    while let Some((_, start, own)) = heading {
        rest = &rest[start..];
        heading = next_heading(rest);
        let end = heading.map_or(rest.len(), |(at, _, _)| at);
        found.push((rest[..end].to_string(), own));
    }
    found
}

/// The summary a model wrote, with the tags of the engine's own blocks broken: text it repeats
/// from a tool result cannot pose as the user's request.
pub(crate) fn defang(summary: &str) -> String {
    [TASK_OPEN, FILES_OPEN, notices::NOTICES_OPEN, SUMMARY_CLOSE]
        .iter()
        .fold(summary.to_string(), |text, tag| {
            text.replace(*tag, &tag.replace('<', "\u{2039}"))
        })
}

/// A request's text as the block holds it: only what would close the block or start another
/// request in it is changed.
fn escape(text: &str) -> String {
    // The text follows a line of its own, so its first line can hold a heading too.
    let mut text = format!("\n{text}");
    for heading in [REQUEST, APP_MESSAGE] {
        let heading = heading.trim_end();
        text = text.replace(heading, &heading.replace('[', "\\["));
    }
    text[1..]
        .replace(TASK_OPEN, "<\\current-task>")
        .replace(TASK_CLOSE, "<\\/current-task>")
        .replace(FILES_OPEN, "<\\working-files>")
        .replace(notices::NOTICES_OPEN, "<\\app-notices>")
        .replace(SUMMARY_CLOSE, "<\\/conversation-summary>")
}

/// The requests a compaction keeps, by their place among `all`.
struct Picked<'a> {
    all: &'a [Request],
    /// Where the kept messages start: a request in them needs no copy.
    cut: usize,
    texts: Vec<(usize, String)>,
    left_out: usize,
}

impl Picked<'_> {
    /// The text to copy for request `at` and its tokens; `None` when the conversation keeps it.
    fn copy(&self, at: usize) -> Option<(String, u64)> {
        let request = &self.all[at];
        (request.index < self.cut).then(|| {
            let text = escape(&request.text);
            let tokens = estimate_tokens(&text) + REQUEST_OVERHEAD;
            (text, tokens)
        })
    }

    fn cost(&self, at: usize) -> u64 {
        self.copy(at).map_or(0, |(_, tokens)| tokens)
    }

    /// Keeps request `at` whole and returns what it took; `None` when it is over `room`.
    fn whole(&mut self, at: usize, room: u64) -> Option<u64> {
        let Some((text, tokens)) = self.copy(at) else {
            return Some(0);
        };
        (tokens <= room).then(|| {
            self.texts.push((at, text));
            tokens
        })
    }

    /// Keeps request `at` in `room` tokens, shortened when it is longer, and returns what it
    /// took. With less room than a piece of use it is left out, and counted.
    fn fitted(&mut self, at: usize, room: u64) -> u64 {
        if let Some(tokens) = self.whole(at, room) {
            return tokens;
        }
        if room < PIECE_TOKENS {
            self.left_out += 1;
            return 0;
        }
        let text = shorten_request(&escape(&self.all[at].text), room - REQUEST_OVERHEAD);
        let tokens = estimate_tokens(&text) + REQUEST_OVERHEAD;
        self.texts.push((at, text));
        tokens
    }
}

/// The `<current-task>` block for a compaction that summarises `messages[1..cut]`, in at most
/// about `limit` tokens; empty when the kept messages still hold every request.
///
/// Later words win: what the user added while the agent worked gets its room first (all that the
/// requests before it leave, and at least half of the limit), the newest first. Then comes the
/// latest request, less up to a third held for the ones before it, which it may only add to or
/// correct; then the request before it, the user's own where there is one: messages from the app do
/// not push it out. Each of these is shortened when its room is too small. Older requests follow
/// whole while there is room, the user's first. A message the user did not write stands under a
/// heading that says so.
pub(crate) fn task_block(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    cut: usize,
    limit: u64,
) -> String {
    let all = requests(messages, spans);
    let Some(current) = all
        .iter()
        .rposition(|request| !request.steering)
        .or(all.len().checked_sub(1))
    else {
        return String::new();
    };
    let prior = &all[..current];
    let before = prior
        .iter()
        .rposition(|request| !request.steering && request.own)
        .or_else(|| prior.iter().rposition(|request| !request.steering));
    let mut picked = Picked {
        all: &all,
        cut,
        texts: Vec::new(),
        left_out: 0,
    };
    let earlier = picked.cost(current) + before.map_or(0, |at| picked.cost(at));
    let for_later = limit.saturating_sub(earlier).max(limit / 2);
    let mut room = for_later;
    for at in (current + 1..all.len()).rev() {
        room = room.saturating_sub(picked.fitted(at, room));
    }
    let mut room = limit.saturating_sub(for_later - room);
    let held = (0..current).map(|at| picked.cost(at)).sum::<u64>();
    let held = held.min(room / 3);
    room = room.saturating_sub(picked.fitted(current, room - held));
    if let Some(at) = before {
        room = room.saturating_sub(picked.fitted(at, room));
    }
    for own in [true, false] {
        let older = |at: &usize| Some(*at) != before && all[*at].own == own;
        for at in (0..current).rev().filter(older) {
            let Some(tokens) = picked.whole(at, room) else {
                break;
            };
            room -= tokens;
        }
    }
    let Picked {
        texts, left_out, ..
    } = picked;
    render_task(&all, texts, left_out)
}

/// The `<current-task>` block that holds `texts` (each with its place among `all`), oldest
/// first, and says how many requests were `left_out`. Empty without any text.
fn render_task(all: &[Request], mut texts: Vec<(usize, String)>, left_out: usize) -> String {
    if texts.is_empty() {
        return String::new();
    }
    texts.sort_by_key(|(at, _)| *at);
    let mixed = all.iter().any(|request| !request.own);
    let texts: String = texts
        .iter()
        .map(|(at, text)| {
            let heading = if all[*at].own { REQUEST } else { APP_MESSAGE };
            format!("{heading}{text}")
        })
        .collect();
    let (intro, whose) = if mixed {
        (MIXED_INTRO, "these")
    } else {
        (TASK_INTRO, "the user's")
    };
    let note = if left_out == 0 {
        String::new()
    } else {
        format!("\n({left_out} of {whose} messages were left out to fit.)")
    };
    format!("{TASK_OPEN}\n{intro}{note}{texts}\n{TASK_CLOSE}")
}

/// The `<current-task>` block for a drop of `messages[1..cut]` that no model summarises
/// ([`super::ladder`]): every message the user wrote in them, word for word, the ones an earlier
/// compaction kept included. Nothing of the user's is shortened or left out: when their
/// messages need more than `cap` tokens the block is refused, with what they need. Messages the
/// app or another agent sent take what room is left, the newest first, shortened or left out
/// (and counted) like in [`task_block`]. Empty when the kept messages still hold every request.
pub(crate) fn task_block_whole(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    cut: usize,
    cap: u64,
) -> Result<String, u64> {
    let all = requests(messages, spans);
    let mut picked = Picked {
        all: &all,
        cut,
        texts: Vec::new(),
        left_out: 0,
    };
    let own: Vec<usize> = (0..all.len()).filter(|at| all[*at].own).collect();
    let needed: u64 = own.iter().map(|at| picked.cost(*at)).sum();
    if needed > cap {
        return Err(needed);
    }
    for at in own {
        // Within the cap as a whole, so each one fits.
        let _ = picked.whole(at, u64::MAX);
    }
    let mut room = cap - needed;
    for at in (0..all.len()).rev().filter(|at| !all[*at].own) {
        room = room.saturating_sub(picked.fitted(at, room));
    }
    let Picked {
        texts, left_out, ..
    } = picked;
    Ok(render_task(&all, texts, left_out))
}

/// The text an earlier compaction's summary block opens with, in the first message after the
/// system prompt: what a model wrote, or the record of a drop ([`super::ladder::drop_record`]),
/// without the blocks the engine put after it. Empty when the conversation has no summary.
pub(crate) fn earlier_summary<'a>(
    messages: &'a [ChatMessage],
    spans: &HashMap<usize, Spans>,
) -> &'a str {
    let Some(ChatMessage::User { content, .. }) = messages.get(1) else {
        return "";
    };
    let block = summary_part(1, content, spans.get(&1));
    let Some(inner) = block
        .strip_prefix(SUMMARY_INTRO)
        .or_else(|| block.strip_prefix(OLD_SUMMARY_INTRO))
    else {
        return "";
    };
    // The engine's blocks follow the text, whose own tags are broken ([`defang`]).
    let end = [
        TASK_OPEN,
        FILES_OPEN,
        notices::NOTICES_OPEN,
        "<loaded-tools>",
        SUMMARY_CLOSE,
    ]
    .iter()
    .filter_map(|tag| inner.find(*tag))
    .min()
    .unwrap_or(inner.len());
    inner[..end].trim()
}

/// `text` in at most about `limit` tokens: its start and its end, with a mark between them that
/// says how much is missing, what an earlier compaction took out of it included.
fn shorten_request(text: &str, limit: u64) -> String {
    let (start, end, gone) = split_mark(text);
    let (starts, ends) = (start.chars().count(), end.chars().count());
    let total = if gone == 0 { starts } else { starts + ends };
    let tokens = estimate_tokens(text).max(1);
    let share = total as u64 * limit.saturating_sub(MARK_TOKENS) / tokens;
    let mut keep = usize::try_from(share).unwrap_or(total).min(total);
    loop {
        let tail = (keep / 3).min(ends);
        let head = (keep - tail).min(starts);
        let missing = gone + total - head - tail;
        let first: String = start.chars().take(head).collect();
        let last: String = end.chars().skip(ends - tail).collect();
        let short = format!("{first}{MARK_START}{missing}{MARK_END}{last}");
        if keep == 0 || estimate_tokens(&short) <= limit {
            return short;
        }
        keep = keep * 4 / 5;
    }
}

/// The start and the end of a request around the mark an earlier compaction left in it, and how
/// many characters that one took out; the whole text twice and 0 without a mark.
fn split_mark(text: &str) -> (&str, &str, usize) {
    text.split_once(MARK_END)
        .and_then(|(before, end)| {
            let (start, count) = before.rsplit_once(MARK_START)?;
            Some((start, end, count.parse().ok()?))
        })
        .unwrap_or((text, text, 0))
}

/// The files `messages` read and changed, oldest use first: from the calls that worked, and from
/// the list an earlier compaction kept.
fn files(messages: &[ChatMessage], spans: &HashMap<usize, Spans>) -> Vec<(String, bool)> {
    let mut found: Vec<(String, bool)> = Vec::new();
    let mut note = |path: &str, changed: bool| {
        let path = path.trim();
        if path.is_empty()
            || path.chars().count() > MAX_PATH_CHARS
            || path.contains(|c: char| c.is_control() || c == '<' || c == '>')
        {
            return;
        }
        let known = found.iter().position(|(seen, _)| seen == path);
        let before = known.is_some_and(|at| found.remove(at).1);
        found.push((path.to_string(), changed || before));
    };
    let mut calls: HashMap<&str, (String, bool)> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            ChatMessage::User { content, .. } => {
                let summary = summary_part(index, content, spans.get(&index));
                let lines = carried(summary, FILES_OPEN, FILES_CLOSE).unwrap_or_default();
                for line in lines.lines().rev() {
                    if let Some(path) = line.strip_prefix(CHANGED) {
                        note(path, true);
                    } else if let Some(path) = line.strip_prefix(READ) {
                        note(path, false);
                    }
                }
            }
            ChatMessage::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    let inner = effective_call(call);
                    let changed = match inner.function.name.as_str() {
                        "read_file" => false,
                        "write_file" | "edit_file" | "move_file" | "move_text" => true,
                        _ => continue,
                    };
                    let path = serde_json::from_str::<serde_json::Value>(&inner.function.arguments)
                        .ok()
                        .and_then(|value| {
                            let path = value
                                .get("path")
                                .or_else(|| value.get("destination"))
                                .or_else(|| value.get("target"))?;
                            path.as_str().map(str::to_string)
                        });
                    if let Some(path) = path {
                        calls.insert(&call.id, (path, changed));
                    }
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                if !content.starts_with("error")
                    && let Some((path, changed)) = calls.get(tool_call_id.as_str())
                {
                    note(path, *changed);
                }
            }
            ChatMessage::System { .. } => {}
        }
    }
    found
}

/// The `<working-files>` block: the files read and changed in `messages`, the changed ones first
/// and each kind newest first, in at most about `limit` tokens. Empty when there are none.
pub(crate) fn files_block(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    limit: u64,
) -> String {
    let files = files(messages, spans);
    if files.is_empty() {
        return String::new();
    }
    let mut room = limit.saturating_sub(estimate_tokens(FILES_INTRO) + 2 * REQUEST_OVERHEAD);
    let mut lines = String::new();
    let mut listed = 0;
    let changed = files.iter().rev().filter(|(_, changed)| *changed);
    let read = files.iter().rev().filter(|(_, changed)| !changed);
    for (path, changed) in changed.chain(read) {
        let line = format!("{}{path}\n", if *changed { CHANGED } else { READ });
        let tokens = estimate_tokens(&line);
        if tokens > room {
            break;
        }
        room -= tokens;
        lines.push_str(&line);
        listed += 1;
    }
    if listed < files.len() {
        lines.push_str(&format!(
            "({} more left out to fit)\n",
            files.len() - listed
        ));
    }
    format!("{FILES_OPEN}\n{FILES_INTRO}\n{lines}{FILES_CLOSE}")
}

/// Everything kept word for word in a compaction that summarises `messages[1..cut]`: the task,
/// then the files.
pub(crate) fn notes(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    cut: usize,
    limits: Limits,
) -> String {
    join(&[
        &task_block(messages, spans, cut, limits.task),
        &files_block(messages, spans, limits.files),
    ])
}

/// The parts that are not empty, a blank line between them.
pub(crate) fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The loaded reference text a compaction carries over, after some of it gave way.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct References {
    /// The kept-context block; empty when nothing is carried.
    pub text: String,
    /// The names of what this compaction left out, as the note in the block lists them.
    pub dropped: Vec<String>,
    /// The `context_load` references among them.
    pub dropped_references: Vec<String>,
    /// Whether a skill's instructions, or an instruction file, were among them: they may be
    /// loaded again.
    pub dropped_skill: bool,
    pub dropped_instructions: bool,
}

impl References {
    pub(crate) fn tokens(&self) -> u64 {
        estimate_tokens(&self.text)
    }
}

/// The kinds of piece in the kept-context block, the last to give way first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Manifest,
    /// A project's instruction file.
    Instructions,
    Skill,
    /// One reference `context_load` returned.
    Reference,
}

const LOADED_OPEN: &str = "<loaded reference=\"";
const LOADED_CLOSE: &str = "\n</loaded>\n";
const FILE_OPEN: &str = "<instruction-file path=\"";

fn kind(piece: &str) -> Kind {
    if piece.starts_with("<context-manifest") {
        Kind::Manifest
    } else if piece.starts_with(FILE_OPEN) {
        Kind::Instructions
    } else if piece.starts_with(LOADED_OPEN) {
        Kind::Reference
    } else {
        Kind::Skill
    }
}

/// `text`, of a skill or an instruction file, with what would read as a loaded reference broken:
/// only `context_load` and the engine's own part of a turn's message hold those.
pub(crate) fn without_references(text: &str) -> String {
    text.replace(LOADED_OPEN, "<\\loaded reference=\"")
}

/// The value of the attribute that `open` ends in, at the start of `piece`.
fn attribute<'a>(piece: &'a str, open: &str) -> Option<&'a str> {
    piece.strip_prefix(open)?.split('"').next()
}

/// The reference a piece holds, when `context_load` returned it.
fn reference(piece: &str) -> Option<&str> {
    attribute(piece, LOADED_OPEN)
}

/// The line that names `piece` in the note, with the tool that loads it again.
fn name(piece: &str) -> Option<String> {
    match kind(piece) {
        Kind::Manifest => None,
        Kind::Instructions => {
            attribute(piece, FILE_OPEN).map(|path| format!("- read_file: {path}"))
        }
        Kind::Reference => reference(piece).map(|name| format!("- context_load: {name}")),
        Kind::Skill => {
            let first = piece.lines().find(|line| !line.trim().is_empty());
            let title = first.unwrap_or_default().trim_start_matches(['#', ' ']);
            let title = title.strip_prefix("Skill: ").unwrap_or(title);
            Some(format!("- load_skill: {}", truncate_chars(title, 80)))
        }
    }
}

/// The items of a [`super::pinned_context`] block.
fn items(pinned: &str) -> Vec<&str> {
    pinned
        .strip_prefix(PINNED_HEAD)
        .and_then(|inner| inner.strip_suffix(PINNED_CLOSE))
        .map(|inner| inner.split(ITEM_SEP).collect())
        .unwrap_or_default()
}

/// The parts of an item that can give way on their own: each reference of a `context_load`
/// result, or of the ones a Ratio turn placed in its message. The words around those (which say
/// that they are there, or that one could not be loaded) are left out. Any other item is one.
fn pieces(item: &str) -> Vec<&str> {
    let Some(first) = item
        .starts_with(LOADED_OPEN)
        .then_some(0)
        .or_else(|| item.find(&format!("\n{LOADED_OPEN}")).map(|at| at + 1))
        .filter(|_| !item.starts_with("<context-manifest") && !item.starts_with(FILE_OPEN))
    else {
        return vec![item];
    };
    let mut found = Vec::new();
    let mut rest = &item[first..];
    while rest.starts_with(LOADED_OPEN) {
        let end = rest
            .find(LOADED_CLOSE)
            .map_or(rest.len(), |at| at + LOADED_CLOSE.len());
        found.push(&rest[..end]);
        rest = &rest[end..];
        if !rest.starts_with(LOADED_OPEN)
            && let Some(at) = rest.find(&format!("\n{LOADED_OPEN}"))
        {
            rest = &rest[at + 1..];
        }
    }
    found
}

/// The references whose text a [`super::pinned_context`] block holds.
pub(crate) fn held_references(pinned: &str) -> Vec<&str> {
    items(pinned)
        .into_iter()
        .flat_map(pieces)
        .filter_map(reference)
        .collect()
}

/// The references `result` holds, as `context_load` returned it.
pub(crate) fn loaded_names(result: &str) -> Vec<&str> {
    pieces(result).into_iter().filter_map(reference).collect()
}

/// Whether `result`, as `context_load` returned it, holds any of the `references`.
pub(crate) fn holds_any(result: &str, references: &[String]) -> bool {
    pieces(result)
        .into_iter()
        .filter_map(reference)
        .any(|name| references.iter().any(|wanted| wanted == name))
}

/// The tokens the `required` references take in `pinned`.
pub(crate) fn required_tokens(pinned: &str, required: &[String]) -> u64 {
    items(pinned)
        .into_iter()
        .flat_map(pieces)
        .filter(|piece| reference(piece).is_some_and(|name| required.iter().any(|r| r == name)))
        .map(|piece| estimate_tokens(piece) + REQUEST_OVERHEAD)
        .sum()
}

/// `pinned` (a [`super::pinned_context`] block) cut to about `room` tokens. The `required`
/// references are kept before everything else, in the order the manifest lists them. Of the rest,
/// what `context_load` returned gives way first, then skills, then instruction files, and the
/// manifest last; within a kind the oldest first. The block names what was left out, now or by an
/// earlier compaction, so the agent can load it again; a name goes once its text is back.
pub(crate) fn fit_references(pinned: &str, room: u64, required: &[String]) -> References {
    let (notes, items): (Vec<&str>, Vec<&str>) = items(pinned)
        .into_iter()
        .partition(|item| item.starts_with(NOTE_HEAD));
    if notes.is_empty() && estimate_tokens(pinned) <= room {
        return References {
            text: pinned.to_string(),
            ..References::default()
        };
    }
    let pieces: Vec<&str> = items.into_iter().flat_map(pieces).collect();
    let rank = |piece: &str| {
        reference(piece)
            .and_then(|name| required.iter().position(|wanted| wanted == name))
            .unwrap_or(usize::MAX)
    };
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by_key(|&at| (rank(pieces[at]), kind(pieces[at]), Reverse(at)));
    let mut left = room;
    let mut keep = vec![false; pieces.len()];
    for at in order {
        let tokens = estimate_tokens(pieces[at]) + REQUEST_OVERHEAD;
        if tokens <= left {
            left -= tokens;
            keep[at] = true;
        }
    }
    let mut out = References::default();
    let mut kept: Vec<&str> = Vec::new();
    for (piece, keep) in pieces.iter().zip(keep) {
        if keep {
            kept.push(piece);
            continue;
        }
        out.dropped.extend(name(piece));
        out.dropped_references
            .extend(reference(piece).map(str::to_string));
        out.dropped_skill |= kind(piece) == Kind::Skill;
        out.dropped_instructions |= kind(piece) == Kind::Instructions;
    }
    let back: Vec<String> = kept.iter().filter_map(|piece| name(piece)).collect();
    let mut missing: Vec<&str> = Vec::new();
    let earlier = notes.iter().flat_map(|note| note.lines().skip(1));
    for name in out.dropped.iter().map(String::as_str).chain(earlier) {
        if !missing.contains(&name) && !back.iter().any(|kept| kept == name) {
            missing.push(name);
        }
    }
    missing.truncate(MAX_NAMES);
    let note = format!("{NOTE_HEAD}\n{}", missing.join("\n"));
    if !missing.is_empty() {
        kept.push(&note);
    }
    if !kept.is_empty() {
        out.text = format!("{PINNED_HEAD}{}{PINNED_CLOSE}", kept.join(ITEM_SEP));
    }
    out
}

#[cfg(test)]
mod tests;
