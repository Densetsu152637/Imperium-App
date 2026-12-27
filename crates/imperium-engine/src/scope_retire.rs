//! Retirement: an ejected scope outside the budget for retained scopes loses its own assistant
//! and tool-result messages, in whole call groups. User messages, mixed groups, results that may
//! not leave and the latest assistant message stay. The removed summary blocks are placed where
//! the conversation stays valid for every provider and template. Pure; the agent stores what is
//! removed first (`agent/retirement.rs`).

use std::collections::{BTreeSet, HashMap};

use imperium_api::ChatMessage;

use crate::breakdown::{Category, PART_SEPARATOR, Spans, restored_spans};
use crate::instructions;
use crate::scope_eject::SUMMARY_CLOSE;
use crate::scope_store::{CULLED_OPEN, SUMMARY_OPEN};

/// Fraction of the window the spans of retained ejected scopes may take.
pub(crate) const SPAN_BUDGET: f64 = 0.12;
/// Fraction of the window the summary blocks of ejected scopes may take.
pub(crate) const SUMMARY_BUDGET: f64 = 0.08;
/// Above this share of the window both budgets are halved.
pub(crate) const HIGH_WATER: f64 = 0.7;

/// The ids to act on: `sizes` are newest first; the newest always stays, older ones once the
/// budget is spent.
pub(crate) fn over_budget<T: Copy>(sizes: &[(T, u64)], budget: u64) -> Vec<T> {
    let mut used = 0u64;
    let mut over = Vec::new();
    for (n, (id, tokens)) in sizes.iter().enumerate() {
        used = used.saturating_add(*tokens);
        if n > 0 && used > budget {
            over.push(*id);
        }
    }
    over
}

/// The messages of the whole call groups (and lone assistant texts) that belong to one scope.
/// `of_scope` says whether a message is tagged with it, `gone` whether a result's content was
/// already taken out (an ejection stub or summary block).
pub(crate) fn removable(
    messages: &[ChatMessage],
    of_scope: &dyn Fn(usize) -> bool,
    gone: &dyn Fn(&str) -> bool,
) -> BTreeSet<usize> {
    let latest = messages
        .iter()
        .rposition(|message| matches!(message, ChatMessage::Assistant { .. }));
    let mut out = BTreeSet::new();
    for (at, message) in messages.iter().enumerate() {
        let ChatMessage::Assistant { tool_calls, .. } = message else {
            continue;
        };
        if Some(at) == latest {
            continue;
        }
        if tool_calls.is_empty() {
            if of_scope(at) {
                out.insert(at);
            }
            continue;
        }
        let end = at
            + 1
            + messages[at + 1..]
                .iter()
                .take_while(|next| matches!(next, ChatMessage::Tool { .. }))
                .count();
        let whole = end - at - 1 == tool_calls.len()
            && (at + 1..end).all(|index| {
                of_scope(index)
                    && matches!(&messages[index], ChatMessage::Tool { content, .. }
                        if gone(content) || content.starts_with(CULLED_OPEN))
            });
        // Images a tool returned follow its results and would be left without them.
        let images = matches!(messages.get(end), Some(ChatMessage::User { content, .. })
            if content.starts_with(instructions::TOOL_IMAGES_OPEN));
        if whole && !images {
            out.extend(at..end);
        }
    }
    out
}

/// The summary block that opens `text` or sits inside it: the one of scope `name` when given.
pub(crate) fn block_in<'a>(text: &'a str, name: Option<&str>) -> Option<&'a str> {
    let open = match name {
        Some(name) => format!("{SUMMARY_OPEN}{name}\""),
        None => SUMMARY_OPEN.to_string(),
    };
    let start = text.find(&open)?;
    let end = start + text[start..].find(SUMMARY_CLOSE)? + SUMMARY_CLOSE.len();
    Some(&text[start..end])
}

/// What a collapsed block in a user message becomes: the scope index keeps its line.
pub(crate) fn collapsed(name: &str) -> String {
    format!(
        "{SUMMARY_OPEN}{name}\" collapsed=\"true\">recall_scope(id={name}); \
         see the scope index{SUMMARY_CLOSE}"
    )
}

