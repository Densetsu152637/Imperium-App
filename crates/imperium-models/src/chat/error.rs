//! What a streamed completion returns, and why a call to a model failed.

use super::*;

/// The assembled result of one streamed completion.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    /// Absent when the endpoint does not report usage for streamed responses.
    pub usage: Option<Usage>,
    /// When the first generated text arrived, answer or reasoning. A thinking model streams
    /// its reasoning before the answer and counts it in `completion_tokens`, so generation
    /// speed is measured from here; the reasoning itself is not kept (it is streamed to the
    /// caller as [`StreamDelta::Thinking`]).
    pub first_token: Option<Instant>,
    /// Why the reply ended, from the stream's last choice: `stop`, `tool_calls`, or `length`
    /// when it hit `max_tokens`. Absent when the endpoint does not say.
    pub finish_reason: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("request to the model endpoint failed: {0}")]
    Http(#[from] reqwest::Error),
    /// The model used up what one call may think and never answered; the message says so.
    #[error("{0}")]
    NoAnswer(String),
    #[error("model endpoint returned HTTP {status}: {body}")]
    Status {
        status: u16,
        body: String,
        /// Seconds until the provider says to try again, from `Retry-After` or a
        /// rate-limit reset header.
        retry_after_s: Option<u64>,
    },
    /// The upstream reported an error inside a successfully opened generation stream.
    #[error("{0}")]
    Stream(StreamFailure),
    #[error("could not decode the model's stream: {0}")]
    Decode(String),
    /// The Imperium Cloud gateway refused or failed the call in a way the client reports as it
    /// is, rather than as an HTTP status to retry.
    #[error("{}", .0.message)]
    Cloud(CloudFailure),
}

/// A streamed upstream error. Displaying or debugging it gives only a fixed public message.
pub struct StreamFailure {
    diagnostic: String,
}

impl StreamFailure {
    /// Supplies the diagnostic to local classification without putting it in logs or replies.
    pub fn diagnostic(&self) -> &str {
        &self.diagnostic
    }
}

impl fmt::Display for StreamFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the model endpoint reported an error in its stream")
    }
}

impl fmt::Debug for StreamFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamFailure").finish_non_exhaustive()
    }
}

/// Extracts a bounded diagnostic from an OpenAI-compatible stream's error field.
pub fn stream_failure(error: &serde_json::Value) -> Option<StreamFailure> {
    if error.is_null() {
        return None;
    }
    let detail = error.as_str().map_or_else(
        || {
            ["message", "code", "type"]
                .iter()
                .filter_map(|key| error[*key].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        },
        str::to_owned,
    );
    Some(StreamFailure {
        diagnostic: imperium_api::mask_keys(&detail)
            .chars()
            .take(2000)
            .collect(),
    })
}

/// What kind of refusal or failure the Imperium Cloud gateway gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudFailureKind {
    /// `401`: the key was revoked or is unknown; sign in again. Never retried.
    KeyRevoked,
    /// `402`: the balance or a cloud cap is used up. A budget stop: never retried, never
    /// escalated to another paid model.
    BudgetStop,
    /// `403` (a weaker data policy than the account default) or `451` (no route meets the
    /// request's data policy or region). Reported, never retried with a weaker policy.
    PolicyRefused,
    /// A `409` for an id still in flight did not resolve within the allowed time: the result is
    /// lost and the charge, if any, is booked later by the usage reconciliation.
    ResultLost,
    /// The call was refused before anything was sent (no key, a malformed key, a changed host).
    NotSent,
    /// A `409` for an id the gateway had already run and charged: the first attempt's result was
    /// lost. The caller books the charge (known, or unknown when `charged` is `None`), checks its
    /// budgets again and may make the call once more, which gets a new id.
    ChargedConflict,
    /// The gateway failed after the stream began (or answered something unusable): charged.
    Failed,
}

/// A gateway answer the client reports as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFailure {
    pub kind: CloudFailureKind,
    /// A sentence for the user.
    pub message: String,
    /// What the gateway charged for the calls that ended in this failure (a `request_charged`
    /// conflict, or a stream that failed after it began), to be booked.
    pub charged: Option<Charged>,
    /// The call was (or may have been) charged, but nothing here says by how much: it is booked
    /// as a call of unknown cost, and the usage reconciliation settles it.
    pub cost_unknown: bool,
}

