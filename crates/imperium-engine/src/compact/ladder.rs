//! The context guarantee: what gives way, in which order, so that a request always fits its
//! model's context window with room for the reply.
//!
//! Before every model call the conversation is checked against the window less the reply's
//! reserve ([`room`]). When it is over, the steps run in this order, each only as far as needed:
//!
//! 1. stale results of repeatable tools are cleared ([`super::stale_results`]);
//! 2. older messages are summarised by a model, a bounded number of times a turn
//!    ([`may_summarise`], [`stalled`]);
//! 3. tool results give way as stubs, oldest tool round first, the current turn's included
//!    ([`trim_rounds`]); references `context_load` returned give way as a stub that names them;
//! 4. the oldest whole rounds are dropped and one record takes their place, which keeps what the
//!    user wrote word for word ([`drop_cut`], [`drop_record`]);
//! 5. results of the newest round are cut to their first lines and the path of a saved copy
//!    ([`newest_results`], [`head_notice`]);
//! 6. when what cannot give way is still too large, nothing is sent ([`Blocked`]).
//!
//! Steps 3 and 4 aim below the limit, at [`Room::target`], so the next call does not start them
//! again. Everything here is pure: the agent applies the results (see `Agent::fit_without_model`),
//! and a Ratio turn can use the same functions on its own message list.

use std::collections::HashMap;
use std::path::Path;

use imperium_api::{ChatMessage, truncate_chars};

use super::{
    BELOW_TRIGGER_PERCENT, CLEARED_PREFIX, CONTEXT_LOAD, MIN_CLEAR_CHARS, OFFLOAD_MARKERS,
    PINNED_TOOLS, REPLY_RESERVE_PERCENT, StaleResult, can_cut, kept, stub,
};
use crate::agent::effective_call;
use crate::breakdown::estimate_tokens;
use crate::instructions;

/// Summary calls one turn may make.
pub(crate) const MAX_SUMMARY_CALLS: u32 = 3;
/// Summaries of one turn that may fail, or free too little ([`stalled`]), before the turn goes
/// on with the steps that need no model.
pub(crate) const MAX_SUMMARY_FAILURES: u32 = 2;
/// A compaction that frees less than this share of the conversation, in percent, made no real
/// progress.
pub(crate) const MIN_FREED_PERCENT: u64 = 10;
/// The share of the room a request may use, in percent, that the user's own messages may take
/// in the record of a drop. Past it nothing is dropped: the turn is blocked instead.
pub(crate) const USER_MESSAGES_PERCENT: u64 = 30;
/// Characters of a result of the newest round kept when it has to be cut, and the fewest a
/// second cut leaves.
pub(crate) const NEWEST_HEAD_CHARS: usize = 1_200;
pub(crate) const MIN_HEAD_CHARS: usize = 200;
/// Most characters of an earlier summary a drop's record carries on.
const EARLIER_SUMMARY_CHARS: usize = 8_000;

/// What a request may take of a context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Room {
    pub window: u64,
    /// The most a request may be estimated at: the window less the reply's reserve.
    pub limit: u64,
    /// What trimming and dropping shrink the conversation to.
    pub target: u64,
}

/// The tokens of `window` held back for the reply: the fixed share
/// ([`REPLY_RESERVE_PERCENT`]), or `headroom` when the model's runtime reserves less for a reply
/// than that (0 when it does not say). A summary starts earlier than this on a local model
/// ([`super::trigger_tokens`] leaves the whole of its reply cap free); this is what no request
/// may go below, so a small window is not blocked by a reply cap as large as itself.
pub(crate) fn reply_reserve(window: u64, headroom: u64) -> u64 {
    let share = (window * REPLY_RESERVE_PERCENT).div_ceil(100);
    if headroom == 0 {
        share
    } else {
        headroom.min(share)
    }
}

/// The room of `window` for a model whose runtime reserves `headroom` tokens for a reply (0
/// when it does not say).
/// `trigger` is where a mid-turn summary starts, when summaries are on: the target lies below
/// it, so a trim does not leave the conversation where the next call would summarise.
pub(crate) fn room(window: u64, headroom: u64, trigger: Option<u64>) -> Room {
    let limit = window.saturating_sub(reply_reserve(window, headroom));
    let from = trigger.map_or(limit, |trigger| trigger.min(limit));
    Room {
        window,
        limit,
        target: from * BELOW_TRIGGER_PERCENT / 100,
    }
}

/// Whether a turn that made `calls` summary calls, of which `failures` attempts failed or
/// stalled, may ask for another summary.
pub(crate) fn may_summarise(calls: u32, failures: u32) -> bool {
    calls < MAX_SUMMARY_CALLS && failures < MAX_SUMMARY_FAILURES
}