/// The conversation after a removal.
pub(crate) struct Spliced {
    pub(crate) messages: Vec<ChatMessage>,
    pub(crate) spans: HashMap<usize, Spans>,
    /// Where each old message went; `None` when it was removed.
    pub(crate) moved: Vec<Option<usize>>,
}

fn parts_of(spans: &HashMap<usize, Spans>, index: usize, content: &str) -> Spans {
    spans
        .get(&index)
        .cloned()
        .unwrap_or_else(|| restored_spans(content))
}

/// Appends `more` to the user message `content`, keeping its parts.
fn append(content: &mut String, parts: &mut Spans, more: &str, added: &Spans) {
    let offset = content.len() + PART_SEPARATOR.len();
    content.push_str(PART_SEPARATOR);
    content.push_str(more);
    parts.extend(
        added
            .iter()
            .map(|(category, range)| (*category, range.start + offset..range.end + offset)),
    );
}

/// `messages` without `remove`, the summary `block` placed: merged into the first kept user
/// message after the removal; else, after a tool result, a user message for a hosted model and a
/// framed block in that result for a local one; else into or after the message before. Two user
/// messages made neighbours by the removal become one.
pub(crate) fn splice(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    remove: &BTreeSet<usize>,
    block: Option<&str>,
    local: bool,
) -> Spliced {
    let first = remove.first().copied().unwrap_or(messages.len());
    let user_after = (first..messages.len()).find(|index| {
        !remove.contains(index)
            && matches!(&messages[*index], ChatMessage::User { content, .. }
                if !instructions::is_message(&messages[*index]) && !content.is_empty())
    });
    let before = (0..first.min(messages.len()))
        .rev()
        .find(|index| !remove.contains(index));
    let target = user_after.or(before);
    let mut out: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    let mut new_spans: HashMap<usize, Spans> = HashMap::new();
    let mut moved = vec![None; messages.len()];
    let mut cut = false;
    for (index, message) in messages.iter().enumerate() {
        if remove.contains(&index) {
            cut = true;
            continue;
        }
        let mut message = message.clone();
        let mut parts = spans.get(&index).cloned();
        let mut after = None;
        if let Some(block) = block.filter(|_| target == Some(index)) {
            let added: Spans = vec![(Category::Summary, 0..block.len())];
            match &mut message {
                ChatMessage::User { content, .. } => {
                    let mut own = parts_of(spans, index, content);
                    append(content, &mut own, block, &added);
                    parts = Some(own);
                }
                ChatMessage::Tool { content, .. } if local => {
                    content.push_str(PART_SEPARATOR);
                    content.push_str(block);
                    parts = None;
                }
                _ => after = Some((ChatMessage::user(block), added)),
            }
        }
        let joins = cut
            && matches!(message, ChatMessage::User { .. })
            && matches!(out.last(), Some(ChatMessage::User { .. }));
        cut = false;
        if joins {
            let at = out.len() - 1;
            if let (
                Some(ChatMessage::User { content, images }),
                ChatMessage::User {
                    content: more,
                    images: more_images,
                },
            ) = (out.last_mut(), message)
            {
                let mut own = parts_of(&new_spans, at, content);
                let added = parts.unwrap_or_else(|| restored_spans(&more));
                append(content, &mut own, &more, &added);
                images.extend(more_images);
                new_spans.insert(at, own);
                moved[index] = Some(at);
            }
        } else {
            moved[index] = Some(out.len());
            if let Some(parts) = parts {
                new_spans.insert(out.len(), parts);
            }
            out.push(message);
        }
        if let Some((message, added)) = after {
            new_spans.insert(out.len(), added);
            out.push(message);
        }
    }
    Spliced {
        messages: out,
        spans: new_spans,
        moved,
    }
}

#[cfg(test)]
mod tests {
    use imperium_api::{FunctionCall, ToolCall};

    use super::*;

