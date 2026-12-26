use std::fmt;
use std::time::Instant;

use futures_util::StreamExt;
use imperium_api::{
    BillingCurrency, Charged, ChatMessage, Effort, FunctionCall, TemplateEfforts, ToolCall,
    ToolSpec, Usage,
};
use serde::Deserialize;
use serde_json::json;

use crate::seam::{
    Applied, Enforced, RequestSeam, SeamCompletion, SeamSupport, TokenLogprob, takes_temperature,
};
use crate::sse::DataLines;

/// An OpenAI-compatible endpoint, such as `https://openrouter.ai/api/v1` or
/// `http://127.0.0.1:8080/v1`.
#[derive(Clone)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: Option<String>,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: &'a [ChatMessage],
    pub tools: &'a [ToolSpec],
    /// For a llama.cpp server: the slot to run the request on (`id_slot`), with the slot's
    /// cached prompt kept and reused (`cache_prompt`). `None` leaves both to the server, and
    /// other endpoints never receive these fields.
    pub slot: Option<u32>,
    /// Most tokens the reply may generate (`max_tokens`); `None` sends none.
    pub max_tokens: Option<u32>,
    /// How hard a model that can reason thinks, sent in the endpoint's own form (see
    /// [`ReasoningStyle`]); `None` for models that cannot reason, which are sent nothing.
    pub effort: Option<Effort>,
}

/// How an endpoint takes a reasoning effort, decided by who serves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningStyle {
    /// `reasoning_effort`: `low`, `medium` or `high` (`max` is sent as `high`, the highest
    /// level every server accepts). OpenAI's Chat Completions, llama.cpp (whose chat template
    /// receives the value; there is no per-request thinking budget, only the server's
    /// `--reasoning-budget`), vLLM, Ollama, and most other OpenAI-compatible services.
    ReasoningEffort,
    /// OpenRouter's `reasoning: {"effort": ...}`, which takes `max` as it is.
    OpenRouter,
    /// Anthropic's OpenAI-compatible endpoint, which ignores `reasoning_effort`: extended
    /// thinking with a token budget, `thinking: {"type": "enabled", "budget_tokens": N}`, at
    /// least 1024 and below `max_tokens`. Claude 5 models think adaptively whatever the budget.
    AnthropicThinking,
    /// No effort control is known (DeepSeek's and Mistral's APIs), so nothing is sent.
    Unsupported,
}

