//! Claude over Anthropic's Messages API (`POST /v1/messages`), registered as the endpoint kind
//! `anthropic`. Unlike Anthropic's OpenAI-compatible endpoint, it takes the reasoning effort
//! and returns summarized thinking. Authentication and version headers:
//! platform.claude.com/docs/en/api/overview and api/versioning.

use futures_util::StreamExt;

use crate::chat::{
    ChatRequest, Completion, Endpoint, ModelError, ReplyLimit, StreamDelta, is_of_context,
    is_of_limit, is_of_messages_effort, knows_effort, knows_limit, remember_effort, remember_limit,
    retry_after,
};
use crate::client::{ChatClient, ChatFuture, SeamFuture};
use crate::seam::{RequestSeam, SeamCompletion, ToolChoice};
use crate::sse::DataLines;

pub(crate) mod models;
mod request;
mod stream;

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
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> Result<SeamCompletion, ModelError> {
        // Kept apart from what the OpenAI-compatible endpoint of the same host refused.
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
        let (built, response) = loop {
            let built = request::build(request, tool_choice, limit)?;
            let error = match self.send(&built.body).await {
                Ok(response) => break (built, response),
                Err(error) => error,
            };
            if sets_limit && limit == ReplyLimit::Most && is_of_limit(&error) {
                limit = ReplyLimit::Least;
                // One that is too high beside this prompt may do for the next.
                limit_refused = !is_of_context(&error);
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
        let completion = read(response, on_delta).await?;
        Ok(SeamCompletion {
            completion,
            logprobs: None,
            enforced: None,
            effort: built.effort,
            effort_fitted: built.effort_fitted || request.effort != asked,
        })
    }

    /// Sends a request and returns its response once the server accepted it.
    async fn send(&self, body: &serde_json::Value) -> Result<reqwest::Response, ModelError> {
        let base_url = self.endpoint.base_url.trim_end_matches('/');
        let mut builder = self
            .http
            .post(format!("{base_url}/messages"))
            .header("anthropic-version", VERSION)
            .json(body);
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

/// Reads a reply's event stream.
async fn read(
    response: reqwest::Response,
    on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
) -> Result<Completion, ModelError> {
    let mut decoder = stream::Decoder::default();
    let mut lines = DataLines::default();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        for payload in lines.push(&chunk?) {
            if decoder.feed(&payload, on_delta)? {
                return Ok(decoder.finish(on_delta)?.completion);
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
            let sent = self.run(request, None, &mut on_delta).await?;
            Ok(sent.completion)
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move { Ok(self.run(request, None, on_delta).await?.completion) })
    }

    /// Of the seam only the tool choice is sent: the API takes no sampling field, and schemas
    /// and log probabilities are not sent.
    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(self.run(request, seam.tool_choice.as_ref(), on_delta))
    }
}
