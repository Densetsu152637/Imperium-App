//! The request seam: the options of a chat request beyond messages, tools and effort that a
//! caller who needs them sets (a structured reply's schema, the tool choice, token log
//! probabilities, a temperature), and what a client reports back (the log probabilities, and
//! how the schema was enforced).
//!
//! The seam is separate from [`crate::ChatRequest`] so a request that sets none of it is built
//! and sent exactly as it was. A client that does not know a field leaves it out and says so
//! through [`SeamSupport`] and [`SeamCompletion::enforced`], so the caller never takes a
//! dropped option for an applied one.

use serde_json::{Value, json};

use crate::chat::Completion;

/// How a reply's JSON Schema is enforced by an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Enforced {
    /// Native schema output: `response_format` with a strict `json_schema`.
    Native,
    /// Grammar-constrained decoding: llama.cpp's `json_schema` field.
    Grammar,
}

/// What a client does with the seam's fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeamSupport {
    /// How it enforces a schema, `None` when it sends none (the schema then lives in the prompt
    /// only, and the caller validates the reply).
    pub schema: Option<Enforced>,
    /// Whether it asks for and returns token log probabilities.
    pub logprobs: bool,
    /// Whether it has a raw completions route ([`crate::ChatClient::stream_raw`]).
    pub raw: bool,
    /// Whether it sends a temperature (never to a reasoning model, see [`takes_temperature`]).
    pub temperature: bool,
    /// Which of the sampling fields beyond the temperature it sends (never to a reasoning
    /// model either).
    pub sampling: SamplingFields,
    /// Whether it can switch a model's thinking off for one request (llama.cpp, through the
    /// chat template's `enable_thinking`).
    pub thinking_switch: bool,
}

/// The sampling fields beyond the temperature: as a client's support, which it sends; as a
/// request's [`Applied`], which it wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SamplingFields {
    pub top_p: bool,
    pub top_k: bool,
    pub seed: bool,
    pub min_p: bool,
    pub frequency_penalty: bool,
}

impl SamplingFields {
    /// Every field.
    pub const ALL: SamplingFields = SamplingFields {
        top_p: true,
        top_k: true,
        seed: true,
        min_p: true,
        frequency_penalty: true,
    };
}

/// Whether `model` takes a temperature other than its default: OpenAI's reasoning models (the
/// o-series and gpt-5, under any provider prefix) refuse one, so none is sent to them.
pub fn takes_temperature(model: &str) -> bool {
    let id = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    let o_series = id
        .strip_prefix('o')
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    !(o_series || id.starts_with("gpt-5"))
}

/// What [`RequestSeam::apply`] wrote to a request body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Applied {
    /// The schema, in the form the endpoint enforces (`None` when none was written).
    pub schema: Option<Enforced>,
    pub logprobs: bool,
    pub temperature: bool,
    pub sampling: SamplingFields,
}

/// Which tool the model may or must call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    /// The model decides (the endpoints' default).
    Auto,
    /// The model calls no tool.
    None,
    /// The model calls some tool.
    Required,
    /// The model calls this tool.
    Named(String),
}

impl ToolChoice {
    /// The `tool_choice` field of a Chat Completions request.
    pub fn to_wire(&self) -> Value {
        match self {
            ToolChoice::Auto => json!("auto"),
            ToolChoice::None => json!("none"),
            ToolChoice::Required => json!("required"),
            ToolChoice::Named(name) => json!({ "type": "function", "function": { "name": name } }),
        }
    }
}

