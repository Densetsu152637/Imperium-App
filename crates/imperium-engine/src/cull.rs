//! Culling: which tool results no longer need to be looked at.
//!
//! Each tool call with its result is a microtask. [`classify`] reads the calls' arguments, the
//! facts the agent recorded about each call in the [`CullBook`] (success, structured search hits,
//! permission denial, a running background command) and each result's bytes with its provenance,
//! and returns the candidates. No signal reads a result's free text, and nothing is rewritten
//! here. A fact that is not known (after a restore) never lets a signal fire.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use imperium_api::ChatMessage;
use serde_json::Value;

use crate::agent::effective_call;
use crate::breakdown::estimate_tokens;

pub(crate) mod point;

/// The newest calls whose results and arguments are never culled.
pub(crate) const KEEP_CALLS: usize = 4;
/// Calls that must follow before a search is consumed or a result has aged.
pub(crate) const AFTER_CALLS: usize = 8;

/// Token sizes, each a fraction of the effective window `W`, clamped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Budgets {
    /// The smallest result worth culling.
    pub(crate) min_item: u64,
    /// The smallest batch worth a rewrite.
    pub(crate) min_batch: u64,
    /// What a culled call's own name, path and stub may still cost.
    pub(crate) call_overhead: u64,
}

impl Budgets {
    pub(crate) fn of(window: u64) -> Self {
        let part = |permille: u64, low: u64, high: u64| {
            (window.saturating_mul(permille) / 1_000).clamp(low, high)
        };
        Budgets {
            min_item: part(5, 32, 200),
            min_batch: part(30, 128, 2_000),
            call_overhead: part(10, 24, 80),
        }
    }
}

/// What replaces a culled item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// Noise: stored best-effort, unlisted.
    Drop,
    /// Information: stored whole and listed before it leaves.
    Index,
    /// A write's argument bodies, stored and listed.
    Elide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    S1,
    S2,
    S3,
    S4,
    S5,
    S6,
    S7,
    S8,
}

/// Where a result came from. Equal bytes with different provenance are not duplicates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct Provenance {
    pub(crate) label: String,
    pub(crate) untrusted: bool,
    pub(crate) local_only: bool,
}

/// What the agent knows about a call beyond the conversation.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallFacts {
    /// Whether it succeeded; `None` when not known.
    pub(crate) ok: Option<bool>,
    /// The paths or URLs a search of Imperium's own listed.
    pub(crate) hits: Vec<String>,
    /// A permission denial.
    pub(crate) denied: bool,
    /// A background command that is still running.
    pub(crate) running: bool,
}

/// A culled microtask. Its id is `m<N>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) class: Class,
    pub(crate) signal: Signal,
    pub(crate) tool: String,
    pub(crate) key: String,
    pub(crate) call_id: String,
}

/// One agent's microtasks: what is known of each call, what was culled, and the thrash guard.
#[derive(Debug, Clone, Default)]
pub(crate) struct CullBook {
    pub(crate) facts: HashMap<String, CallFacts>,
    entries: BTreeMap<u64, Entry>,
    last_id: u64,
    /// Culled keys, with the calls seen at the cull and the re-fetches since.
    culled_keys: HashMap<String, (usize, u8)>,
    protected: BTreeSet<String>,
}

impl CullBook {
    /// Never gives out an id at or below `floor` (the largest the store holds).
    pub(crate) fn raise_floor(&mut self, floor: u64) {
        self.last_id = self.last_id.max(floor);
    }

    /// Records a culled candidate and returns its id. `calls` is the calls made so far.
    pub(crate) fn record(&mut self, candidate: &Candidate, calls: usize) -> u64 {
        self.last_id += 1;
        self.entries.insert(
            self.last_id,
            Entry {
                class: candidate.class,
                signal: candidate.signal,
                tool: candidate.tool.clone(),
                key: candidate.key.clone(),
                call_id: candidate.call_id.clone(),
            },
        );
        self.culled_keys
            .entry(candidate.key.clone())
            .or_insert((calls, 0));
        self.last_id
    }

    pub(crate) fn entry(&self, id: u64) -> Option<&Entry> {
        self.entries.get(&id)
    }

    fn holds(&self, call_id: &str, class: Class) -> bool {
        self.entries.values().any(|entry| {
            entry.call_id == call_id && (entry.class == Class::Elide) == (class == Class::Elide)
        })
    }

    /// A key was fetched again (re-read or recalled) after `calls` calls. Twice within `after`
    /// calls of its cull protects it.
    pub(crate) fn fetched_again(&mut self, key: &str, calls: usize, after: usize) {
        let Some((culled_at, count)) = self.culled_keys.get_mut(key) else {
            return;
        };
        if calls.saturating_sub(*culled_at) > after {
            return;
        }
        *count = count.saturating_add(1);
        if *count >= 2 {
            self.protected.insert(key.to_string());
        }
    }

    /// The open scope ended: the thrash guard's protections end with it.
    pub(crate) fn scope_ended(&mut self) {
        self.protected.clear();
        self.culled_keys.clear();
    }
}

