//! The wire shapes of a streamed reply, and the assembler that turns them into a completion.

use super::*;

/// Error fields take precedence over the success shape. Decoder wording is fixed because
/// serde errors can include the received value, even without the original payload appended.
pub(crate) fn decode_chunk<T: serde::de::DeserializeOwned>(payload: &str) -> Result<T, ModelError> {
    let value: serde_json::Value = serde_json::from_str(payload)
        .map_err(|_| ModelError::Decode("the endpoint sent invalid JSON".to_owned()))?;
    if let Some(error) = stream_failure(&value["error"]) {
        return Err(ModelError::Stream(error));
    }
    serde_json::from_value(value)
        .map_err(|_| ModelError::Decode("the endpoint sent an invalid stream frame".to_owned()))
}

#[cfg(test)]
#[test]
fn invalid_success_fields_cannot_expose_their_values() {
    let invalid = r#"{"choices":"synthetic private choice"}"#;
    for error in [
        decode_chunk::<StreamChunk>(invalid).unwrap_err(),
        decode_chunk::<CompletionChunk>(invalid).unwrap_err(),
    ] {
        assert!(matches!(error, ModelError::Decode(_)));
        assert!(!format!("{error:?} {error}").contains("synthetic private choice"));
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct StreamChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
    #[serde(default)]
    logprobs: Option<WireLogprobs>,
}

/// A chunk's token log probabilities (`choices[].logprobs.content`).
#[derive(Debug, Default, Deserialize)]
struct WireLogprobs {
    #[serde(default)]
    content: Vec<WireTokenLogprob>,
}

#[derive(Debug, Deserialize)]
struct WireTokenLogprob {
    #[serde(default)]
    token: String,
    #[serde(default)]
    logprob: f64,
    #[serde(default)]
    top_logprobs: Vec<WireTopLogprob>,
}

#[derive(Debug, Deserialize)]
struct WireTopLogprob {
    #[serde(default)]
    token: String,
    #[serde(default)]
    logprob: f64,
}

/// A chunk of a raw completion's stream.
#[derive(Debug, Deserialize)]
pub(crate) struct CompletionChunk {
    #[serde(default)]
    choices: Vec<CompletionChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct CompletionChoice {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    finish_reason: Option<String>,
    #[serde(default)]
    logprobs: Option<CompletionLogprobs>,
}

/// The completions route's log probabilities: parallel arrays.
#[derive(Debug, Default, Deserialize)]
struct CompletionLogprobs {
    #[serde(default)]
    tokens: Vec<String>,
    #[serde(default)]
    token_logprobs: Vec<Option<f64>>,
    #[serde(default)]
    top_logprobs: Vec<Option<std::collections::BTreeMap<String, f64>>>,
}

#[derive(Debug, Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    /// A thinking model's reasoning: llama.cpp sends `reasoning_content` (b12180,
    /// `server_chat_msg_diff_to_json_oaicompat`); some OpenAI-compatible services `reasoning`.
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    tool_calls: Vec<ToolCallDelta>,
}

#[derive(Debug, Deserialize)]
struct ToolCallDelta {
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Debug, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
    /// The Imperium Cloud gateway's addition: what the ledger charged, in micro-units of
    /// `currency`.
    #[serde(default)]
    cost_micro: Option<i64>,
    #[serde(default)]
    currency: Option<String>,
}

impl WireUsage {
    fn charge(&self) -> Option<Charged> {
        let currency = match self.currency.as_deref()? {
            "AUD" => BillingCurrency::Aud,
            "USD" => BillingCurrency::Usd,
            _ => return None,
        };
        Some(Charged {
            micro: self.cost_micro?,
            currency,
        })
    }
}

#[derive(Debug, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: u64,
}

/// The `type` of every tool call the Chat Completions API returns.
fn function_kind() -> String {
    "function".to_string()
}

/// Accumulates streamed deltas; tool calls arrive in fragments keyed by index.
#[derive(Debug, Default)]
pub(crate) struct Assembler {
    /// Whether the endpoint's `usage.cost_micro` is the gateway's charge (only the Imperium Cloud
    /// client says so; any other endpoint's figure is ignored).
    pub(crate) trust_charge: bool,
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<Usage>,
    first_token: Option<Instant>,
    finish_reason: Option<String>,
    logprobs: Vec<TokenLogprob>,
}

/// What one chunk carried for display: reasoning and reply text.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Fragments {
    pub(crate) thinking: Option<String>,
    pub(crate) text: Option<String>,
}

impl Assembler {
    /// An assembler that takes the stream's `usage.cost_micro` as the gateway's charge.
    pub(crate) fn trusting_the_charge() -> Self {
        Assembler {
            trust_charge: true,
            ..Assembler::default()
        }
    }