/// Whether a compaction from `before` to `after` tokens freed too little to count as progress
/// ([`MIN_FREED_PERCENT`]).
pub(crate) fn stalled(before: u64, after: u64) -> bool {
    before.saturating_sub(after) * 100 < before * MIN_FREED_PERCENT
}

/// Where the newest tool round starts: the last assistant message, whose calls and results (and
/// whatever joined the conversation after them) the model has not answered yet. Nothing from
/// there on gives way before step 5. 1 when no assistant message exists.
pub(crate) fn newest_round_start(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .rposition(|message| matches!(message, ChatMessage::Assistant { .. }))
        .unwrap_or(1)
        .max(1)
}

/// Where the current turn starts: the last message the user (or the app) opened a turn with.
fn current_turn_start(messages: &[ChatMessage]) -> usize {
    messages
        .iter()
        .rposition(|message| {
            matches!(message, ChatMessage::User { .. })
                && !instructions::is_message(message)
                && !crate::queue::is_steering_message(message)
                && !crate::queue::is_background_notice(message)
        })
        .unwrap_or(0)
}

/// The tool rounds in `messages`: the assistant messages that called tools.
pub(crate) fn rounds_in(messages: &[ChatMessage]) -> u64 {
    messages
        .iter()
        .filter(|message| {
            matches!(message, ChatMessage::Assistant { tool_calls, .. } if !tool_calls.is_empty())
        })
        .count() as u64
}

/// The stub that stands in for a `context_load` result that held `names`.
fn reference_stub(names: &[&str]) -> String {
    let listed: String = names
        .join(", ")
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '<' | '>'))
        .take(400)
        .collect();
    format!(
        "{CLEARED_PREFIX}{CONTEXT_LOAD} {listed} \u{2014} released to make room; load it again \
         with {CONTEXT_LOAD} when you need it]"
    )
}

/// What is left of a saved result's notice when its preview gives way: the lines that say where
/// the whole result is. `None` when `notice` has no preview to give up.
fn notice_header(notice: &str) -> Option<&str> {
    notice
        .split_once(FIRST_LINES)
        .map(|(header, _)| header)
        .filter(|header| !header.trim().is_empty())
}

/// How a saved result's notice opens its preview ([`crate::spill::notice`]).
const FIRST_LINES: &str = "\n--- first lines ---\n";