/// TSC13's `done_with`: the calls before message `since` whose ids or keys are not in `keep`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Declared {
    /// The calls of assistant messages from here up to `since` are declared done.
    pub(crate) from: usize,
    pub(crate) since: usize,
    pub(crate) keep: BTreeSet<String>,
}

/// What the agent supplies for a classification.
pub(crate) struct Context<'a> {
    pub(crate) window: u64,
    pub(crate) keep_calls: usize,
    pub(crate) after_calls: usize,
    /// The scope of a message, and the open scope (0: none).
    pub(crate) scope_of: &'a dyn Fn(usize) -> u32,
    pub(crate) open_scope: u32,
    /// Pinned, held by a dependency, already ejected or otherwise kept, by result message.
    pub(crate) kept: &'a dyn Fn(usize) -> bool,
    pub(crate) provenance: &'a dyn Fn(usize) -> Provenance,
    pub(crate) declared: Option<&'a Declared>,
}

/// One item that may leave the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// The result message; for [`Class::Elide`], the assistant message holding the call.
    pub(crate) message: usize,
    /// The call's place in its assistant message.
    pub(crate) part: usize,
    pub(crate) class: Class,
    pub(crate) signal: Signal,
    pub(crate) tokens: u64,
    pub(crate) key: String,
    pub(crate) tool: String,
    pub(crate) call_id: String,
}

/// Separators, `./` and, on case-insensitive file systems, case do not tell keys apart.
pub(crate) fn normalise(path: &str) -> String {
    let mut path = path.replace('\\', "/");
    while path.contains("/./") {
        path = path.replace("/./", "/");
    }
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_string();
    }
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path
    }
}

struct Call {
    id: String,
    tool: String,
    args: Value,
    key: String,
    assistant: usize,
    part: usize,
    /// The result message and its text.
    result: Option<(usize, String)>,
}

impl Call {
    /// The lines a read covers, as `(first, end)`.
    fn range(&self) -> (u64, u64) {
        let number = |name: &str| self.args.get(name).and_then(Value::as_u64);
        let first = number("offset").unwrap_or(0);
        let end = number("limit").map_or(u64::MAX, |limit| first.saturating_add(limit));
        (first, end)
    }
}

pub(crate) fn key_of(args: &Value) -> String {
    let text = |name: &str| args.get(name).and_then(Value::as_str);
    if let Some(path) =
        text("path").filter(|_| text("pattern").is_none() && text("query").is_none())
    {
        return normalise(path);
    }
    for name in ["pattern", "query", "url", "command", "id"] {
        if let Some(value) = text(name) {
            let path = text("path").map(normalise).unwrap_or_default();
            return format!("{value} {path}").trim_end().to_string();
        }
    }
    args.to_string()
}

fn calls_of(messages: &[ChatMessage]) -> Vec<Call> {
    let mut calls: Vec<Call> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            ChatMessage::Assistant { tool_calls, .. } => {
                for (part, call) in tool_calls.iter().enumerate() {
                    let call = effective_call(call);
                    let args: Value =
                        serde_json::from_str(&call.function.arguments).unwrap_or(Value::Null);
                    calls.push(Call {
                        id: call.id.clone(),
                        tool: call.function.name.clone(),
                        key: key_of(&args),
                        args,
                        assistant: index,
                        part,
                        result: None,
                    });
                }
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                if let Some(call) = calls
                    .iter_mut()
                    .rev()
                    .find(|call| call.id == *tool_call_id && call.result.is_none())
                {
                    call.result = Some((index, content.clone()));
                }
            }
            _ => {}
        }
    }
    calls
}

/// Tells the thrash guard about calls made since the last cull: a culled key fetched again.
pub(crate) fn note_refetches(book: &mut CullBook, messages: &[ChatMessage], new: &[String]) {
    for (at, call) in calls_of(messages).iter().enumerate() {
        if new.contains(&call.id) {
            book.fetched_again(&call.key, at + 1, AFTER_CALLS);
        }
    }
}

const SEARCHES: [&str; 4] = ["grep", "glob", "list_dir", "web_search"];
const LOADERS: [&str; 5] = [
    "update_plan",
    "update_state",
    "context_load",
    "load_skill",
    "tool_search",
];
const BODIES: [&str; 3] = ["content", "old_string", "new_string"];