    /// Applies one chunk and returns its reasoning and text fragments, if any.
    pub(crate) fn apply(&mut self, chunk: StreamChunk) -> Fragments {
        if let Some(usage) = chunk.usage {
            let charged = usage.charge().filter(|_| self.trust_charge);
            self.usage = Some(Usage {
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                cache_write_tokens: 0,
                cached_tokens: usage
                    .prompt_tokens_details
                    .map_or(0, |details| details.cached_tokens),
                charged,
                cost_unknown: false,
            });
        }
        let Some(choice) = chunk.choices.into_iter().next() else {
            return Fragments::default();
        };
        if choice.finish_reason.is_some() {
            self.finish_reason = choice.finish_reason;
        }
        if let Some(logprobs) = choice.logprobs {
            self.logprobs.extend(logprobs.content.into_iter().map(|t| {
                TokenLogprob {
                    token: t.token,
                    logprob: t.logprob,
                    top: t
                        .top_logprobs
                        .into_iter()
                        .map(|a| (a.token, a.logprob))
                        .collect(),
                }
            }));
        }
        let delta = choice.delta;
        let generated =
            |text: &Option<String>| text.as_deref().is_some_and(|text| !text.is_empty());
        if generated(&delta.content)
            || generated(&delta.reasoning_content)
            || generated(&delta.reasoning)
        {
            self.first_token.get_or_insert_with(Instant::now);
        }
        for fragment in delta.tool_calls {
            while self.tool_calls.len() <= fragment.index {
                self.tool_calls.push(ToolCall {
                    id: String::new(),
                    kind: function_kind(),
                    function: FunctionCall {
                        name: String::new(),
                        arguments: String::new(),
                    },
                });
            }
            let call = &mut self.tool_calls[fragment.index];
            if let Some(id) = fragment.id {
                call.id = id;
            }
            if let Some(function) = fragment.function {
                call.function
                    .name
                    .push_str(&function.name.unwrap_or_default());
                call.function
                    .arguments
                    .push_str(&function.arguments.unwrap_or_default());
            }
        }
        // A server that sends the same reasoning under both names must not show it twice:
        // `reasoning_content` wins when it has text, else `reasoning`.
        let thinking = delta
            .reasoning_content
            .filter(|text| !text.is_empty())
            .or(delta.reasoning.filter(|text| !text.is_empty()))
            .unwrap_or_default();
        let text = delta.content.filter(|text| !text.is_empty());
        if let Some(text) = &text {
            self.text.push_str(text);
        }
        Fragments {
            thinking: (!thinking.is_empty()).then_some(thinking),
            text,
        }
    }

    /// One chunk of a raw completion: its usage, finish reason, text (returned) and log
    /// probabilities.
    pub(crate) fn apply_completion(&mut self, chunk: CompletionChunk) -> Option<String> {
        if let Some(usage) = chunk.usage {
            self.usage = Some(Usage {
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                cache_write_tokens: 0,
                cached_tokens: usage
                    .prompt_tokens_details
                    .map_or(0, |details| details.cached_tokens),
                charged: None,
                cost_unknown: false,
            });
        }
        let choice = chunk.choices.into_iter().next()?;
        if choice.finish_reason.is_some() {
            self.finish_reason = choice.finish_reason;
        }
        if let Some(logprobs) = choice.logprobs {
            for (i, token) in logprobs.tokens.into_iter().enumerate() {
                let logprob = logprobs
                    .token_logprobs
                    .get(i)
                    .copied()
                    .flatten()
                    .unwrap_or(f64::NEG_INFINITY);
                let top = logprobs
                    .top_logprobs
                    .get(i)
                    .cloned()
                    .flatten()
                    .map(|m| m.into_iter().collect())
                    .unwrap_or_default();
                self.logprobs.push(TokenLogprob {
                    token,
                    logprob,
                    top,
                });
            }
        }
        let text = choice.text.filter(|text| !text.is_empty())?;
        self.first_token.get_or_insert_with(Instant::now);
        self.text.push_str(&text);
        Some(text)
    }

    pub(crate) fn finish(self) -> Completion {
        Completion {
            text: self.text,
            tool_calls: self.tool_calls,
            usage: self.usage,
            first_token: self.first_token,
            finish_reason: self.finish_reason,
        }
    }

    /// [`Assembler::finish`] with the seam's results: the log probabilities when they were
    /// asked for and arrived, and how the schema was enforced.
    pub(crate) fn finish_seam(
        mut self,
        enforced: Option<Enforced>,
        asked_logprobs: bool,
    ) -> SeamCompletion {
        let logprobs = std::mem::take(&mut self.logprobs);
        SeamCompletion {
            completion: self.finish(),
            logprobs: (asked_logprobs && !logprobs.is_empty()).then_some(logprobs),
            enforced,
            effort: None,
            effort_fitted: false,
        }
    }
}
