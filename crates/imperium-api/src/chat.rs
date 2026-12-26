//! Conversation types in the OpenAI-compatible Chat Completions wire format.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One message in a conversation, in the Chat Completions wire format. A user message's
/// `images` (as `data:` URLs) are kept beside its text; [`ChatMessage::to_wire`] sends them as
/// `image_url` content parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum ChatMessage {
    /// A system prompt.
    System {
        /// The prompt text.
        content: String,
    },
    /// A message from the user.
    User {
        /// The message text.
        content: String,
        /// Images for a vision model, as `data:image/...;base64,...` URLs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    /// A reply from the model: text, tool calls, or both.
    Assistant {
        /// The reply text, absent when the model only called tools.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        /// The tools the model asked to run.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
    },
    /// The result of a tool call, sent back to the model.
    Tool {
        /// The id of the [`ToolCall`] this answers.
        tool_call_id: String,
        /// The tool's output.
        content: String,
    },
}

/// What an assistant message with neither text nor a tool call says on the wire.
const NO_ANSWER: &str = "(no answer)";

impl ChatMessage {
    /// A user message with text only.
    pub fn user(content: impl Into<String>) -> Self {
        ChatMessage::User {
            content: content.into(),
            images: Vec::new(),
        }
    }

    /// The message as sent to a Chat Completions endpoint: a user message with images has
    /// array content, its text part first, then one `image_url` part per image.
    pub fn to_wire(&self) -> Value {
        match self {
            ChatMessage::User { content, images } if !images.is_empty() => {
                let mut parts = vec![json!({"type": "text", "text": content})];
                parts.extend(
                    images
                        .iter()
                        .map(|url| json!({"type": "image_url", "image_url": {"url": url}})),
                );
                json!({"role": "user", "content": parts})
            }
            // A model may answer with reasoning only, or with nothing, and a stored history
            // may hold such an answer. Servers refuse an assistant message without content or
            // tool calls. It is kept, with a neutral text, because a strict chat template
            // needs the roles to alternate.
            ChatMessage::Assistant {
                content,
                tool_calls,
            } if tool_calls.is_empty()
                && content.as_deref().unwrap_or_default().trim().is_empty() =>
            {
                json!({"role": "assistant", "content": NO_ANSWER})
            }
            message => serde_json::to_value(message).unwrap_or(Value::Null),
        }
    }
}

/// One tool call the model asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The call's id, echoed by the tool message that answers it.
    pub id: String,
    /// The call's type; `"function"` for every call the wire format defines.
    #[serde(rename = "type", default = "function_kind")]
    pub kind: String,
    /// The function to run and its arguments.
    pub function: FunctionCall,
}

fn function_kind() -> String {
    "function".to_string()
}

/// The function a [`ToolCall`] names, with its arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    /// The tool's name.
    pub name: String,
    /// JSON-encoded arguments, exactly as the model produced them.
    pub arguments: String,
}

/// A tool offered to the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// The tool's name.
    pub name: String,
    /// What the tool does, as the model reads it.
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: Value,
}

impl ToolSpec {
    /// The tool as sent in a request's `tools` array.
    pub fn to_wire(&self) -> Value {
        json!({"type": "function", "function": {
            "name": self.name,
            "description": self.description,
            "parameters": self.parameters,
        }})
    }
}

/// Token counts for one model call, with what the gateway charged for it when it did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Tokens in the prompt.
    pub prompt_tokens: u64,
    /// Tokens in the completion.
    pub completion_tokens: u64,
    /// Prompt tokens served from the provider's cache (a subset of `prompt_tokens`).
    pub cached_tokens: u64,
    /// Prompt tokens written into the provider's cache, at its own price (a subset of
    /// `prompt_tokens`, apart from `cached_tokens`).
    pub cache_write_tokens: u64,
    /// What the Imperium Cloud gateway charged for these tokens, when they went through it. The
    /// ledger's charge is the cost: it is recorded and budgeted instead of a local price lookup.
    pub charged: Option<Charged>,
    /// The call went through the gateway and was charged, but the amount is not known (the
    /// stream carried no usage, or one whose cost or currency cannot be read): it is booked as a
    /// call of unknown cost, not as free, and the usage reconciliation settles it.
    pub cost_unknown: bool,
}

/// The billing currency of an Imperium Cloud account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingCurrency {
    /// Australian dollars, shown as `A$`.
    Aud,
    /// US dollars, shown as `US$`.
    Usd,
}

impl BillingCurrency {
    /// The ISO 4217 code.
    pub fn code(self) -> &'static str {
        match self {
            Self::Aud => "AUD",
            Self::Usd => "USD",
        }
    }

    /// The symbol an amount is shown with: `A$` or `US$`, never a bare `$`.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Aud => "A$",
            Self::Usd => "US$",
        }
    }
}

/// An amount the gateway charged, in micro-units (millionths) of the account's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Charged {
    /// The amount, in millionths of a unit of `currency`.
    pub micro: i64,
    /// The currency the amount is in.
    pub currency: BillingCurrency,
}