impl ReasoningStyle {
    /// The style for an endpoint, from its base URL's host.
    pub fn for_base_url(base_url: &str) -> Self {
        let after_scheme = base_url
            .split_once("://")
            .map_or(base_url, |(_, rest)| rest);
        let host = after_scheme
            .split(['/', ':'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
        if on("anthropic.com") {
            ReasoningStyle::AnthropicThinking
        } else if on("openrouter.ai") {
            ReasoningStyle::OpenRouter
        } else if on("deepseek.com") || on("mistral.ai") {
            ReasoningStyle::Unsupported
        } else {
            ReasoningStyle::ReasoningEffort
        }
    }

    /// Adds `effort` to a Chat Completions request body in this style. Where that needs a reply
    /// limit the body does not have (Anthropic), it is one every model takes, for a caller that
    /// does not send a refused request again.
    pub fn apply(self, body: &mut serde_json::Value, effort: Effort) {
        self.apply_within(body, effort, ReplyLimit::Least);
    }

    /// [`ReasoningStyle::apply`] with the reply limit to set where one is needed.
    fn apply_within(self, body: &mut serde_json::Value, effort: Effort, limit: ReplyLimit) {
        match self {
            ReasoningStyle::ReasoningEffort => {
                body["reasoning_effort"] = json!(effort.field());
            }
            ReasoningStyle::OpenRouter => {
                body["reasoning"] = json!({ "effort": effort.as_str() });
            }
            ReasoningStyle::AnthropicThinking => anthropic::add_thinking(body, effort, limit),
            ReasoningStyle::Unsupported => {}
        }
    }
}

/// A fragment of a streamed completion as it arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamDelta<'a> {
    /// A fragment of the reply.
    Text(&'a str),
    /// A fragment of a thinking model's reasoning (`reasoning_content` or `reasoning`). It is
    /// for display: it is not part of [`Completion::text`] and never joins a conversation. Only
    /// the engine's one resend of a local call ended for its thinking shows the model the end
    /// of it.
    Thinking(&'a str),
}

/// Streams a chat completion, calling `on_text` with each text fragment as it arrives, and
/// returns the assembled text, tool calls, and usage.
pub async fn stream_chat(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    on_text: impl FnMut(&str),
) -> Result<Completion, ModelError> {
    stream_chat_with(http, endpoint, request, None, on_text).await
}

/// [`stream_chat`] with the fields of the JSON object `extra_body` added to the request body
/// (replacing a field of the same name), for options a server takes that the request does not
/// model, such as `chat_template_kwargs`.
pub async fn stream_chat_with(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    extra_body: Option<&serde_json::Value>,
    mut on_text: impl FnMut(&str),
) -> Result<Completion, ModelError> {
    stream_chat_deltas(http, endpoint, request, extra_body, |delta| {
        if let StreamDelta::Text(text) = delta {
            on_text(text);
        }
    })
    .await
}

/// [`stream_chat_with`] that also hands over the model's reasoning, as it arrives.
pub async fn stream_chat_deltas(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    extra_body: Option<&serde_json::Value>,
    on_delta: impl FnMut(StreamDelta<'_>),
) -> Result<Completion, ModelError> {
    stream_chat_seam(http, endpoint, request, extra_body, None, on_delta)
        .await
        .map(|sent| sent.completion)
}

/// A raw completion's request: the text the model continues, as it reads it.
#[derive(Debug, Clone, Copy)]
pub struct RawRequest<'a> {
    pub model: &'a str,
    pub prompt: &'a str,
    pub max_tokens: Option<u32>,
    /// For a llama.cpp server: the slot to run the request on (`id_slot`), as for a chat
    /// request; see [`ChatRequest::slot`].
    pub slot: Option<u32>,
}

/// How a request's seam is sent to one endpoint: the form it takes a schema in, and whether it
/// takes log probabilities.
#[derive(Debug, Clone, Copy, Default)]
pub struct SeamWire<'a> {
    pub seam: Option<&'a RequestSeam>,
    pub support: SeamSupport,
}

/// [`stream_chat_deltas`] with the request's seam (`wire`): the schema, tool choice, log
/// probabilities and temperature it sets are written as the endpoint takes them, and what the
/// endpoint gave back (the log probabilities, the way the schema was enforced) is returned
/// with the completion.
///
/// A server that refuses the request's effort, or the reply limit that came with it, is sent the
/// request once more without the effort, or with a lower limit (see [`refusals`]); the completion
/// says when the effort was left out.
pub async fn stream_chat_seam(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    mut request: ChatRequest<'_>,
    extra_body: Option<&serde_json::Value>,
    wire: Option<SeamWire<'_>>,
    mut on_delta: impl FnMut(StreamDelta<'_>),
) -> Result<SeamCompletion, ModelError> {
    let (base_url, model) = (endpoint.base_url.as_str(), request.model);
    let asked = request.effort;
    request.effort = asked.filter(|effort| !refusals::knows_effort(base_url, model, *effort));
    // Only Anthropic's form of an effort sets a limit, and only on a request without its own.
    let sets_limit = request.max_tokens.is_none()
        && ReasoningStyle::for_base_url(base_url) == ReasoningStyle::AnthropicThinking;
    let mut limit = if sets_limit && !refusals::knows_limit(base_url, model) {
        ReplyLimit::Most
    } else {
        ReplyLimit::Least
    };
    let (mut effort_refused, mut limit_refused) = (None, false);
    let (prepared, response) = loop {
        let prepared = prepare(http, endpoint, request, limit, extra_body, wire).await;
        let sent = send(http, endpoint, &prepared.body).await;
        let error = match sent {
            Ok(response) => break (prepared, response),
            Err(error) => error,
        };
        match request.effort {
            Some(_) if limit == ReplyLimit::Most && refusals::is_of_limit(&error) => {
                limit = ReplyLimit::Least;
                // One that is too high beside this prompt may do for the next.
                limit_refused = !refusals::is_of_context(&error);
            }
            Some(effort) if refusals::is_of_effort(&error) => {
                request.effort = None;
                effort_refused = Some(effort);
            }
            _ => return Err(error),
        }
    };
    // Learnt only now: what did not help was not the reason.
    if let Some(effort) = effort_refused {
        refusals::remember_effort(base_url, model, effort);
    } else if limit_refused {
        refusals::remember_limit(base_url, model);
    }
    let Prepared {
        body: _,
        enforced,
        asked_logprobs,
        effort,
        effort_fitted,
    } = prepared;
    let effort_fitted = effort_fitted || request.effort != asked;
    let finish = move |assembler: Assembler| SeamCompletion {
        effort,
        effort_fitted,
        ..assembler.finish_seam(enforced, asked_logprobs)
    };

    let mut assembler = Assembler::default();
    let mut lines = DataLines::default();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        for payload in lines.push(&chunk?) {
            if payload == "[DONE]" {
                return Ok(finish(assembler));
            }
            let chunk: StreamChunk = wire::decode_chunk(&payload)?;
            let fragments = assembler.apply(chunk);
            if let Some(thinking) = &fragments.thinking {
                on_delta(StreamDelta::Thinking(thinking));
            }
            if let Some(text) = &fragments.text {
                on_delta(StreamDelta::Text(text));
            }
        }
    }
    Ok(finish(assembler))
}

/// A request's body as it goes out, and what was written of the options it asked for.
struct Prepared {
    body: serde_json::Value,
    /// Claimed only when the schema was written.
    enforced: Option<Enforced>,
    asked_logprobs: bool,
    /// The effort the body names.
    effort: Option<String>,
    effort_fitted: bool,
}

async fn prepare(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: ChatRequest<'_>,
    limit: ReplyLimit,
    extra_body: Option<&serde_json::Value>,
    wire: Option<SeamWire<'_>>,
) -> Prepared {
    let has_tools = !request.tools.is_empty();
    let model = request.model;
    let style = ReasoningStyle::for_base_url(&endpoint.base_url);
    let mut body = request_body(request, style, limit);
    let applied = match wire {
        Some(SeamWire {
            seam: Some(seam),
            support,
        }) => seam.apply(&mut body, support, model, has_tools),
        _ => Applied::default(),
    };
    if let Some(extra) = extra_body {
        merge_extra(&mut body, extra);
    }
    let support = wire.map_or_else(SeamSupport::default, |wire| wire.support);
    // Anthropic's endpoint reads a thinking budget, not a level, and from Claude 4.7 on (and
    // Mythos Preview) it ignores the budget too. The body stays as it is; the effort is only reported as not carried, so a
    // client says the model's default is sent.
    let ignored = request.effort.is_some()
        && style == ReasoningStyle::AnthropicThinking
        && anthropic::ignores_effort(model);
    let effort_fitted = settle_thinking(http, endpoint, support, &mut body).await || ignored;
    if applied.schema.is_some() {
        require_parameters(&mut body, &endpoint.base_url);
    }
    Prepared {
        enforced: applied.schema,
        asked_logprobs: applied.logprobs,
        effort: effort_sent(&body),
        effort_fitted,
        body,
    }
}

/// Sends a chat request and returns its response once the server accepted it.
async fn send(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    body: &serde_json::Value,
) -> Result<reqwest::Response, ModelError> {
    let base_url = endpoint.base_url.trim_end_matches('/');
    let mut builder = http.post(format!("{base_url}/chat/completions")).json(body);
    if let Some(key) = &endpoint.api_key {
        builder = builder.bearer_auth(key);
    }
    let response = builder.send().await?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after_s = retry_after(response.headers());
    let body = response.text().await.unwrap_or_default();
    Err(ModelError::Status {
        status: status.as_u16(),
        body: imperium_api::mask_keys(&body).chars().take(2000).collect(),
        retry_after_s,
    })
}

/// A raw completion (no chat template) on the endpoint's `/completions` route: `prompt` as the
/// model reads it, the reply streamed to `on_text`. The seam's temperature, other sampling
/// fields and log probabilities apply; its schema, tool choice and thinking cap have no meaning here and are
/// not sent.
pub async fn stream_completion(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    request: RawRequest<'_>,
    seam: &RequestSeam,
    support: SeamSupport,
    mut on_text: impl FnMut(&str),
) -> Result<SeamCompletion, ModelError> {
    let RawRequest {
        model,
        prompt,
        max_tokens,
        slot,
    } = request;
    let url = format!("{}/completions", endpoint.base_url.trim_end_matches('/'));
    let mut body = json!({
        "model": model,
        "prompt": imperium_api::mask_keys(prompt),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if let Some(max_tokens) = max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(slot) = slot {
        // The same pin as a chat request's: the slot's cached prompt is reused.
        body["id_slot"] = json!(slot);
        body["cache_prompt"] = json!(true);
    }
    if support.temperature
        && takes_temperature(model)
        && let Some(temperature) = seam.temperature
    {
        body["temperature"] = json!(temperature);
    }
    seam.apply_sampling(&mut body, support, model);
    let asked_logprobs = support.logprobs && seam.logprobs.is_some();
    if asked_logprobs {
        // The completions route takes the alternatives' count as `logprobs` itself.
        body["logprobs"] = json!(seam.logprobs.unwrap_or(0).max(1));
    }
    let mut builder = http.post(url).json(&body);
    if let Some(key) = &endpoint.api_key {
        builder = builder.bearer_auth(key);
    }
    let response = builder.send().await?;
    let status = response.status();
    if !status.is_success() {
        let retry_after_s = retry_after(response.headers());
        let body = response.text().await.unwrap_or_default();
        return Err(ModelError::Status {
            status: status.as_u16(),
            body: imperium_api::mask_keys(&body).chars().take(2000).collect(),
            retry_after_s,
        });
    }
    let mut assembler = Assembler::default();
    let mut lines = DataLines::default();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        for payload in lines.push(&chunk?) {
            if payload == "[DONE]" {
                return Ok(assembler.finish_seam(None, asked_logprobs));
            }
            let chunk: CompletionChunk = wire::decode_chunk(&payload)?;
            if let Some(text) = assembler.apply_completion(chunk) {
                on_text(&text);
            }
        }
    }
    Ok(assembler.finish_seam(None, asked_logprobs))
}

/// On OpenRouter, a request whose schema is enforced is routed only to a provider that takes
/// every parameter sent: one that would drop the schema is never chosen. Set after the
/// configured extra body, which cannot undo it.
fn require_parameters(body: &mut serde_json::Value, base_url: &str) {
    if on_host(base_url, "openrouter.ai") {
        if !body["provider"].is_object() {
            body["provider"] = json!({});
        }
        body["provider"]["require_parameters"] = json!(true);
    }
}

/// Whether `base_url` is served by `domain` or a subdomain of it.
pub(crate) fn on_host(base_url: &str, domain: &str) -> bool {
    let host = base_url
        .split_once("://")
        .map_or(base_url, |(_, rest)| rest)
        .split(['/', ':'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Adds the fields of the object `extra` to `body`, replacing a field of the same name, except
/// that `chat_template_kwargs` objects are merged: the engine's own keys (`enable_thinking`)
/// stay unless `extra` names them, so an explicit `--chat-template-kwargs` with other keys does
/// not drop the engine's switch.
pub(crate) fn merge_extra(body: &mut serde_json::Value, extra: &serde_json::Value) {
    let (Some(fields), Some(extra)) = (body.as_object_mut(), extra.as_object()) else {
        return;
    };
    for (key, value) in extra {
        if key == "chat_template_kwargs"
            && let (Some(Some(mine)), Some(theirs)) = (
                fields.get_mut(key).map(serde_json::Value::as_object_mut),
                value.as_object(),
            )
        {
            for (name, setting) in theirs {
                mine.insert(name.clone(), setting.clone());
            }
            continue;
        }
        fields.insert(key.clone(), value.clone());
    }
}

/// The effort as a template option (`chat_template_kwargs`), which a server hands to the template
/// as it does the field `reasoning_effort`.
const TEMPLATE_EFFORT: &str = "/chat_template_kwargs/reasoning_effort";

/// Fits the effort of a request to the model's chat template, which may raise an exception on
/// one it does not take (llama.cpp then answers HTTP 500).
///
/// - Beside switched-off thinking (`enable_thinking: false`) the effort goes, in either of its
///   places, whichever caller set them: Qwen4's template refuses the pair, and with thinking off
///   an effort says nothing. A template that does not read the switch keeps the effort, since it
///   is then all that makes the model think less (gpt-oss).
/// - An effort the template does not list among those it knows becomes the nearest it does
///   ([`TemplateEfforts`]): Qwen4's knows no `medium`.
///
/// The template is the server's own answer (`/props`). A request that leaves this machine is sent
/// as the user configured it, except to a server whose switch the engine itself sets
/// ([`SeamSupport::thinking_switch`]).
///
/// Returns whether a level was changed to fit (not whether one went with switched-off thinking).
async fn settle_thinking(
    http: &reqwest::Client,
    endpoint: &Endpoint,
    support: SeamSupport,
    body: &mut serde_json::Value,
) -> bool {
    // The request itself and its template options: the effort can stand in either.
    const PLACES: [&str; 2] = ["", "/chat_template_kwargs"];
    let named = body.get("reasoning_effort").is_some() || body.pointer(TEMPLATE_EFFORT).is_some();
    if !named || !(support.thinking_switch || crate::client::on_this_machine(&endpoint.base_url)) {
        return false;
    }
    let template = crate::llamacpp::chat_template(http, endpoint).await;
    let switch = body.pointer("/chat_template_kwargs/enable_thinking");
    let off = switch.and_then(serde_json::Value::as_bool) == Some(false);
    let reads_switch = |template: &String| template.contains("enable_thinking");
    let mut places = |change: &dyn Fn(&mut serde_json::Map<String, serde_json::Value>) -> bool| {
        PLACES
            .into_iter()
            .filter(|place| {
                let object = body.pointer_mut(place);
                object
                    .and_then(serde_json::Value::as_object_mut)
                    .is_some_and(change)
            })
            .count()
    };
    if off && template.as_ref().is_none_or(reads_switch) {
        places(&|fields| fields.remove("reasoning_effort").is_some());
        return false;
    }
    let Some(known) = template.as_deref().and_then(TemplateEfforts::declared) else {
        return false;
    };
    places(&|fields| fit_effort(fields, &known)) > 0
}

/// Moves the effort among `fields` to the nearest level in `known`, or takes it out when there
/// is none; whether that changed it.
fn fit_effort(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    known: &TemplateEfforts,
) -> bool {
    let asked = fields.get("reasoning_effort").and_then(|it| it.as_str());
    let Some(asked) = asked.map(str::to_owned) else {
        return false;
    };
    match known.nearest(&asked) {
        Some(level) if level == asked => return false,
        Some(level) => fields.insert("reasoning_effort".into(), json!(level)),
        None => fields.remove("reasoning_effort"),
    };
    true
}

/// The effort a request names, wherever its endpoint takes it; `None` when it names none (a
/// thinking budget in tokens is not one).
fn effort_sent(body: &serde_json::Value) -> Option<String> {
    ["/reasoning_effort", "/reasoning/effort", TEMPLATE_EFFORT]
        .into_iter()
        .find_map(|at| body.pointer(at)?.as_str())
        .map(str::to_owned)
}

/// The JSON body of a streamed chat completion request.
/// The messages in their wire shape, with every Imperium key in any text masked: a key in a user
/// prompt, a hook's context, an instruction file or a tool's result never reaches a model, of
/// any provider. Masked once here, at the request, whatever put it there.
fn masked_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    fn mask(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => {
                if let std::borrow::Cow::Owned(masked) = imperium_api::mask_keys(text) {
                    *text = masked;
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(mask),
            serde_json::Value::Object(fields) => fields.values_mut().for_each(mask),
            _ => {}
        }
    }
    messages
        .iter()
        .map(|message| {
            let mut wire = message.to_wire();
            mask(&mut wire);
            wire
        })
        .collect()
}

/// `limit` is the reply limit to set where the effort needs one the request does not have.
pub(crate) fn request_body(
    request: ChatRequest<'_>,
    style: ReasoningStyle,
    limit: ReplyLimit,
) -> serde_json::Value {
    let mut body = json!({
        "model": request.model,
        "messages": masked_messages(request.messages),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !request.tools.is_empty() {
        body["tools"] = request.tools.iter().map(ToolSpec::to_wire).collect();
    }
    if let Some(slot) = request.slot {
        // llama.cpp's chat endpoint passes these on to its completion task. A pinned slot that
        // holds another prompt still has it saved to the host cache and the agent's own prompt
        // restored, but only under the server's default `--slot-prompt-similarity` (never 0);
        // see `LlamaCpp::launch_args`.
        body["id_slot"] = json!(slot);
        body["cache_prompt"] = json!(true);
    }
    if let Some(max_tokens) = request.max_tokens {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(effort) = request.effort {
        style.apply_within(&mut body, effort, limit);
        // No effort switches thinking off: `RequestSeam::thinking_off` does, on every local
        // server ([`settle_thinking`] then takes the effort back), and the engine bounds how
        // long a local model thinks at each effort.
    }
    body
}

mod anthropic;
mod error;
mod refusals;
#[cfg(test)]
mod tests;
mod wire;

pub(crate) use anthropic::{ReplyLimit, add_thinking, budget_of};
#[cfg(test)]
use error::parse_wait;
pub(crate) use error::retry_after;
pub use error::{
    CloudFailure, CloudFailureKind, Completion, ModelError, StreamFailure, stream_failure,
};
pub(crate) use refusals::{
    is_of_context, is_of_limit, is_of_messages_effort, knows_effort, knows_limit, remember_effort,
    remember_limit,
};
use wire::*;
pub(crate) use wire::{Assembler, StreamChunk};