    fn calls(ids: &[&str]) -> ChatMessage {
        ChatMessage::Assistant {
            content: None,
            tool_calls: ids
                .iter()
                .map(|id| ToolCall {
                    id: (*id).into(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: "file_read".into(),
                        arguments: "{}".into(),
                    },
                })
                .collect(),
        }
    }

    fn result(id: &str, content: &str) -> ChatMessage {
        ChatMessage::Tool {
            tool_call_id: id.into(),
            content: content.into(),
        }
    }

    fn said(text: &str) -> ChatMessage {
        ChatMessage::Assistant {
            content: Some(text.into()),
            tool_calls: Vec::new(),
        }
    }

    /// Calls and results pair up, no two user messages touch and a user message comes first.
    fn valid(messages: &[ChatMessage]) {
        assert!(matches!(messages[1], ChatMessage::User { .. }));
        let mut open: Vec<String> = Vec::new();
        let mut user = false;
        for message in messages {
            match message {
                ChatMessage::Tool { tool_call_id, .. } => {
                    let at = open.iter().position(|id| id == tool_call_id).unwrap();
                    open.remove(at);
                }
                _ => assert!(open.is_empty()),
            }
            if let ChatMessage::Assistant { tool_calls, .. } = message {
                open.extend(tool_calls.iter().map(|call| call.id.clone()));
            }
            let now = matches!(message, ChatMessage::User { .. });
            assert!(!(user && now), "two user messages");
            user = now;
        }
    }

    const BLOCK: &str = "<scope-summary id=\"1\" title=\"t\">\ns\n</scope-summary>";
    const STUB: &str = "[ejected: scope 1]";

    fn gone(content: &str) -> bool {
        content == STUB || content.starts_with(SUMMARY_OPEN)
    }

    fn retire(messages: &[ChatMessage], tagged: &[usize], local: bool) -> Vec<ChatMessage> {
        let remove = removable(messages, &|index| tagged.contains(&index), &gone);
        let spliced = splice(messages, &HashMap::new(), &remove, Some(BLOCK), local);
        valid(&spliced.messages);
        spliced.messages
    }

    fn one_long_turn() -> Vec<ChatMessage> {
        vec![
            ChatMessage::System {
                content: "s".into(),
            },
            ChatMessage::user("task"),
            calls(&["a"]),
            result("a", "kept"),
            calls(&["b"]),
            result("b", STUB),
            calls(&["c"]),
            result("c", "new"),
        ]
    }

    #[test]
    fn a_span_inside_one_turn_places_the_summary_by_the_model() {
        let hosted = retire(&one_long_turn(), &[5], false);
        assert_eq!(hosted.len(), 7);
        assert!(matches!(&hosted[4], ChatMessage::User { content, .. } if content == BLOCK));
        let local = retire(&one_long_turn(), &[5], true);
        assert_eq!(local.len(), 6);
        assert!(matches!(&local[3], ChatMessage::Tool { content, .. } if content.ends_with(BLOCK)));
    }

    #[test]
    fn a_span_across_a_user_turn_lands_in_that_message() {
        let messages = vec![
            ChatMessage::System {
                content: "s".into(),
            },
            ChatMessage::user("task"),
            calls(&["a"]),
            result("a", STUB),
            ChatMessage::user("also this"),
            calls(&["b"]),
            result("b", STUB),
            said("done"),
        ];
        let out = retire(&messages, &[3, 6], false);
        assert_eq!(out.len(), 3);
        assert!(matches!(&out[1], ChatMessage::User { content, .. }
            if content.contains("task") && content.contains("also this") && content.contains(BLOCK)));
    }

    #[test]
    fn a_group_shared_by_two_scopes_and_the_latest_one_stay() {
        let mut messages = one_long_turn();
        messages[4] = calls(&["b", "d"]);
        messages.insert(6, result("d", STUB));
        let remove = removable(&messages, &|index| index == 5 || index == 8, &gone);
        assert!(remove.is_empty());
    }

    #[test]
    fn the_newest_stays_whatever_its_size() {
        assert_eq!(over_budget(&[(3, 90), (2, 5), (1, 5)], 96), [1]);
        assert_eq!(over_budget(&[(3, 900)], 10), [] as [i32; 0]);
    }
}
