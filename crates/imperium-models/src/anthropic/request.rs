//! A request as the Messages API takes it. Facts from platform.claude.com/docs/en, read on
//! 2026-12-27: agents-and-tools/tool-use/handle-tool-calls (tool results come first in one user
//! message), build-with-claude/vision (image blocks), and
//! build-with-claude/thinking/reference/tool-use (forced tool use and budget thinking do not
//! mix).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use imperium_api::{ChatMessage, Effort, ToolCall, ToolSpec};
use serde_json::{Value, json};

use super::models::{self, Model, Thinking};
use super::thinking::{self, History, Kept, Key};
use crate::chat::{ChatRequest, ModelError, ReplyLimit, add_thinking, budget_of};
use crate::seam::ToolChoice;

/// The reply limit of a model the table does not know.
const UNKNOWN_MAX_TOKENS: u32 = 32_000;
/// Room for the answer beside the budget in the limit sent after a refusal of a higher one.
const LEAST_ROOM: u32 = 8_000;
/// What an assistant message with neither text nor a tool call says.
const NO_ANSWER: &str = "(no answer)";
/// What a user message with neither text nor an image says: empty text blocks are refused.
const NO_TEXT: &str = "(empty message)";
/// The image types the API takes.
const IMAGE_TYPES: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/webp"];

/// A request body, and what it carries of the effort asked for.
#[derive(Debug)]
pub(super) struct Built {
    pub(super) body: Value,
    /// The level `output_config.effort` names.
    pub(super) effort: Option<String>,
    /// Another level was sent, or none of the effort was.
    pub(super) effort_fitted: bool,
    /// The replies whose thinking blocks are in the body.
    pub(super) replayed: Vec<Key>,
    /// The body sets `block_binding`, so the beta header goes with it.
    pub(super) drops_blocks: bool,
}

/// The body of a streamed Messages request. `limit` chooses the reply limit of a request that
/// has none of its own. The thinking blocks kept for `replay_from`, a base URL, are put back;
/// with `None`, none are.
pub(super) fn build(
    request: ChatRequest<'_>,
    tool_choice: Option<&ToolChoice>,
    limit: ReplyLimit,
    replay_from: Option<&str>,
) -> Result<Built, ModelError> {
    let model = models::lookup(request.model);
    let Conversation {
        mut system,
        mut messages,
        replies,
    } = conversation(request.messages, replay_from)?;
    // A tool loop goes on while the last message answers tool calls. Budget thinking is left
    // out of one whose thinking blocks are not all at hand: the API then serves the request
    // with thinking off instead of refusing a turn that lacks its blocks.
    let continuing = messages.last().is_some_and(has_results);
    let lacks_blocks = continuing && !turn_is_whole(&messages, &replies, request.model);
    let mut body = json!({
        "model": request.model,
        "max_tokens": max_tokens(&request, &model, limit),
        "stream": true,
    });
    // Prompt caching (platform.claude.com/docs/en/build-with-claude/prompt-caching) only where
    // tools are offered: an agent loop sends its prefix again, while a title or a classifier
    // would pay the write and never read it.
    let cached = !request.tools.is_empty();
    if cached {
        body["cache_control"] = json!({ "type": "ephemeral" });
    }
    if cached && let Some(last) = system.last_mut() {
        last["cache_control"] = json!({ "type": "ephemeral" });
    }
    if !system.is_empty() {
        body["system"] = Value::Array(system);
    }
    let mut forced = false;
    if !request.tools.is_empty() {
        body["tools"] = request.tools.iter().map(tool).collect();
        if let Some(choice) = tool_choice {
            let choice = choice_of(choice, &model);
            forced = matches!(choice["type"].as_str(), Some("any" | "tool"));
            body["tool_choice"] = choice;
        }
    }
    let mut effort_fitted = false;
    let mut named = None;
    if let Some(asked) = request.effort {
        if model.supports_effort {
            let level = match asked {
                Effort::Max if !model.supports_max => Effort::High,
                level => level,
            };
            effort_fitted = level != asked;
            named = Some(level.as_str().to_owned());
            body["output_config"] = json!({ "effort": level.as_str() });
        }
        match model.thinking {
            Thinking::Adaptive => {
                body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
            }
            Thinking::Budget if forced || lacks_blocks => {
                effort_fitted |= named.is_none();
            }
            Thinking::Budget => add_thinking(&mut body, asked, limit),
        }
    }
    // Blocks go back only where the request thinks.
    let mut replayed = Vec::new();
    if body.get("thinking").is_some() || model.thinks_by_default {
        for reply in replies {
            if let Some((key, kept)) = reply.kept
                && !kept.blocks.is_empty()
            {
                put_back(&mut messages[reply.at], &kept);
                replayed.push(key);
            }
        }
    }
    // Imperium edits history and loads tools mid-session, which fails the prefix check of these
    // models, so the API is asked to drop what no longer fits instead of refusing the request.
    let drops_blocks = !replayed.is_empty() && model.preserves_thinking;
    if drops_blocks {
        if body.get("thinking").is_none() {
            body["thinking"] = json!({ "type": "adaptive" });
        }
        body["thinking"]["block_binding"] = json!({ "prefix_mismatch_behavior": "drop_block" });
    }
    body["messages"] = Value::Array(messages);
    Ok(Built {
        body,
        effort: named,
        effort_fitted,
        replayed,
        drops_blocks,
    })
}