/// The candidates of `messages`, oldest first: each result and each write's bodies once.
pub(crate) fn classify(
    messages: &[ChatMessage],
    book: &CullBook,
    context: &Context<'_>,
) -> Vec<Candidate> {
    let calls = calls_of(messages);
    let budgets = Budgets::of(context.window);
    let total = calls.len();
    let none = CallFacts::default();
    let facts = |call: &Call| book.facts.get(&call.id).unwrap_or(&none);
    let succeeded = |call: &Call| facts(call).ok == Some(true);

    // The working set: the newest read of every path the open scope used lately.
    let recent: BTreeSet<&str> = calls
        .iter()
        .skip(total.saturating_sub(context.after_calls))
        .filter(|call| (context.scope_of)(call.assistant) == context.open_scope)
        .filter(|call| matches!(call.tool.as_str(), "read_file" | "edit_file" | "write_file"))
        .map(|call| call.key.as_str())
        .collect();
    let working: BTreeSet<usize> = recent
        .iter()
        .filter_map(|key| {
            calls
                .iter()
                .rposition(|call| call.tool == "read_file" && call.key == *key)
        })
        .collect();

    let mut candidates = Vec::new();
    for (at, call) in calls.iter().enumerate() {
        // Never the newest calls, and never a key the thrash guard protects.
        if at + context.keep_calls >= total || book.protected.contains(&call.key) {
            continue;
        }
        let Some((message, content)) = &call.result else {
            continue;
        };
        let later = &calls[at + 1..];
        let own = facts(call);
        let candidate = |class, signal, message, tokens| Candidate {
            message,
            part: call.part,
            class,
            signal,
            tokens,
            key: call.key.clone(),
            tool: call.tool.clone(),
            call_id: call.id.clone(),
        };

        // S8: a consumed write's bodies, never in the newest assistant message with calls.
        if matches!(call.tool.as_str(), "write_file" | "edit_file")
            && own.ok == Some(true)
            && calls
                .last()
                .is_some_and(|last| last.assistant != call.assistant)
            && !book.holds(&call.id, Class::Elide)
            && !(context.kept)(*message)
        {
            let tokens: u64 = BODIES
                .iter()
                .filter_map(|name| call.args.get(name).and_then(Value::as_str))
                .map(estimate_tokens)
                .sum();
            if tokens >= budgets.min_item {
                candidates.push(candidate(Class::Elide, Signal::S8, call.assistant, tokens));
            }
        }

        // What `done_with` covers: the newest calls and the `keep` paths stay, the working
        // set does not.
        let declared = context.declared.is_some_and(|declared| {
            call.assistant >= declared.from
                && call.assistant < declared.since
                && !declared.keep.contains(&call.id)
                && !declared.keep.contains(&call.key)
        });
        let tokens = estimate_tokens(content);
        if tokens < budgets.min_item
            || (context.kept)(*message)
            || own.denied
            || own.running
            || (working.contains(&at) && !declared)
            || LOADERS.contains(&call.tool.as_str())
            || book.holds(&call.id, Class::Drop)
        {
            continue;
        }
        let followed_by_reply = messages[message + 1..]
            .iter()
            .any(|m| matches!(m, ChatMessage::Assistant { .. }));
        let same_scope_or_turn = |next: &Call| {
            (context.scope_of)(next.assistant) == (context.scope_of)(call.assistant)
                || !messages[call.assistant..next.assistant]
                    .iter()
                    .any(|m| matches!(m, ChatMessage::User { .. }))
        };
        let superseded = call.tool == "read_file"
            && later.iter().any(|next| {
                if next.key != call.key || !succeeded(next) {
                    return false;
                }
                match next.tool.as_str() {
                    "edit_file" | "write_file" => true,
                    "read_file" => {
                        let (old, new) = (call.range(), next.range());
                        new.0 <= old.0 && new.1 >= old.1
                    }
                    _ => false,
                }
            });
        let retried = own.ok == Some(false)
            && later.iter().any(|next| {
                next.tool == call.tool
                    && next.key == call.key
                    && succeeded(next)
                    && same_scope_or_turn(next)
            });
        let duplicate = || {
            let provenance = (context.provenance)(*message);
            later.iter().any(|next| {
                next.result.as_ref().is_some_and(|(index, text)| {
                    text == content && (context.provenance)(*index) == provenance
                })
            })
        };
        // Calls that followed, after at least one reply, without using the same key.
        let other_after = later
            .iter()
            .filter(|next| next.assistant != call.assistant && next.key != call.key)
            .count();
        let rerun = call.tool == "run_command"
            && later
                .iter()
                .any(|next| next.tool == call.tool && next.key == call.key);
        let consumed_search = SEARCHES.contains(&call.tool.as_str())
            && later.len() >= context.after_calls
            && later.iter().any(|next| {
                matches!(next.tool.as_str(), "read_file" | "web_fetch")
                    && own.hits.iter().any(|hit| normalise(hit) == next.key)
            });

        let found = if call.tool == "recall_scope" && followed_by_reply {
            Some((Class::Drop, Signal::S7))
        } else if superseded {
            Some((Class::Drop, Signal::S1))
        } else if retried {
            Some((Class::Drop, Signal::S2))
        } else if duplicate() {
            Some((Class::Drop, Signal::S3))
        } else if consumed_search {
            Some((Class::Index, Signal::S4))
        } else if declared {
            Some((Class::Index, Signal::S6))
        } else if followed_by_reply && (rerun || other_after >= context.after_calls) {
            Some((Class::Index, Signal::S5))
        } else {
            None
        };
        if let Some((class, signal)) = found {
            candidates.push(candidate(class, signal, *message, tokens));
        }
    }
    candidates
}

#[cfg(test)]
mod tests;