/// Step 3: the tool results before the newest round that give way as stubs, oldest first,
/// until `need` tokens are freed or none is left. Unlike [`super::trim_results`] this reaches
/// into the current turn, so one instruction followed by many tool calls can still be fitted.
///
/// What stays: the newest round ([`newest_round_start`]), what `held` says to leave (the
/// user's pins), `load_skill` results, a `context_load` result that holds one of the `required`
/// references, errors, short results and pointers to content stored elsewhere. A `context_load`
/// result of an earlier turn becomes a stub that names its references; with
/// `current_references` those of the current turn do too. A saved result's notice keeps the
/// lines that name its file. Only contents change, so every call keeps its result.
pub(crate) fn trim_rounds(
    messages: &[ChatMessage],
    need: u64,
    ejected: &dyn Fn(&str) -> bool,
    held: &dyn Fn(usize) -> bool,
    required: &[String],
    current_references: bool,
) -> Vec<StaleResult> {
    let newest = newest_round_start(messages);
    let turn = current_turn_start(messages);
    let mut calls: HashMap<&str, (String, String)> = HashMap::new();
    let mut freed = 0u64;
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate().take(newest).skip(1) {
        if freed >= need {
            break;
        }
        match message {
            ChatMessage::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    let inner = effective_call(call);
                    calls.insert(
                        &call.id,
                        (
                            inner.function.name.clone(),
                            inner.function.arguments.clone(),
                        ),
                    );
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                let Some((name, arguments)) = calls.get(tool_call_id.as_str()) else {
                    continue;
                };
                if held(index) || content.starts_with(CLEARED_PREFIX) || ejected(content) {
                    continue;
                }
                let stub = if name.as_str() == CONTEXT_LOAD {
                    let names = kept::loaded_names(content);
                    if names.is_empty()
                        || (index >= turn && !current_references)
                        || kept::holds_any(content, required)
                    {
                        continue;
                    }
                    reference_stub(&names)
                } else if PINNED_TOOLS.contains(&name.as_str()) {
                    continue;
                } else if crate::spill::is_notice(content) {
                    match notice_header(content) {
                        Some(header) => header.to_string(),
                        None => continue,
                    }
                } else if content.len() < MIN_CLEAR_CHARS
                    || content.starts_with("error")
                    || OFFLOAD_MARKERS
                        .iter()
                        .any(|marker| content.contains(marker))
                {
                    continue;
                } else {
                    stub(name, arguments)
                };
                let gain = estimate_tokens(content).saturating_sub(estimate_tokens(&stub));
                if gain > 0 {
                    freed += gain;
                    out.push(StaleResult {
                        index,
                        stub,
                        freed_tokens: gain,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Step 4: where the kept part starts when the oldest whole rounds are dropped. `tokens` holds
/// each message's size; the kept tail is the longest that fits `room` together with the results
/// kept out of the dropped part (`pinned`: what the result at an index costs to keep, 0 when it
/// is not kept). The newest round is always kept, whatever its size, and a cut never falls
/// between a call and its result. `None` when nothing but the user's own messages stands before
/// the newest round.
pub(crate) fn drop_cut(
    messages: &[ChatMessage],
    tokens: &[u64],
    room: u64,
    pinned: &dyn Fn(usize) -> u64,
) -> Option<usize> {
    let newest = newest_round_start(messages);
    let all: u64 = (1..messages.len()).map(pinned).sum();
    let mut tail = 0u64;
    let mut in_tail = 0u64;
    let mut cut = None;
    for at in (2..messages.len()).rev() {
        tail += tokens.get(at).copied().unwrap_or(0);
        in_tail += pinned(at);
        if at > newest {
            continue;
        }
        if at < newest && tail + all.saturating_sub(in_tail) > room {
            break;
        }
        if can_cut(messages, at) {
            cut = Some(at);
        }
    }
    // Dropping must take more than the user's messages with it: those are copied into the
    // record, so a drop of them alone frees nothing.
    cut.filter(|cut| {
        messages[1..*cut]
            .iter()
            .any(|message| !matches!(message, ChatMessage::User { .. }))
    })
}

/// What drops removed from a conversation so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Dropped {
    pub messages: u64,
    pub rounds: u64,
    pub tokens: u64,
}

const DROP_HEAD: &str = "[older messages dropped] The harness removed ";
const DROP_MESSAGES: &str = " earlier messages (";
const DROP_ROUNDS: &str = " tool rounds, about ";
const DROP_TOKENS: &str = " tokens) ";
const DROP_REST: &str = "to fit the context window. No model summarised them: their tool results \
     and the assistant's words are gone. What the user wrote and the files of this work are kept \
     below, word for word. Read a file or run a command again before you rely on anything that \
     is not shown here.";
const EARLIER_INTRO: &str = "\n\nA summary a model wrote before that:\n";

/// The record a drop left in `summary` (the prose of an earlier summary block), and the summary
/// a model wrote before it, if the record carries one.
fn earlier_drop(summary: &str) -> Option<(Dropped, &str)> {
    let rest = summary.trim_start().strip_prefix(DROP_HEAD)?;
    let (messages, rest) = rest.split_once(DROP_MESSAGES)?;
    let (rounds, rest) = rest.split_once(DROP_ROUNDS)?;
    let (tokens, rest) = rest.split_once(DROP_TOKENS)?;
    let dropped = Dropped {
        messages: messages.parse().ok()?,
        rounds: rounds.parse().ok()?,
        tokens: tokens.parse().ok()?,
    };
    let earlier = rest
        .split_once(EARLIER_INTRO)
        .map_or("", |(_, earlier)| earlier.trim());
    Some((dropped, earlier))
}

/// The record that stands in for dropped rounds, as the text of the summary block: how much
/// was removed (`now`, added to what the record of an earlier drop in `earlier` counted), and
/// the summary a model wrote before any drop, carried on within a limit. `earlier` is the prose
/// of the summary block the conversation began with, empty when it had none. Returns the record
/// and the totals it names.
pub(crate) fn drop_record(now: Dropped, earlier: &str) -> (String, Dropped) {
    let (before, summary) = match earlier_drop(earlier) {
        Some((before, summary)) => (before, summary),
        None => (Dropped::default(), earlier.trim()),
    };
    let total = Dropped {
        messages: before.messages + now.messages,
        rounds: before.rounds + now.rounds,
        tokens: before.tokens + now.tokens,
    };
    let mut record = format!(
        "{DROP_HEAD}{}{DROP_MESSAGES}{}{DROP_ROUNDS}{}{DROP_TOKENS}{DROP_REST}",
        total.messages, total.rounds, total.tokens
    );
    if !summary.is_empty() {
        record.push_str(EARLIER_INTRO);
        record.push_str(&truncate_chars(summary, EARLIER_SUMMARY_CHARS));
    }
    (record, total)
}

/// The chat entry for one drop: why it happened and how much it removed.
pub(crate) fn drop_notice(now: Dropped, cause: &str) -> String {
    format!(
        "dropped the {} oldest messages ({} tool rounds, about {} tokens) because {cause}; what \
         you wrote and the list of files are kept in a note at the start of the conversation, \
         the dropped tool results are gone",
        now.messages, now.rounds, now.tokens
    )
}

/// A result of the newest round to cut: the message, and the tool that returned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cut {
    pub index: usize,
    pub tool: String,
}

/// Step 5: the results of the newest round (from `from` on) to cut to their first lines, the
/// largest first, until about `need` tokens are freed. A result stays whole when `held` says so
/// (the user's pins), when it is a loaded skill or holds one of the `required` references, or
/// when it is no longer than twice `head_chars` (cutting it would free next to nothing).
pub(crate) fn newest_results(
    messages: &[ChatMessage],
    from: usize,
    need: u64,
    head_chars: usize,
    held: &dyn Fn(usize) -> bool,
    required: &[String],
) -> Vec<Cut> {
    let mut names: HashMap<&str, String> = HashMap::new();
    let mut found: Vec<(Cut, u64)> = Vec::new();
    for (index, message) in messages.iter().enumerate().skip(from.max(1)) {
        match message {
            ChatMessage::Assistant { tool_calls, .. } => {
                for call in tool_calls {
                    names.insert(&call.id, effective_call(call).function.name.clone());
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                let Some(name) = names.get(tool_call_id.as_str()) else {
                    continue;
                };
                let stays = held(index)
                    || content.starts_with(CLEARED_PREFIX)
                    || content.chars().count() <= head_chars * 2
                    || (name.as_str() == CONTEXT_LOAD && kept::holds_any(content, required))
                    || (name.as_str() != CONTEXT_LOAD && PINNED_TOOLS.contains(&name.as_str()));
                if !stays {
                    let cut = Cut {
                        index,
                        tool: name.clone(),
                    };
                    found.push((cut, estimate_tokens(content)));
                }
            }
            _ => {}
        }
    }
    found.sort_by_key(|(cut, tokens)| (std::cmp::Reverse(*tokens), cut.index));
    // What a cut result still takes: its first lines and the sentence that names the file.
    let left = (head_chars as u64).div_ceil(3) + 80;
    let mut freed = 0u64;
    let mut out = Vec::new();
    for (cut, tokens) in found {
        if freed >= need {
            break;
        }
        freed += tokens.saturating_sub(left);
        out.push(cut);
    }
    out
}

/// What the conversation keeps of a result of the newest round that had to be cut: the result
/// of `tool`, in about `head_chars` characters. A `context_load` result becomes the stub that
/// names its references. A result that is a saved result's notice already keeps the lines that
/// name its file and a shorter preview. Any other keeps its first and last lines with the path
/// of the copy saved at `saved`; without one (it could not be saved) it says so.
pub(crate) fn head_notice(
    tool: &str,
    content: &str,
    saved: Option<&Path>,
    head_chars: usize,
) -> String {
    if tool == CONTEXT_LOAD {
        let names = kept::loaded_names(content);
        if !names.is_empty() {
            return reference_stub(&names);
        }
    }
    if crate::spill::is_notice(content)
        && let Some((header, preview)) = content.split_once(FIRST_LINES)
    {
        return format!(
            "{header}{FIRST_LINES}{}\n--- the rest of the preview was left out to fit the context \
             window ---",
            truncate_chars(preview, head_chars)
        );
    }
    match saved {
        // The notice's preview is half of its threshold.
        Some(path) => crate::spill::notice(path, content, head_chars * 2),
        None => format!(
            "[result cut to fit the context window: {} characters, of which the first follow. \
             The rest could not be saved; run the call again with a narrower range when you \
             need it.]\n{}",
            content.chars().count(),
            truncate_chars(content, head_chars)
        ),
    }
}

/// Why nothing was sent: what cannot give way does not fit the window.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Blocked {
    /// The system prompt, the tools, what the user wrote and pinned, and the newest round.
    #[error(
        "the conversation (about {tokens} tokens) does not fit this model's {window}-token \
         context window with room for a reply ({limit} tokens can be used), and nothing more \
         can give way: what is left is the system prompt, the tools, your own messages, what \
         you pinned, the loaded rules and skills, and the newest tool results. Nothing was \
         sent. Use a model with a larger context window, release loaded references, or start \
         a new conversation"
    )]
    Fixed {
        tokens: u64,
        window: u64,
        limit: u64,
    },
    /// The user's own messages are more than a drop's record may hold.
    #[error(
        "the conversation does not fit this model's {window}-token context window, and its \
         older part cannot be dropped: your own messages (about {needed} tokens) are more than \
         the {cap} tokens a note of them may take, and they are never dropped. Nothing was \
         sent. Use a model with a larger context window or start a new conversation"
    )]
    UserMessages { needed: u64, cap: u64, window: u64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::test_call;

    fn system() -> ChatMessage {
        ChatMessage::System {
            content: "system".into(),
        }
    }

    fn call(id: &str, name: &str, arguments: &str) -> ChatMessage {
        ChatMessage::Assistant {
            content: None,
            tool_calls: vec![test_call(id, name, arguments)],
        }
    }

    fn calls(ids: &[&str], name: &str) -> ChatMessage {
        ChatMessage::Assistant {
            content: None,
            tool_calls: ids.iter().map(|id| test_call(id, name, "{}")).collect(),
        }
    }

    fn output(id: &str, content: &str) -> ChatMessage {
        ChatMessage::Tool {
            tool_call_id: id.into(),
            content: content.into(),
        }
    }

    fn reply(text: &str) -> ChatMessage {
        ChatMessage::Assistant {
            content: Some(text.into()),
            tool_calls: Vec::new(),
        }
    }

    fn long() -> String {
        "line of a file\n".repeat(80)
    }

    fn reference(name: &str) -> String {
        format!(
            "<loaded reference=\"{name}\">\n{}\n</loaded>\n",
            "A rule of the workflow.\n".repeat(60)
        )
    }

    /// The failure this guarantee exists for: one instruction, then four rounds of the same
    /// turn, each with a large result.
    fn one_instruction() -> Vec<ChatMessage> {
        vec![
            system(),
            ChatMessage::user("Port the parser. Never touch src/generated.rs."),
            call("r1", "read_file", r#"{"path":"a.rs"}"#),
            output("r1", &long()),
            call("c2", "run_command", r#"{"command":"cargo test"}"#),
            output("c2", &long()),
            call("r3", "read_file", r#"{"path":"b.rs"}"#),
            output("r3", &long()),
            call("r4", "read_file", r#"{"path":"c.rs"}"#),
            output("r4", &long()),
        ]
    }

    fn cuts(
        messages: &[ChatMessage],
        from: usize,
        need: u64,
        held: &dyn Fn(usize) -> bool,
        required: &[String],
    ) -> Vec<usize> {
        newest_results(messages, from, need, 200, held, required)
            .into_iter()
            .map(|cut| cut.index)
            .collect()
    }

    fn trimmed(messages: &[ChatMessage], need: u64) -> Vec<usize> {
        trim_rounds(messages, need, &|_| false, &|_| false, &[], false)
            .into_iter()
            .map(|result| result.index)
            .collect()
    }

    /// Every call has its result and every result its call, in order.
    fn paired(messages: &[ChatMessage]) -> bool {
        let mut open: Vec<&str> = Vec::new();
        for message in messages {
            match message {
                ChatMessage::Assistant { tool_calls, .. } => {
                    if !open.is_empty() {
                        return false;
                    }
                    open = tool_calls.iter().map(|call| call.id.as_str()).collect();
                }
                ChatMessage::Tool { tool_call_id, .. } => {
                    let Some(at) = open.iter().position(|id| *id == tool_call_id.as_str()) else {
                        return false;
                    };
                    open.remove(at);
                }
                _ => {
                    if !open.is_empty() {
                        return false;
                    }
                }
            }
        }
        open.is_empty()
    }

    #[test]
    fn the_room_leaves_the_reply_reserve_and_aims_below_the_limit() {
        // A hosted model: the fixed share is held back.
        let hosted = room(10_000, 0, None);
        assert_eq!(hosted.limit, 8_500);
        assert_eq!(hosted.target, 6_800);
        // A local model: the same share, or its reply cap when that is smaller.
        assert_eq!(room(32_768, 8_192, None).limit, 27_852);
        assert_eq!(room(8_192, 8_192, None).limit, 6_963);
        assert_eq!(room(32_768, 512, None).limit, 32_256);
        // The target lies below the summary's trigger, and never above the limit's own.
        assert_eq!(room(10_000, 0, Some(7_000)).target, 5_600);
        assert_eq!(room(10_000, 0, Some(9_500)).target, 6_800);
        for window in [1_u64, 100, 4_096, 200_000] {
            for headroom in [0_u64, 512, 8_192] {
                let room = room(window, headroom, None);
                assert!(room.limit + reply_reserve(window, headroom) <= window);
                assert!(room.target <= room.limit);
            }
        }
    }

    #[test]
    fn summaries_are_bounded_by_calls_and_by_failures() {
        assert!(may_summarise(0, 0));
        assert!(may_summarise(2, 1));
        assert!(!may_summarise(MAX_SUMMARY_CALLS, 0));
        assert!(!may_summarise(2, MAX_SUMMARY_FAILURES));
    }

    #[test]
    fn a_compaction_that_frees_less_than_the_minimum_share_counts_as_stalled() {
        assert!(stalled(10_000, 10_000));
        assert!(stalled(10_000, 12_000));
        assert!(stalled(10_000, 9_001));
        assert!(!stalled(10_000, 9_000));
        assert!(!stalled(10_000, 4_000));
    }

    #[test]
    fn results_of_the_current_turn_give_way_by_round_and_the_newest_round_stays() {
        let messages = one_instruction();
        // The turn-based trim finds nothing: there is one user turn, and it is the recent one.
        assert!(
            super::super::trim_results(&messages, 1, u64::MAX, &|_| false, &|_| false).is_empty()
        );
        // By round, the three older results go, oldest first; the newest stays.
        assert_eq!(trimmed(&messages, u64::MAX), vec![3, 5, 7]);
        assert_eq!(trimmed(&messages, 1), vec![3]);
        assert!(trimmed(&messages, 0).is_empty());
        let mut after = messages.clone();
        for result in trim_rounds(&messages, u64::MAX, &|_| false, &|_| false, &[], false) {
            assert!(result.stub.starts_with(CLEARED_PREFIX));
            if let ChatMessage::Tool { content, .. } = &mut after[result.index] {
                *content = result.stub;
            }
        }
        assert!(paired(&after));
        assert_eq!(after.len(), messages.len());
        assert_eq!(after[1], messages[1], "the instruction is untouched");
        assert_eq!(after[9], messages[9], "the newest round is untouched");
    }

    #[test]
    fn pins_skills_required_rules_and_errors_stay_while_older_results_give_way() {
        let rule = reference("p:rules.md");
        let extra = reference("p:guide.md");
        let messages = vec![
            system(),
            ChatMessage::user("one"),
            call("s", "load_skill", r#"{"name":"pdf"}"#),
            output("s", &long()),
            call("q", "context_load", r#"{"references":["p:rules.md"]}"#),
            output("q", &rule),
            call("x", "context_load", r#"{"references":["p:guide.md"]}"#),
            output("x", &extra),
            call("p", "run_command", r#"{"command":"make"}"#),
            output("p", &long()),
            call("e", "run_command", r#"{"command":"make test"}"#),
            output("e", &format!("error: {}", long())),
            call("o", "read_file", r#"{"path":"a.rs"}"#),
            output("o", &long()),
            reply("done"),
            ChatMessage::user("two"),
            call("n", "read_file", r#"{"path":"b.rs"}"#),
            output("n", &long()),
        ];
        let required = vec!["p:rules.md".to_string()];
        let pinned = |index: usize| index == 9;
        let found = trim_rounds(&messages, u64::MAX, &|_| false, &pinned, &required, false);
        let indices: Vec<usize> = found.iter().map(|result| result.index).collect();
        // The reference that is not required and the ordinary read: nothing else.
        assert_eq!(indices, vec![7, 13]);
        assert!(found[0].stub.contains("p:guide.md"), "{}", found[0].stub);
        assert!(found[0].stub.contains("context_load"));
    }

    #[test]
    fn references_of_earlier_turns_give_way_as_stubs_and_the_current_turns_only_when_asked() {
        let mut messages = vec![system(), ChatMessage::user("one")];
        for name in ["a", "b", "c", "d"] {
            messages.push(call(
                name,
                "context_load",
                &format!(r#"{{"references":["p:{name}.md"]}}"#),
            ));
            messages.push(output(name, &reference(&format!("p:{name}.md"))));
        }
        messages.push(reply("loaded"));
        messages.push(ChatMessage::user("two"));
        messages.push(call("e", "context_load", r#"{"references":["p:e.md"]}"#));
        messages.push(output("e", &reference("p:e.md")));
        messages.push(call("n", "read_file", r#"{"path":"b.rs"}"#));
        messages.push(output("n", &long()));
        let earlier = trimmed(&messages, u64::MAX);
        assert_eq!(earlier, vec![3, 5, 7, 9], "the four earlier loads give way");
        let all: Vec<usize> = trim_rounds(&messages, u64::MAX, &|_| false, &|_| false, &[], true)
            .into_iter()
            .map(|result| result.index)
            .collect();
        assert_eq!(all, vec![3, 5, 7, 9, 13]);
        let stub = &trim_rounds(&messages, 1, &|_| false, &|_| false, &[], false)[0].stub;
        assert!(
            stub.contains("p:a.md") && stub.contains("load it again"),
            "{stub}"
        );
        assert!(estimate_tokens(stub) < 100);
    }

    #[test]
    fn a_saved_results_notice_keeps_the_line_that_names_its_file() {
        let notice =
            crate::spill::notice(Path::new("/s/results/1-run.txt"), &long().repeat(20), 4_000);
        let messages = vec![
            system(),
            ChatMessage::user("one"),
            call("a", "run_command", r#"{"command":"make"}"#),
            output("a", &notice),
            call("b", "read_file", r#"{"path":"b.rs"}"#),
            output("b", &long()),
        ];
        let found = trim_rounds(&messages, u64::MAX, &|_| false, &|_| false, &[], false);
        assert_eq!(found.len(), 1);
        assert!(found[0].stub.contains("1-run.txt"), "{}", found[0].stub);
        assert!(!found[0].stub.contains("line of a file"));
        assert!(crate::spill::is_notice(&found[0].stub));
    }

    #[test]
    fn a_drop_keeps_the_longest_tail_that_fits_and_never_cuts_the_newest_round() {
        let messages = one_instruction();
        let tokens = vec![10; messages.len()];
        let none = |_: usize| 0;
        // Room for two rounds: the two newest stay.
        assert_eq!(drop_cut(&messages, &tokens, 40, &none), Some(6));
        // Room for nothing: the newest round stays all the same.
        assert_eq!(drop_cut(&messages, &tokens, 0, &none), Some(8));
        // Room for all but the first round.
        assert_eq!(drop_cut(&messages, &tokens, 60, &none), Some(4));
        // Room for everything: only the user's message would go, which frees nothing.
        assert_eq!(drop_cut(&messages, &tokens, 1_000, &none), None);
        // A pinned result in the dropped part takes room from the tail.
        let pinned = |index: usize| if index == 3 { 20 } else { 0 };
        assert_eq!(drop_cut(&messages, &tokens, 40, &pinned), Some(8));
        // With only the newest round there is nothing to drop.
        assert_eq!(drop_cut(&messages[..4], &tokens, 0, &none), None);
        assert_eq!(drop_cut(&messages[..2], &tokens, 0, &none), None);
    }

    #[test]
    fn a_cut_never_parts_parallel_calls_from_their_results() {
        let messages = vec![
            system(),
            ChatMessage::user("one"),
            calls(&["a", "b"], "read_file"),
            output("a", &long()),
            output("b", &long()),
            calls(&["c", "d"], "read_file"),
            output("c", &long()),
            output("d", &long()),
        ];
        let tokens = vec![10; messages.len()];
        for room in [0, 10, 20, 30, 40, 50, 60] {
            if let Some(cut) = drop_cut(&messages, &tokens, room, &|_| 0) {
                assert_eq!(cut, 5, "room {room}");
                assert!(paired(&messages[cut..]));
            }
        }
    }

    #[test]
    fn one_record_names_what_was_dropped_and_adds_up_over_drops() {
        let first = Dropped {
            messages: 6,
            rounds: 3,
            tokens: 4_200,
        };
        let (record, total) = drop_record(first, "");
        assert_eq!(total, first);
        assert!(record.starts_with("[older messages dropped]"));
        assert!(record.contains("6 earlier messages (3 tool rounds, about 4200 tokens)"));
        // A second drop reads the first one's record back: one record, with the totals.
        let second = Dropped {
            messages: 4,
            rounds: 2,
            tokens: 1_000,
        };
        let (record, total) = drop_record(second, &record);
        assert_eq!(
            total,
            Dropped {
                messages: 10,
                rounds: 5,
                tokens: 5_200
            }
        );
        assert_eq!(record.matches("[older messages dropped]").count(), 1);
        assert!(record.contains("10 earlier messages (5 tool rounds, about 5200 tokens)"));
    }

    #[test]
    fn a_models_earlier_summary_is_carried_by_the_record_and_survives_another_drop() {
        let now = Dropped {
            messages: 2,
            rounds: 1,
            tokens: 10,
        };
        let (record, _) = drop_record(now, "The agent ported the lexer.\n");
        assert!(
            record.ends_with("A summary a model wrote before that:\nThe agent ported the lexer.")
        );
        let (again, total) = drop_record(now, &record);
        assert_eq!(total.messages, 4);
        assert_eq!(again.matches("The agent ported the lexer.").count(), 1);
        assert_eq!(again.matches("A summary a model wrote").count(), 1);
    }

    #[test]
    fn the_drop_notice_names_the_cause_and_the_amount() {
        let notice = drop_notice(
            Dropped {
                messages: 6,
                rounds: 3,
                tokens: 4_200,
            },
            "no summary could be written",
        );
        assert!(notice.contains("6 oldest messages"), "{notice}");
        assert!(notice.contains("3 tool rounds"), "{notice}");
        assert!(notice.contains("4200 tokens"), "{notice}");
        assert!(
            notice.contains("because no summary could be written"),
            "{notice}"
        );
    }

    #[test]
    fn the_largest_unpinned_results_of_the_newest_round_are_cut_first() {
        let big = long().repeat(8);
        let messages = vec![
            system(),
            ChatMessage::user("one"),
            calls(&["a", "b", "c", "d"], "run_command"),
            output("a", &long()),
            output("b", &big),
            output("c", &big),
            output("d", "short"),
        ];
        let none = |_: usize| false;
        // The need is met by one of the two large ones; ties go to the earlier.
        assert_eq!(cuts(&messages, 2, 1, &none, &[]), vec![4]);
        // A large need takes all that are worth cutting, never the short one.
        assert_eq!(cuts(&messages, 2, u64::MAX, &none, &[]), vec![4, 5, 3]);
        // A pinned result stays whole.
        let pinned = |index: usize| index == 4;
        assert_eq!(cuts(&messages, 2, u64::MAX, &pinned, &[]), vec![5, 3]);
        // Each names the tool whose result it is.
        let found = newest_results(&messages, 2, 1, 200, &none, &[]);
        assert_eq!(found[0].tool, "run_command");
        assert!(cuts(&messages, 2, 0, &none, &[]).is_empty());
    }

    #[test]
    fn a_skill_and_a_required_rule_of_the_newest_round_are_never_cut() {
        let rule = reference("p:rules.md");
        let messages = vec![
            system(),
            ChatMessage::user("one"),
            call("s", "load_skill", r#"{"name":"pdf"}"#),
            output("s", &long().repeat(4)),
            call("q", "context_load", r#"{"references":["p:rules.md"]}"#),
            output("q", &rule),
        ];
        let required = vec!["p:rules.md".to_string()];
        assert!(cuts(&messages, 2, u64::MAX, &|_| false, &required).is_empty());
        // Not required, the reference may go.
        assert_eq!(cuts(&messages, 4, u64::MAX, &|_| false, &[]), vec![5]);
    }

    #[test]
    fn a_cut_result_is_a_head_and_the_path_of_its_saved_copy() {
        let text = (0..400)
            .map(|line| format!("output line {line}\n"))
            .collect::<String>();
        let cut = head_notice(
            "run_command",
            &text,
            Some(Path::new("/s/results/7-run.txt")),
            400,
        );
        assert!(crate::spill::is_notice(&cut), "{cut}");
        assert!(cut.contains("7-run.txt"));
        assert!(cut.contains("output line 0"));
        assert!(cut.chars().count() < 1_200, "{}", cut.chars().count());
        // Cut again, it keeps the path and a shorter preview.
        let again = head_notice("run_command", &cut, None, 100);
        assert!(again.contains("7-run.txt"));
        assert!(again.chars().count() < cut.chars().count());
        // Without a saved copy it says so and still keeps the head.
        let unsaved = head_notice("run_command", &text, None, 200);
        assert!(unsaved.starts_with("[result cut to fit the context window"));
        assert!(unsaved.contains("output line 0"));
        assert!(unsaved.chars().count() < 600);
        // A reference is named, so it can be loaded again.
        let released = head_notice("context_load", &reference("p:guide.md"), None, 200);
        assert!(released.contains("p:guide.md"), "{released}");
    }

    #[test]
    fn a_block_says_that_nothing_was_sent_and_what_to_do() {
        let fixed = Blocked::Fixed {
            tokens: 5_300,
            window: 4_000,
            limit: 3_400,
        }
        .to_string();
        assert!(fixed.contains("does not fit"), "{fixed}");
        assert!(fixed.contains("Nothing was sent"), "{fixed}");
        let user = Blocked::UserMessages {
            needed: 3_000,
            cap: 1_020,
            window: 4_000,
        }
        .to_string();
        assert!(user.contains("never dropped"), "{user}");
        assert!(user.contains("does not fit"), "{user}");
    }
}