/// The number that follows `before` in `text`.
fn number_after(text: &str, before: &str) -> Option<u64> {
    let tail = text.split(before).nth(1)?;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

impl ModelError {
    /// Whether the provider refused for now (rate or usage limit, overload) rather than for
    /// good, so waiting and retrying can succeed.
    pub fn is_usage_limit(&self) -> bool {
        matches!(
            self,
            ModelError::Status {
                status: 429 | 503 | 529,
                ..
            }
        )
    }

    /// Whether llama.cpp refused because the request does not fit its context ("Context size
    /// has been exceeded" while generating; "request (N tokens) exceeds the available context
    /// size (M tokens)", typed `exceed_context_size_error`, when the prompt alone is too large),
    /// so sending it again smaller, or without the output cap, is worth trying.
    pub fn is_context_overflow(&self) -> bool {
        let text = self.to_string();
        text.contains("Context size has been exceeded") || self.is_prompt_too_large()
    }

    /// Whether the provider refused the prompt alone as larger than the model's context (llama.cpp,
    /// OpenAI-compatible and Anthropic wordings), so only a smaller
    /// prompt helps: dropping the output cap and sending it again would fail the same way.
    pub fn is_prompt_too_large(&self) -> bool {
        let text = self.to_string();
        text.contains("exceed_context_size_error")
            || text.contains("exceeds the available context size")
            || text.contains("context_length_exceeded")
            || text.contains("maximum context length is")
            || text.contains("prompt is too long:")
    }

    /// The context size (`n_ctx`, in tokens) the server reported in a context-overflow refusal,
    /// which is the window it really has; `None` for any other error or a body without it.
    pub fn context_limit(&self) -> Option<u64> {
        let ModelError::Status { body, .. } = self else {
            return None;
        };
        if !self.is_context_overflow() {
            return None;
        }
        let from_json = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|json| {
                let error = json.get("error").unwrap_or(&json);
                error.get("n_ctx")?.as_u64()
            });
        // A plain-text refusal: "... exceeds the available context size (13056 tokens) ...".
        let from_text = || {
            let tail = body.split("context size (").nth(1)?;
            let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u64>().ok()
        };
        // OpenAI-compatible and Anthropic: "maximum context length is N tokens",
        // "prompt is too long: M tokens > N maximum".
        let hosted = || {
            number_after(body, "maximum context length is ")
                .or_else(|| number_after(body.split("prompt is too long:").nth(1)?, "> "))
        };
        from_json
            .or_else(from_text)
            .or_else(hosted)
            .filter(|limit| *limit > 0)
    }

    /// The prompt size, in tokens, the server counted when it refused the prompt as larger than
    /// its context; `None` for any other error or a body without it.
    pub fn refused_prompt_tokens(&self) -> Option<u64> {
        let ModelError::Status { body, .. } = self else {
            return None;
        };
        if !self.is_prompt_too_large() {
            return None;
        }
        let from_json = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|json| {
                let error = json.get("error").unwrap_or(&json);
                error.get("n_prompt_tokens")?.as_u64()
            });
        // A plain-text refusal: "request (24065 tokens) exceeds ...".
        let from_text = || {
            let tail = body.split("request (").nth(1)?;
            let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u64>().ok()
        };
        // Anthropic: "prompt is too long: M tokens > N maximum".
        from_json
            .or_else(from_text)
            .filter(|tokens| *tokens > 0)
            .or_else(|| number_after(body, "prompt is too long: "))
    }

    /// What the gateway charged for a call that failed anyway (a charged `409`, a stream that
    /// failed after it began), which usage and budgets still count.
    pub fn charged(&self) -> Option<Charged> {
        match self {
            ModelError::Cloud(failure) => failure.charged,
            _ => None,
        }
    }

    /// Whether the gateway reported that it had already run and charged this call
    /// ([`CloudFailureKind::ChargedConflict`]).
    pub fn is_charged_conflict(&self) -> bool {
        matches!(
            self,
            ModelError::Cloud(CloudFailure {
                kind: CloudFailureKind::ChargedConflict,
                ..
            })
        )
    }

    /// Whether the call was charged by an amount that is not known.
    pub fn cost_unknown(&self) -> bool {
        matches!(
            self,
            ModelError::Cloud(CloudFailure {
                cost_unknown: true,
                ..
            })
        )
    }

    /// Whether the Imperium Cloud gateway stopped the call for a used-up balance or cap (`402`):
    /// a budget stop, never retried and never moved to another paid model.
    pub fn is_budget_stop(&self) -> bool {
        matches!(
            self,
            ModelError::Cloud(CloudFailure {
                kind: CloudFailureKind::BudgetStop,
                ..
            })
        )
    }

    /// When the provider says to retry, in seconds, if it said.
    pub fn retry_after_s(&self) -> Option<u64> {
        match self {
            ModelError::Status { retry_after_s, .. } => *retry_after_s,
            _ => None,
        }
    }
}

/// Seconds to wait from `Retry-After` (seconds) or common reset headers (seconds, or an RFC
/// 3339 time).
pub(crate) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let names = [
        "retry-after",
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
        "x-ratelimit-reset",
        "anthropic-ratelimit-requests-reset",
        "anthropic-ratelimit-tokens-reset",
    ];
    names
        .iter()
        .filter_map(|name| headers.get(*name)?.to_str().ok())
        .filter_map(parse_wait)
        .max()
}

pub(super) fn parse_wait(value: &str) -> Option<u64> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<f64>() {
        return Some(seconds.ceil().max(0.0) as u64);
    }
    // Durations such as "6m0s" or "1.5s".
    if value.ends_with('s') && value.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        let mut total = 0.0;
        let mut number = String::new();
        for c in value.chars() {
            if c.is_ascii_digit() || c == '.' {
                number.push(c);
                continue;
            }
            let unit = match c {
                'h' => 3600.0,
                'm' => 60.0,
                's' => 1.0,
                _ => return None,
            };
            total += std::mem::take(&mut number).parse::<f64>().ok()? * unit;
        }
        return Some(total.ceil() as u64);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_failure_never_formats_its_private_diagnostic() {
        let error = stream_failure(&json!({"message": "synthetic private diagnostic"})).unwrap();
        assert_eq!(error.diagnostic(), "synthetic private diagnostic");
        let error = ModelError::Stream(error);
        assert!(!error.to_string().contains("synthetic private diagnostic"));
        assert!(!format!("{error:?}").contains("synthetic private diagnostic"));
    }
}
