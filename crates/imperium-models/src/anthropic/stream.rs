//! The events of a streamed Messages reply, assembled into a completion. Facts from
//! platform.claude.com/docs/en, read on 2026-12-27: build-with-claude/streaming,
//! build-with-claude/handling-stop-reasons, api/errors and build-with-claude/prompt-caching
//! (`input_tokens` counts only what no cache held).

use std::collections::HashMap;
use std::time::Instant;

use imperium_api::{FunctionCall, ToolCall, Usage};
use serde_json::{Value, json};

use super::thinking::Placed;
use crate::chat::{Completion, ModelError, StreamDelta, stream_failure};

/// What a refused reply says, so that the turn is not silently empty.
const REFUSED: &str = "[Claude declined to answer this request.]";

/// A decoded reply.
#[derive(Debug)]
pub(super) struct Decoded {
    pub(super) completion: Completion,
    /// The reply's `thinking` and `redacted_thinking` blocks, as they must be sent back.
    pub(super) thinking: Vec<Placed>,
}

/// A content block still open.
enum Block {
    /// The call at this place in `tool_calls`, its input as the start gave it and the JSON
    /// text of the deltas since.
    Tool {
        at: usize,
        start: Value,
        json: String,
    },
    Thinking {
        text: String,
        signature: String,
        after_text: bool,
        calls_before: usize,
    },
    Other,
}

/// The token counts of the stream's usage objects, which are cumulative.
#[derive(Debug, Default)]
struct Tokens {
    input: Option<u64>,
    cache_write: Option<u64>,
    cache_read: Option<u64>,
    output: Option<u64>,
}

impl Tokens {
    fn take(&mut self, usage: &Value) {
        let read = |field: &mut Option<u64>, name: &str| {
            if let Some(count) = usage[name].as_u64() {
                *field = Some(count);
            }
        };
        read(&mut self.input, "input_tokens");
        read(&mut self.cache_write, "cache_creation_input_tokens");
        read(&mut self.cache_read, "cache_read_input_tokens");
        read(&mut self.output, "output_tokens");
    }

    fn usage(&self) -> Option<Usage> {
        let any = [self.input, self.cache_write, self.cache_read, self.output];
        any.iter().any(Option::is_some).then(|| {
            let count = |n: Option<u64>| n.unwrap_or(0);
            Usage {
                prompt_tokens: count(self.input) + count(self.cache_write) + count(self.cache_read),
                completion_tokens: count(self.output),
                cached_tokens: count(self.cache_read),
                cache_write_tokens: count(self.cache_write),
                charged: None,
                cost_unknown: false,
            }
        })
    }
}

#[derive(Default)]
pub(super) struct Decoder {
    text: String,
    tool_calls: Vec<ToolCall>,
    blocks: HashMap<u64, Block>,
    thinking: Vec<Placed>,
    tokens: Tokens,
    first_token: Option<Instant>,
    stop_reason: Option<String>,
}