impl Charged {
    /// The amount in whole units of its currency.
    pub fn amount(&self) -> f64 {
        self.micro as f64 / 1_000_000.0
    }

    /// The amount as a person reads it: the symbol, whole units and at least two decimals
    /// (`A$25.00`, `US$0.0015`); never a bare `$`.
    pub fn display(&self) -> String {
        let magnitude = self.micro.unsigned_abs();
        let fraction = format!("{:06}", magnitude % 1_000_000);
        let trimmed = fraction.trim_end_matches('0');
        let decimals = if trimmed.len() < 2 {
            &fraction[..2]
        } else {
            trimmed
        };
        let sign = if self.micro < 0 { "-" } else { "" };
        format!(
            "{sign}{}{}.{decimals}",
            self.currency.symbol(),
            magnitude / 1_000_000
        )
    }
}

impl Usage {
    /// Adds `other`'s tokens and charge to this usage. One daemon has one account, so charges
    /// share a currency; if two ever differ, the later one is not added to the amount.
    pub fn add(&mut self, other: &Usage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.cached_tokens += other.cached_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.cost_unknown |= other.cost_unknown;
        self.charged = match (self.charged, other.charged) {
            (Some(mine), Some(theirs)) if mine.currency == theirs.currency => Some(Charged {
                micro: mine.micro.saturating_add(theirs.micro),
                currency: mine.currency,
            }),
            (Some(mine), _) => Some(mine),
            (None, theirs) => theirs,
        };
    }

    /// What these tokens cost: the gateway's charge when there is one, else nothing for a charge
    /// of unknown amount, else `pricing`'s figure in US dollars, else nothing.
    pub fn cost(&self, pricing: Option<&crate::Pricing>) -> Option<f64> {
        match self.charged {
            Some(charged) => Some(charged.amount()),
            None if self.cost_unknown => None,
            None => pricing.map(|pricing| pricing.cost_usd(self)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_charge_is_shown_with_its_currency_symbol() {
        let shown = |micro, currency| Charged { micro, currency }.display();
        assert_eq!(shown(25_000_000, BillingCurrency::Aud), "A$25.00");
        assert_eq!(shown(1_500, BillingCurrency::Usd), "US$0.0015");
        assert_eq!(shown(-1_500_000, BillingCurrency::Aud), "-A$1.50");
    }

    #[test]
    fn messages_serialise_in_the_chat_completions_format() {
        let assistant = ChatMessage::Assistant {
            content: None,
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                kind: function_kind(),
                function: FunctionCall {
                    name: "f".into(),
                    arguments: "{}".into(),
                },
            }],
        };
        assert_eq!(
            serde_json::to_value(&assistant).unwrap(),
            json!({"role":"assistant","tool_calls":[{"id":"c1","type":"function","function":{"name":"f","arguments":"{}"}}]})
        );
        let tool = ChatMessage::Tool {
            tool_call_id: "c1".into(),
            content: "ok".into(),
        };
        assert_eq!(
            serde_json::to_value(&tool).unwrap(),
            json!({"role":"tool","tool_call_id":"c1","content":"ok"})
        );
    }

    #[test]
    fn an_empty_stored_answer_is_never_sent_empty() {
        for stored in [
            r#"{"role":"assistant"}"#,
            r#"{"role":"assistant","content":" \n"}"#,
        ] {
            let message: ChatMessage = serde_json::from_str(stored).unwrap();
            assert_eq!(
                message.to_wire(),
                json!({"role": "assistant", "content": "(no answer)"})
            );
        }
    }

    #[test]
    fn user_images_go_as_content_parts_and_text_only_messages_stay_strings() {
        let plain = ChatMessage::user("hi");
        assert_eq!(plain.to_wire(), json!({"role": "user", "content": "hi"}));
        let with_image = ChatMessage::User {
            content: "what is this?".into(),
            images: vec!["data:image/png;base64,AA==".into()],
        };
        assert_eq!(
            with_image.to_wire(),
            json!({"role": "user", "content": [
                {"type": "text", "text": "what is this?"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}}
            ]})
        );
        // Saved conversations keep the images beside the text and read back.
        let saved = serde_json::to_value(&with_image).unwrap();
        assert_eq!(saved["images"][0], "data:image/png;base64,AA==");
        assert_eq!(
            serde_json::from_value::<ChatMessage>(saved).unwrap(),
            with_image
        );
        let old: ChatMessage =
            serde_json::from_value(json!({"role": "user", "content": "x"})).unwrap();
        assert_eq!(old, ChatMessage::user("x"));
    }

    #[test]
    fn a_missing_tool_call_type_defaults_to_function() {
        let call: ToolCall =
            serde_json::from_value(json!({"id":"c1","function":{"name":"f","arguments":"{}"}}))
                .unwrap();
        assert_eq!(call.kind, "function");
    }
}