fn has_results(message: &Value) -> bool {
    message["content"]
        .as_array()
        .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
}

/// Whether the turn a tool loop continues has its thinking: every reply of it with a call is
/// kept, of this model, and the first of them thought.
fn turn_is_whole(messages: &[Value], replies: &[Replied], model: &str) -> bool {
    let start = messages
        .iter()
        .rposition(|message| message["role"] == "user" && !has_results(message))
        .map_or(0, |at| at + 1);
    let mut turn = replies.iter().filter(|reply| reply.at >= start).peekable();
    turn.peek()
        .and_then(|reply| reply.kept.as_ref())
        .is_some_and(|(_, kept)| !kept.blocks.is_empty())
        && turn.all(|reply| {
            reply
                .kept
                .as_ref()
                .is_some_and(|(_, kept)| kept.model == model)
        })
}

/// Puts a reply's blocks where they stood between its text and its calls.
fn put_back(message: &mut Value, kept: &Kept) {
    let Some(content) = message["content"].as_array_mut() else {
        return;
    };
    let text = content.first().is_some_and(|block| block["type"] == "text");
    let rest = content.len();
    for (inserted, placed) in kept.blocks.iter().enumerate() {
        let at = usize::from(placed.after_text && text) + placed.calls_before;
        content.insert(at.min(rest) + inserted, placed.block.clone());
    }
}

/// `max_tokens`, which the API requires.
fn max_tokens(request: &ChatRequest<'_>, model: &Model, limit: ReplyLimit) -> u32 {
    if let Some(own) = request.max_tokens {
        return own;
    }
    match limit {
        ReplyLimit::Most => model.max_output.unwrap_or(UNKNOWN_MAX_TOKENS),
        ReplyLimit::Least => (LEAST_ROOM + request.effort.map_or(0, budget_of))
            .min(model.max_output.unwrap_or(u32::MAX)),
    }
}

fn tool(spec: &ToolSpec) -> Value {
    let mut tool = json!({ "name": spec.name, "input_schema": spec.parameters });
    if !spec.description.is_empty() {
        tool["description"] = json!(spec.description);
    }
    tool
}

/// The seam's tool choice. A model that refuses a forced call is left to decide.
fn choice_of(choice: &ToolChoice, model: &Model) -> Value {
    match choice {
        ToolChoice::None => json!({ "type": "none" }),
        ToolChoice::Required if model.forced_tool_ok => json!({ "type": "any" }),
        ToolChoice::Named(name) if model.forced_tool_ok => {
            json!({ "type": "tool", "name": name })
        }
        ToolChoice::Auto | ToolChoice::Required | ToolChoice::Named(_) => {
            json!({ "type": "auto" })
        }
    }
}

fn mask(text: &str) -> String {
    imperium_api::mask_keys(text).into_owned()
}

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": mask(text) })
}

/// A history as the API takes it.
struct Conversation {
    system: Vec<Value>,
    messages: Vec<Value>,
    replies: Vec<Replied>,
}

/// An assistant message at `at`, with what is kept of the reply it was.
struct Replied {
    at: usize,
    kept: Option<(Key, Arc<Kept>)>,
}