impl Decoder {
    /// Applies the `data` of one event; `true` once the message is complete. Events and deltas
    /// of kinds not known are ignored, as the API may add them.
    pub(super) fn feed(
        &mut self,
        payload: &str,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> Result<bool, ModelError> {
        // Fixed wording: a parse error can quote the value received.
        let event: Value = serde_json::from_str(payload)
            .map_err(|_| ModelError::Decode("the endpoint sent invalid JSON".to_owned()))?;
        let index = event["index"].as_u64().unwrap_or(0);
        match event["type"].as_str() {
            Some("message_start") => self.tokens.take(&event["message"]["usage"]),
            Some("content_block_start") => {
                self.start(index, &event["content_block"], on_delta);
            }
            Some("content_block_delta") => self.delta(index, &event["delta"], on_delta),
            Some("content_block_stop") => self.stop(index),
            Some("message_delta") => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(reason.to_owned());
                }
                self.tokens.take(&event["usage"]);
            }
            Some("message_stop") => return Ok(true),
            Some("error") => {
                let failure = stream_failure(&event["error"])
                    .or_else(|| stream_failure(&json!("unspecified error")));
                if let Some(failure) = failure {
                    return Err(ModelError::Stream(failure));
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn start(
        &mut self,
        index: u64,
        block: &Value,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) {
        let owned = |name: &str| block[name].as_str().unwrap_or_default().to_owned();
        let open = match block["type"].as_str() {
            Some("text") => {
                self.say(&owned("text"), on_delta);
                Block::Other
            }
            Some("tool_use") => {
                self.generating();
                self.tool_calls.push(ToolCall {
                    id: owned("id"),
                    kind: "function".to_owned(),
                    function: FunctionCall {
                        name: owned("name"),
                        arguments: String::new(),
                    },
                });
                Block::Tool {
                    at: self.tool_calls.len() - 1,
                    start: block["input"].clone(),
                    json: String::new(),
                }
            }
            Some("thinking") => Block::Thinking {
                text: owned("thinking"),
                signature: owned("signature"),
                after_text: !self.text.trim().is_empty(),
                calls_before: self.tool_calls.len(),
            },
            Some("redacted_thinking") => {
                self.thinking.push(Placed {
                    after_text: !self.text.trim().is_empty(),
                    calls_before: self.tool_calls.len(),
                    block: block.clone(),
                });
                Block::Other
            }
            _ => Block::Other,
        };
        self.blocks.insert(index, open);
    }

    fn delta(
        &mut self,
        index: u64,
        delta: &Value,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) {
        let part = |name: &str| delta[name].as_str().unwrap_or_default();
        match delta["type"].as_str() {
            Some("text_delta") => self.say(part("text"), on_delta),
            Some("thinking_delta") => {
                // Empty when the display is omitted; the model is generating all the same.
                self.generating();
                let fragment = part("thinking");
                if let Some(Block::Thinking { text, .. }) = self.blocks.get_mut(&index) {
                    text.push_str(fragment);
                }
                if !fragment.is_empty() {
                    on_delta(StreamDelta::Thinking(fragment));
                }
            }
            Some("signature_delta") => {
                if let Some(Block::Thinking { signature, .. }) = self.blocks.get_mut(&index) {
                    signature.push_str(part("signature"));
                }
            }
            Some("input_json_delta") => {
                if let Some(Block::Tool { json, .. }) = self.blocks.get_mut(&index) {
                    json.push_str(part("partial_json"));
                }
            }
            _ => {}
        }
    }

    fn stop(&mut self, index: u64) {
        match self.blocks.remove(&index) {
            Some(Block::Tool { at, start, json }) => self.arguments(at, &start, json),
            Some(Block::Thinking {
                text,
                signature,
                after_text,
                calls_before,
            }) => self.thinking.push(Placed {
                after_text,
                calls_before,
                block: json!({
                    "type": "thinking",
                    "thinking": text,
                    "signature": signature,
                }),
            }),
            Some(Block::Other) | None => {}
        }
    }

    /// Writes a call's arguments: the text of its deltas, else the input its start gave.
    fn arguments(&mut self, at: usize, start: &Value, json: String) {
        let arguments = if !json.is_empty() {
            json
        } else if start.as_object().is_some_and(|input| !input.is_empty()) {
            start.to_string()
        } else {
            "{}".to_owned()
        };
        self.tool_calls[at].function.arguments = arguments;
    }

    fn generating(&mut self) {
        self.first_token.get_or_insert_with(Instant::now);
    }

    fn say(&mut self, text: &str, on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send)) {
        if !text.is_empty() {
            self.generating();
            self.text.push_str(text);
            on_delta(StreamDelta::Text(text));
        }
    }

    /// The completion, once [`Decoder::feed`] has said the message is complete.
    pub(super) fn finish(
        mut self,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> Result<Decoded, ModelError> {
        // A call cut off by a limit may have no stop event.
        for (_, block) in std::mem::take(&mut self.blocks) {
            if let Block::Tool { at, start, json } = block {
                self.arguments(at, &start, json);
            }
        }
        let finish_reason = match self.stop_reason.take().as_deref() {
            None => None,
            Some("end_turn" | "stop_sequence" | "pause_turn") => Some("stop".to_owned()),
            Some("tool_use") => Some("tool_calls".to_owned()),
            Some("max_tokens" | "model_context_window_exceeded" | "server_timeout") => {
                Some("length".to_owned())
            }
            Some("refusal") => {
                self.tool_calls.clear();
                let notice = if self.text.is_empty() {
                    REFUSED.to_owned()
                } else {
                    format!("\n\n{REFUSED}")
                };
                self.say(&notice, on_delta);
                Some("content_filter".to_owned())
            }
            // The documentation says to discard the reply and run none of its calls.
            Some("schema_enforcement_failed") => {
                return Err(ModelError::Decode(
                    "the model's reply did not match its schema".to_owned(),
                ));
            }
            Some(other) => Some(other.to_owned()),
        };
        Ok(Decoded {
            completion: Completion {
                text: self.text,
                tool_calls: self.tool_calls,
                usage: self.tokens.usage(),
                first_token: self.first_token,
                finish_reason,
            },
            thinking: self.thinking,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::DataLines;

    fn blocks(reply: &Decoded) -> Vec<Value> {
        reply.thinking.iter().map(|p| p.block.clone()).collect()
    }

    fn decoded(fixture: &str) -> Decoded {
        let mut decoder = Decoder::default();
        let mut ignore = |_: StreamDelta<'_>| {};
        let mut done = false;
        for payload in DataLines::default().push(fixture.as_bytes()) {
            done = decoder.feed(&payload, &mut ignore).unwrap();
        }
        assert!(done);
        decoder.finish(&mut ignore).unwrap()
    }

    #[test]
    fn thinking_blocks_are_kept_as_they_arrived() {
        let reply = decoded(include_str!("../../tests/fixtures/anthropic/thinking.sse"));
        assert_eq!(
            blocks(&reply),
            [json!({
                "type": "thinking",
                "thinking": "Compare both orders, then add tax.",
                "signature": "EqQBCgIYAhIM1gbcDa9GJwZA2b3hGgxBdjrkzLoky3dl1pkiMOYds",
            })]
        );
        let reply = decoded(include_str!(
            "../../tests/fixtures/anthropic/redacted_thinking.sse"
        ));
        assert_eq!(
            blocks(&reply),
            [json!({ "type": "redacted_thinking", "data": "EmwKAhgBEgy3va3pzix/LafPsn4a" })]
        );
    }
}
