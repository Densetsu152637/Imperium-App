//! Claude over Anthropic's Messages API (`POST /v1/messages`), registered as the endpoint kind
//! `anthropic`. Unlike Anthropic's OpenAI-compatible endpoint, it takes the reasoning effort
//! and returns summarized thinking. Authentication and version headers:
//! platform.claude.com/docs/en/api/overview and api/versioning.

use futures_util::StreamExt;

use crate::chat::{
    ChatRequest, Endpoint, ModelError, ReplyLimit, StreamDelta, is_of_context, is_of_limit,
    is_of_messages_effort, knows_effort, knows_limit, remember_effort, remember_limit, retry_after,
};
use crate::client::{ChatClient, ChatFuture, SeamFuture};
use crate::seam::{Enforced, RequestSeam, SeamCompletion, SeamSupport, ToolChoice};
use crate::sse::DataLines;

pub(crate) mod models;
mod request;
mod stream;
mod thinking;

pub use models::anthropic_cache_pricing;

/// Whether `model` thinks when a request says nothing about thinking (Claude 5 and later, and
/// models the table does not know). Turning thinking off there takes a low effort.
pub fn claude_thinks_unasked(model: &str) -> bool {
    models::lookup(model).thinks_by_default
}

/// The beta that lets a request say what happens to a thinking block that fails the prefix
/// check (platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks).
const BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";
/// The API version sent with every request.
const VERSION: &str = "2026-10-21";

/// A client for the Messages API at an endpoint whose base URL ends in `/v1`. The key goes in
/// `Authorization`, to that host only: the client follows no redirect.
#[derive(Debug, Clone)]
pub struct AnthropicMessages {
    http: reqwest::Client,
    endpoint: Endpoint,
}

impl AnthropicMessages {
    pub fn new(endpoint: Endpoint) -> Self {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        AnthropicMessages { http, endpoint }
    }

    async fn run(
        &self,
        mut request: ChatRequest<'_>,
        tool_choice: Option<&ToolChoice>,
        schema: Option<&str>,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> Result<SeamCompletion, ModelError> {
        // Kept apart from what the OpenAI-compatible endpoint of the same host refused.
        // A schema that is not JSON is not sent, so it is not claimed as enforced.
        let mut schema = schema.and_then(|text| {
            serde_json::from_str::<serde_json::Value>(&imperium_api::mask_keys(text)).ok()
        });
        let at = format!("{}#messages", self.endpoint.base_url);
        let model = request.model;
        let asked = request.effort;
        request.effort = asked.filter(|effort| !knows_effort(&at, model, *effort));
        let sets_limit = request.max_tokens.is_none();
        let mut limit = if sets_limit && !knows_limit(&at, model) {
            ReplyLimit::Most
        } else {
            ReplyLimit::Least
        };
        let (mut effort_refused, mut limit_refused) = (None, false);
        let mut replay_from = Some(self.endpoint.base_url.as_str());
        let (built, response) = loop {
            let mut built = request::build(request, tool_choice, limit, replay_from)?;
            if let Some(schema) = &schema {
                built.body["output_config"]["format"] =
                    serde_json::json!({ "type": "json_schema", "schema": schema });
            }
            let error = match self.send(&built.body, built.drops_blocks).await {
                Ok(response) => break (built, response),
                Err(error) => error,
            };
            // Before the effort: such a refusal names thinking too.
            if !built.replayed.is_empty() && is_of_thinking_blocks(&error) {
                thinking::forget(&built.replayed);
                replay_from = None;
            } else if sets_limit && limit == ReplyLimit::Most && is_of_limit(&error) {
                limit = ReplyLimit::Least;
                // One that is too high beside this prompt may do for the next.
                limit_refused = !is_of_context(&error);
            } else if schema.is_some() && is_of_schema(&error) {
                // Before the effort: both are fields of `output_config`. The reply is then
                // reported as not enforced, and the caller checks it itself.
                schema = None;
            } else if let Some(effort) = request.effort
                && is_of_messages_effort(&error)
            {
                request.effort = None;
                effort_refused = Some(effort);
            } else {
                return Err(error);
            }
        };
        // Learnt only now: what did not help was not the reason.
        if let Some(effort) = effort_refused {
            remember_effort(&at, model, effort);
        } else if limit_refused {
            remember_limit(&at, model);
        }
        let reply = read(response, on_delta).await?;
        keep(&self.endpoint.base_url, request, &reply);
        let completion = reply.completion;
        Ok(SeamCompletion {
            completion,
            logprobs: None,
            enforced: schema.map(|_| Enforced::Native),
            effort: built.effort,
            effort_fitted: built.effort_fitted || request.effort != asked,
        })
    }

    /// Sends a request and returns its response once the server accepted it.
    async fn send(
        &self,
        body: &serde_json::Value,
        binding: bool,
    ) -> Result<reqwest::Response, ModelError> {
        let base_url = self.endpoint.base_url.trim_end_matches('/');
        let mut builder = self
            .http
            .post(format!("{base_url}/messages"))
            .header("anthropic-version", VERSION)
            .json(body);
        if binding {
            builder = builder.header("anthropic-beta", BINDING_BETA);
        }
        if let Some(key) = &self.endpoint.api_key {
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
            body: self.without_keys(&body).chars().take(2000).collect(),
            retry_after_s,
        })
    }