/// The system blocks and the messages. Every system message, wherever it is, joins `system`;
/// consecutive user turns, tool results among them, become one message, results first.
fn conversation(
    history: &[ChatMessage],
    replay_from: Option<&str>,
) -> Result<Conversation, ModelError> {
    let mut system = Vec::new();
    let mut replies = Vec::new();
    let mut before = History::default();
    let mut messages: Vec<Value> = Vec::new();
    let mut ids = Ids::default();
    for message in history {
        match message {
            ChatMessage::System { content } => {
                if !content.trim().is_empty() {
                    system.push(text_block(content));
                }
            }
            ChatMessage::User { content, images } => {
                let mut blocks = images
                    .iter()
                    .map(|url| image_block(url))
                    .collect::<Result<Vec<_>, _>>()?;
                if !content.trim().is_empty() {
                    blocks.push(text_block(content));
                }
                if blocks.is_empty() {
                    blocks.push(text_block(NO_TEXT));
                }
                push_user(&mut messages, blocks);
            }
            ChatMessage::Assistant {
                content,
                tool_calls,
            } => {
                let mut blocks = Vec::new();
                if let Some(text) = content.as_deref().filter(|text| !text.trim().is_empty()) {
                    blocks.push(text_block(text));
                }
                ids.new_turn();
                blocks.extend(tool_calls.iter().map(|call| tool_use(&mut ids, call)));
                if blocks.is_empty() {
                    blocks.push(text_block(NO_ANSWER));
                }
                let kept = replay_from.and_then(|base_url| {
                    let key = match tool_calls.first() {
                        Some(call) => Key::call(base_url, &call.id),
                        None => Key::text(base_url, &before, content.as_deref()?),
                    };
                    thinking::kept(&key).map(|kept| (key, kept))
                });
                replies.push(Replied {
                    at: messages.len(),
                    kept,
                });
                messages.push(json!({ "role": "assistant", "content": blocks }));
            }
            ChatMessage::Tool {
                tool_call_id,
                content,
            } => {
                let mut block = json!({
                    "type": "tool_result",
                    "tool_use_id": ids.result(tool_call_id),
                });
                if !content.is_empty() {
                    block["content"] = json!(mask(content));
                }
                push_user(&mut messages, vec![block]);
            }
        }
        before.add(message);
    }
    Ok(Conversation {
        system,
        messages,
        replies,
    })
}

fn push_user(messages: &mut Vec<Value>, blocks: Vec<Value>) {
    // A result cannot follow text in a message, so it starts a new one there.
    let result = blocks
        .first()
        .is_some_and(|block| block["type"] == "tool_result");
    if let Some(last) = messages.last_mut()
        && last["role"] == "user"
        && let Some(content) = last["content"].as_array_mut()
        && (!result || content.iter().all(|block| block["type"] == "tool_result"))
    {
        content.extend(blocks);
        return;
    }
    messages.push(json!({ "role": "user", "content": blocks }));
}

fn tool_use(ids: &mut Ids, call: &ToolCall) -> Value {
    let arguments = mask(&call.function.arguments);
    let input = if arguments.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str::<Value>(&arguments)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({ "arguments": arguments }))
    };
    json!({
        "type": "tool_use",
        "id": ids.call(&call.id),
        "name": call.function.name,
        "input": input,
    })
}

/// The ids of the calls, which another provider may have made in characters the API refuses,
/// left empty or repeated: each is rewritten the same way on the call and on its result, and no
/// two calls share one.
#[derive(Default)]
struct Ids {
    used: HashSet<String>,
    /// The calls of the latest assistant message that have no result yet, by their own id.
    open: HashMap<String, VecDeque<String>>,
}

impl Ids {
    fn new_turn(&mut self) {
        self.open.clear();
    }

    fn call(&mut self, own: &str) -> String {
        let base = if own.is_empty() {
            "call".to_owned()
        } else {
            sanitized(own)
        };
        let mut id = base.clone();
        let mut next = 1;
        while self.used.contains(&id) {
            next += 1;
            id = format!("{base}_{next}");
        }
        self.used.insert(id.clone());
        self.open
            .entry(own.to_owned())
            .or_default()
            .push_back(id.clone());
        id
    }

    fn result(&mut self, own: &str) -> String {
        self.open
            .get_mut(own)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| {
                if own.is_empty() {
                    "call".to_owned()
                } else {
                    sanitized(own)
                }
            })
    }
}

fn sanitized(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The image block of a `data:` URL. Only base64 data of a type the API takes is sent.
fn image_block(url: &str) -> Result<Value, ModelError> {
    let (media_type, data) = url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(','))
        .and_then(|(head, data)| {
            let mut parts = head.split(';');
            let media_type = parts.next()?.to_ascii_lowercase();
            parts
                .any(|part| part == "base64")
                .then_some((media_type, data))
        })
        .ok_or_else(|| not_sent("an image is not a base64 data URL"))?;
    if !IMAGE_TYPES.contains(&media_type.as_str()) {
        return Err(not_sent(
            "an image is not JPEG, PNG, GIF or WebP, which are the types Claude takes",
        ));
    }
    Ok(json!({
        "type": "image",
        "source": { "type": "base64", "media_type": media_type, "data": data },
    }))
}

/// A request that is not sent, as the refusal the server would give it: it is not retried.
fn not_sent(why: &str) -> ModelError {
    ModelError::Status {
        status: 400,
        body: format!("the request was not sent: {why}"),
        retry_after_s: None,
    }
}

#[cfg(test)]
#[path = "request_tests.rs"]
mod tests;