/// The options a request sets beyond its messages (see the module).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestSeam {
    /// The JSON Schema (as text) the reply must match.
    pub schema: Option<String>,
    /// Which tool to call, sent only when the request offers tools.
    pub tool_choice: Option<ToolChoice>,
    /// Token log probabilities wanted, with this many alternatives for each token (0 for the
    /// chosen token alone).
    pub logprobs: Option<u8>,
    /// The sampling temperature.
    pub temperature: Option<f64>,
    /// Nucleus sampling: the probability mass kept, 0 to 1.
    pub top_p: Option<f64>,
    /// Only the this-many most likely tokens are sampled from (0 turns it off).
    pub top_k: Option<u32>,
    /// The seed, for a repeatable sample where the server honours one.
    pub seed: Option<i64>,
    /// The least probability a token may have, relative to the most likely one, 0 to 1.
    pub min_p: Option<f64>,
    /// The penalty on a token by how often it has appeared, -2 to 2.
    pub frequency_penalty: Option<f64>,
    /// The most tokens the model may spend thinking. Reserved for a later Ratio slice: it is
    /// carried and never sent, whatever the endpoint.
    pub thinking_cap: Option<u32>,
    /// The model answers without thinking first, where the endpoint can switch it off
    /// ([`SeamSupport::thinking_switch`]).
    pub thinking_off: bool,
}

impl RequestSeam {
    /// Whether no field is set.
    pub fn is_empty(&self) -> bool {
        *self == RequestSeam::default()
    }

    /// Writes the sampling fields beyond the temperature that the endpoint sends and the model
    /// takes (a reasoning model takes none, see [`takes_temperature`]); returns which it wrote.
    /// The completions route takes the same names as the chat route.
    pub(crate) fn apply_sampling(
        &self,
        body: &mut Value,
        support: SeamSupport,
        model: &str,
    ) -> SamplingFields {
        let mut written = SamplingFields::default();
        if !takes_temperature(model) {
            return written;
        }
        let on = support.sampling;
        if on.top_p
            && let Some(v) = self.top_p
        {
            body["top_p"] = json!(v);
            written.top_p = true;
        }
        if on.top_k
            && let Some(v) = self.top_k
        {
            body["top_k"] = json!(v);
            written.top_k = true;
        }
        if on.seed
            && let Some(v) = self.seed
        {
            body["seed"] = json!(v);
            written.seed = true;
        }
        if on.min_p
            && let Some(v) = self.min_p
        {
            body["min_p"] = json!(v);
            written.min_p = true;
        }
        if on.frequency_penalty
            && let Some(v) = self.frequency_penalty
        {
            body["frequency_penalty"] = json!(v);
            written.frequency_penalty = true;
        }
        written
    }

    /// Adds the fields this seam sets to a request body for `model`, in the forms `support`
    /// says the endpoint takes; a field the endpoint has no form for is left out. `has_tools`
    /// says whether the request offers tools, which `tool_choice` needs. Returns what it
    /// wrote, so a caller never takes a dropped option for an applied one.
    pub(crate) fn apply(
        &self,
        body: &mut Value,
        support: SeamSupport,
        model: &str,
        has_tools: bool,
    ) -> Applied {
        let mut applied = Applied::default();
        if let Some(schema) = &self.schema
            && let Ok(schema) = serde_json::from_str::<Value>(schema)
        {
            match support.schema {
                Some(Enforced::Native) => {
                    body["response_format"] = json!({
                        "type": "json_schema",
                        "json_schema": { "name": "reply", "strict": true, "schema": schema },
                    });
                    applied.schema = Some(Enforced::Native);
                }
                Some(Enforced::Grammar) => {
                    body["json_schema"] = schema;
                    applied.schema = Some(Enforced::Grammar);
                }
                None => {}
            }
        }
        if has_tools && let Some(choice) = &self.tool_choice {
            body["tool_choice"] = choice.to_wire();
        }
        if support.logprobs
            && let Some(top) = self.logprobs
        {
            body["logprobs"] = json!(true);
            if top > 0 {
                body["top_logprobs"] = json!(top);
            }
            applied.logprobs = true;
        }
        if support.temperature
            && takes_temperature(model)
            && let Some(temperature) = self.temperature
        {
            body["temperature"] = json!(temperature);
            applied.temperature = true;
        }
        applied.sampling = self.apply_sampling(body, support, model);
        if self.thinking_off && support.thinking_switch {
            // Merged with other template options; a configured `extra_body` is merged over it.
            body["chat_template_kwargs"]["enable_thinking"] = json!(false);
        }
        // `thinking_cap` is reserved: nothing is sent for it.
        applied
    }
}