    /// `text` with this endpoint's key, and every Imperium key, masked: a server or a proxy
    /// may repeat what it was sent.
    fn without_keys(&self, text: &str) -> String {
        let text = match self.endpoint.api_key.as_deref() {
            Some(key) if !key.is_empty() => text.replace(key, "<redacted>"),
            _ => text.to_owned(),
        };
        imperium_api::mask_keys(&text).into_owned()
    }
}

/// Whether the API refused the request's schema: a model without structured outputs, or a
/// schema outside what they take.
fn is_of_schema(error: &ModelError) -> bool {
    let ModelError::Status {
        status: 400, body, ..
    } = error
    else {
        return false;
    };
    let body = body.to_ascii_lowercase();
    [
        "output_config.format",
        "json_schema",
        "structured output",
        "schema",
    ]
    .iter()
    .any(|sign| body.contains(sign))
}

/// Whether the API refused the thinking blocks a request sent back.
fn is_of_thinking_blocks(error: &ModelError) -> bool {
    let ModelError::Status {
        status: 400, body, ..
    } = error
    else {
        return false;
    };
    let body = body.to_ascii_lowercase();
    [
        "signature",
        "cannot be modified",
        "different conversation",
        "block_binding",
        "redacted_thinking",
    ]
    .iter()
    .any(|sign| body.contains(sign))
}

/// Keeps a reply's thinking blocks for the requests that send it back.
fn keep(base_url: &str, request: ChatRequest<'_>, reply: &stream::Decoded) {
    let completion = &reply.completion;
    if completion.finish_reason.as_deref() == Some("content_filter") {
        return;
    }
    let key = match completion.tool_calls.first() {
        Some(call) => thinking::Key::call(base_url, &call.id),
        None if reply.thinking.is_empty() || completion.text.is_empty() => return,
        None => {
            let mut history = thinking::History::default();
            for message in request.messages {
                history.add(message);
            }
            thinking::Key::text(base_url, &history, &completion.text)
        }
    };
    thinking::keep(
        key,
        thinking::Kept {
            model: request.model.to_owned(),
            blocks: reply.thinking.clone(),
        },
    );
}

/// Reads a reply's event stream.
async fn read(
    response: reqwest::Response,
    on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
) -> Result<stream::Decoded, ModelError> {
    let mut decoder = stream::Decoder::default();
    let mut lines = DataLines::default();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        for payload in lines.push(&chunk?) {
            if decoder.feed(&payload, on_delta)? {
                return decoder.finish(on_delta);
            }
        }
    }
    Err(ModelError::Decode(
        "the model's reply stream ended before it was complete".to_owned(),
    ))
}

impl ChatClient for AnthropicMessages {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let mut on_delta = |delta: StreamDelta<'_>| {
                if let StreamDelta::Text(text) = delta {
                    on_text(text);
                }
            };
            let sent = self.run(request, None, None, &mut on_delta).await?;
            Ok(sent.completion)
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move { Ok(self.run(request, None, None, on_delta).await?.completion) })
    }

    /// A schema goes as `output_config.format`; there is no sampling field or log probability
    /// to send.
    fn seam_support(&self) -> SeamSupport {
        SeamSupport {
            schema: Some(Enforced::Native),
            ..SeamSupport::default()
        }
    }

    /// Of the seam the tool choice and the schema are sent: the API takes no sampling field,
    /// and it has no log probabilities.
    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(self.run(
            request,
            seam.tool_choice.as_ref(),
            seam.schema.as_deref(),
            on_delta,
        ))
    }
}