/// A generated token with its log probability and the most likely alternatives.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenLogprob {
    pub token: String,
    pub logprob: f64,
    pub top: Vec<(String, f64)>,
}

/// A completion with what the seam added to it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SeamCompletion {
    pub completion: Completion,
    /// The tokens' log probabilities, when the request asked and the endpoint gave them.
    pub logprobs: Option<Vec<TokenLogprob>>,
    /// How the request's schema was enforced, `None` when it was not sent.
    pub enforced: Option<Enforced>,
    /// The reasoning effort the request named as it was sent, which is not always the one asked
    /// for; `None` when it named none, or the client does not say.
    pub effort: Option<String>,
    /// Whether the effort asked for was changed because the model's chat template does not know
    /// it: `effort` is then the level sent instead, `None` when none was.
    pub effort_fitted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_is_switched_off_only_where_the_endpoint_has_the_switch() {
        let seam = RequestSeam {
            thinking_off: true,
            ..RequestSeam::default()
        };
        let switch = SeamSupport {
            thinking_switch: true,
            ..SeamSupport::default()
        };
        let mut body = json!({});
        seam.apply(&mut body, switch, "m", false);
        assert_eq!(
            body,
            json!({ "chat_template_kwargs": { "enable_thinking": false } })
        );

        let mut other = json!({});
        seam.apply(&mut other, SeamSupport::default(), "m", false);
        assert_eq!(
            other,
            json!({}),
            "an endpoint that may refuse the field is not sent it"
        );
        let mut unset = json!({});
        RequestSeam::default().apply(&mut unset, switch, "m", false);
        assert_eq!(unset, json!({}));
    }

    #[test]
    fn each_field_is_written_in_the_form_the_endpoint_takes() {
        let seam = RequestSeam {
            schema: Some(r#"{"type":"string"}"#.into()),
            tool_choice: Some(ToolChoice::Named("read_file".into())),
            logprobs: Some(2),
            temperature: Some(0.5),
            thinking_cap: Some(2000),
            ..RequestSeam::default()
        };
        let all = |schema| SeamSupport {
            schema,
            logprobs: true,
            raw: false,
            temperature: true,
            sampling: SamplingFields::default(),
            thinking_switch: false,
        };
        let mut native = json!({});
        let applied = seam.apply(&mut native, all(Some(Enforced::Native)), "gpt-4.1", true);
        assert_eq!(
            applied,
            Applied {
                schema: Some(Enforced::Native),
                logprobs: true,
                temperature: true,
                sampling: SamplingFields::default(),
            }
        );
        assert_eq!(native["response_format"]["type"], "json_schema");
        assert_eq!(native["response_format"]["json_schema"]["strict"], true);
        assert_eq!(native["tool_choice"]["function"]["name"], "read_file");
        assert_eq!(native["logprobs"], true);
        assert_eq!(native["top_logprobs"], 2);
        assert_eq!(native["temperature"], 0.5);
        assert!(native.get("json_schema").is_none());
        // Reserved: never on the wire.
        assert!(native.to_string().find("2000").is_none());

        let mut grammar = json!({});
        let applied = seam.apply(
            &mut grammar,
            SeamSupport {
                logprobs: false,
                ..all(Some(Enforced::Grammar))
            },
            "qwen",
            false,
        );
        assert_eq!(applied.schema, Some(Enforced::Grammar));
        assert!(!applied.logprobs);
        assert_eq!(grammar["json_schema"]["type"], "string");
        assert!(grammar.get("response_format").is_none());
        // No tools offered: no `tool_choice`. No log probabilities on this endpoint: none asked.
        assert!(grammar.get("tool_choice").is_none());
        assert!(grammar.get("logprobs").is_none());

        let mut none = json!({});
        let applied = seam.apply(&mut none, SeamSupport::default(), "m", false);
        assert!(none.get("response_format").is_none() && none.get("json_schema").is_none());
        assert_eq!(
            applied,
            Applied::default(),
            "nothing written, nothing claimed"
        );
        assert!(none.get("temperature").is_none());

        // A schema that is not JSON is not written, so it is not claimed as enforced.
        let mut bad = json!({});
        let broken = RequestSeam {
            schema: Some("{not json".into()),
            ..RequestSeam::default()
        };
        let applied = broken.apply(&mut bad, all(Some(Enforced::Native)), "m", false);
        assert_eq!(applied.schema, None);
        assert!(bad.get("response_format").is_none());
        assert!(RequestSeam::default().is_empty() && !seam.is_empty());
    }

    #[test]
    fn a_reasoning_model_is_sent_no_temperature() {
        for model in [
            "o1",
            "o3-mini",
            "o4-mini",
            "openai/o3",
            "gpt-5",
            "openai/gpt-5-mini",
        ] {
            assert!(!takes_temperature(model), "{model}");
        }
        for model in [
            "gpt-4.1",
            "gpt-4o",
            "qwen3-4b",
            "openrouter/auto",
            "omni",
            "llama",
        ] {
            assert!(takes_temperature(model), "{model}");
        }
        let seam = RequestSeam {
            temperature: Some(0.2),
            ..RequestSeam::default()
        };
        let support = SeamSupport {
            temperature: true,
            ..SeamSupport::default()
        };
        let mut body = json!({});
        assert!(
            !seam
                .apply(&mut body, support, "openai/o3", false)
                .temperature
        );
        assert!(body.get("temperature").is_none());
        let mut body = json!({});
        assert!(seam.apply(&mut body, support, "gpt-4.1", false).temperature);
        assert_eq!(body["temperature"], 0.2);
    }

    #[test]
    fn tool_choices_have_their_wire_forms() {
        assert_eq!(ToolChoice::Auto.to_wire(), json!("auto"));
        assert_eq!(ToolChoice::None.to_wire(), json!("none"));
        assert_eq!(ToolChoice::Required.to_wire(), json!("required"));
    }

    #[test]
    fn sampling_fields_are_written_only_where_the_endpoint_and_model_take_them() {
        let seam = RequestSeam {
            top_p: Some(0.9),
            top_k: Some(40),
            seed: Some(7),
            min_p: Some(0.05),
            frequency_penalty: Some(0.5),
            ..RequestSeam::default()
        };
        assert!(!seam.is_empty());
        let support = |sampling| SeamSupport {
            sampling,
            ..SeamSupport::default()
        };
        let mut body = json!({});
        let applied = seam.apply(&mut body, support(SamplingFields::ALL), "qwen3-4b", false);
        assert_eq!(applied.sampling, SamplingFields::ALL);
        assert_eq!(body["top_p"], 0.9);
        assert_eq!(body["top_k"], 40);
        assert_eq!(body["seed"], 7);
        assert_eq!(body["min_p"], 0.05);
        assert_eq!(body["frequency_penalty"], 0.5);

        // An endpoint with only the standard fields is sent no `top_k` or `min_p`.
        let standard = SamplingFields {
            top_k: false,
            min_p: false,
            ..SamplingFields::ALL
        };
        let mut body = json!({});
        let applied = seam.apply(&mut body, support(standard), "gpt-4.1", false);
        assert_eq!(applied.sampling, standard);
        assert!(body.get("top_k").is_none() && body.get("min_p").is_none());
        assert_eq!(body["seed"], 7);

        // A reasoning model, and an endpoint that sends none, are sent none.
        let mut body = json!({});
        let applied = seam.apply(&mut body, support(SamplingFields::ALL), "o3-mini", false);
        assert_eq!(applied.sampling, SamplingFields::default());
        assert_eq!(body, json!({}));
        let applied = seam.apply(&mut body, SeamSupport::default(), "gpt-4.1", false);
        assert_eq!(applied.sampling, SamplingFields::default());
        assert_eq!(body, json!({}));
    }
}
