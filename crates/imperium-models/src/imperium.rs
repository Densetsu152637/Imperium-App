//! The `imperium` endpoint kind: the Imperium Cloud gateway, an OpenAI-compatible Chat
//! Completions endpoint that adds request ids, a charged cost and its own errors.
//!
//! What this client adds to [`OpenAiCompatible`](crate::OpenAiCompatible):
//!
//! - **Headers.** `Imperium-Request-Id` (a ULID made per call; the gateway scopes it per key, so a
//!   call is never run or charged twice) and, when set, `Imperium-Data-Policy`.
//! - **Reasoning effort** goes out as `reasoning: {"effort": ...}`, `max` included.
//! - **Retries and ids.** The id is reused only when no answer came at all (the connection
//!   dropped before any response). Every failure that was received (`5xx`, `429`, a mid-stream
//!   error) is returned, and the caller's next call uses a new id. A `409` answer means the id was
//!   used already: *in flight* (back off, honouring `Retry-After`, and ask again with the same id
//!   for at most [`ImperiumOptions::in_flight_wait`], then "result lost, charge pending"), or
//!   *charged* (the first attempt ran and its result was lost: the charge is booked into the
//!   returned usage, and the call is made once more with a new id).
//! - **Errors.** `401` (key revoked: sign in again), `402` (a budget stop), `403` and `451`
//!   (a data policy refusal) are never retried; see [`CloudFailureKind`].
//! - **Cost.** The final usage chunk's `cost_micro` and `currency` are the amount the ledger
//!   charged, returned in [`Usage::charged`] for the usage records and budgets to use in place of
//!   a local price.
//! - **The key goes to the Imperium host only.** Nothing is sent, key or request, when the
//!   endpoint's `base_url` is not the built-in host over TLS ([`imperium_api::cloud_host`]), or
//!   when the key is missing or is not a well-formed Imperium key (a wrong checksum is caught here,
//!   before any request).

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use imperium_api::cloud_host;
use imperium_api::{BillingCurrency, Charged, Usage};
use imperium_cloud_client::currency::Currency;
use imperium_cloud_client::error::{Charge, ErrorBody, ErrorCode};
use imperium_cloud_client::key::ApiKey;
use imperium_cloud_client::policy::{DATA_POLICY_HEADER, DataPolicy, REQUEST_ID_HEADER, RequestId};
use reqwest::header::AUTHORIZATION;

use crate::DataLines;
use crate::chat::{
    Assembler, ChatRequest, CloudFailure, CloudFailureKind, Completion, Endpoint, ModelError,
    ReasoningStyle, ReplyLimit, StreamChunk, StreamDelta, request_body, retry_after,
};
use crate::client::{ChatClient, ChatFuture};

/// How the client paces its retries. Tests shorten the defaults.
#[derive(Clone)]
pub struct ImperiumOptions {
    /// The longest an in-flight `409` is waited out (2 minutes).
    pub in_flight_wait: Duration,
    /// The longest single wait between asks, whatever `Retry-After` says.
    pub longest_backoff: Duration,
    /// The wait when an in-flight `409` carries no `Retry-After`.
    pub default_backoff: Duration,
    /// How many times a call is repeated with the same id after the connection dropped before
    /// any response.
    pub dropped_retries: u32,
    /// The wait before such a repeat (doubled each time).
    pub dropped_backoff: Duration,
    /// The data policy asked for (`Imperium-Data-Policy`), which may only narrow the account's.
    pub data_policy: Option<DataPolicy>,
    /// Makes the id of each call.
    pub ids: Arc<dyn Fn() -> RequestId + Send + Sync>,
}

impl Default for ImperiumOptions {
    fn default() -> Self {
        Self {
            in_flight_wait: Duration::from_secs(120),
            longest_backoff: Duration::from_secs(10),
            default_backoff: Duration::from_secs(2),
            dropped_retries: 3,
            dropped_backoff: Duration::from_millis(500),
            data_policy: None,
            ids: Arc::new(new_request_id),
        }
    }
}

impl fmt::Debug for ImperiumOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImperiumOptions")
            .field("in_flight_wait", &self.in_flight_wait)
            .field("data_policy", &self.data_policy)
            .finish_non_exhaustive()
    }
}

/// A fresh ULID: the time in milliseconds and 80 random bits.
pub fn new_request_id() -> RequestId {
    let mut random = [0u8; 10];
    // A failing system source is not recoverable here; the zero tail still leaves the id unique
    // by its millisecond for a single daemon, and the gateway scopes ids per key.
    let _ = getrandom::fill(&mut random);
    let mut bytes = [0u8; 16];
    bytes[6..].copy_from_slice(&random);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(0));
    RequestId::from_parts(millis, u128::from_be_bytes(bytes))
}

/// The Imperium Cloud gateway as a model endpoint.
#[derive(Debug, Clone)]
pub struct ImperiumClient {
    http: reqwest::Client,
    endpoint: Endpoint,
    options: ImperiumOptions,
}

/// The HTTP client for the gateway: it never follows a redirect, so a `307` (which would resend
/// the prompt body, and the key with it) is reported instead of obeyed.
fn cloud_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default()
}

impl ImperiumClient {
    pub fn new(endpoint: Endpoint) -> Self {
        Self::with_options(endpoint, ImperiumOptions::default())
    }

    pub fn with_options(endpoint: Endpoint, options: ImperiumOptions) -> Self {
        Self {
            http: cloud_http_client(),
            endpoint,
            options,
        }
    }

    /// The key to send, after the checks that need no network: the host is the Imperium host over
    /// TLS, and the key is a well-formed Imperium key.
    fn checked_key(&self) -> Result<ApiKey, ModelError> {
        let refuse = |message: String| failure(CloudFailureKind::NotSent, message, None, false);
        cloud_host::check(&self.endpoint.base_url)
            .map_err(|refusal| refuse(format!("nothing was sent: {}", refusal.message())))?;
        let key = self.endpoint.api_key.as_deref().ok_or_else(|| {
            refuse("not signed in to Imperium Cloud: sign in to use imperium: models".into())
        })?;
        ApiKey::parse(key).map_err(|error| {
            refuse(format!(
                "the stored Imperium Cloud key is not valid ({error}); sign in again. Nothing was sent"
            ))
        })
    }

    async fn call(
        &self,
        request: ChatRequest<'_>,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> Result<Completion, ModelError> {
        let key = self.checked_key()?;
        let url = format!(
            "{}/chat/completions",
            self.endpoint.base_url.trim_end_matches('/')
        );
        let body = request_body(request, ReasoningStyle::OpenRouter, ReplyLimit::Least);
        // One id per call; it is reused only while no answer at all has come.
        let id = (self.options.ids)();
        let mut dropped = 0u32;
        let mut waiting_since: Option<Instant> = None;
        loop {
            let mut builder = self
                .http
                .post(&url)
                .header(AUTHORIZATION, format!("Bearer {}", key.expose_secret()))
                .header(REQUEST_ID_HEADER, id.as_str())
                .json(&body);
            if let Some(policy) = self.options.data_policy {
                builder = builder.header(DATA_POLICY_HEADER, policy.as_str());
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(error) => {
                    // No answer at all: the id may or may not have reached the gateway, and
                    // asking again with the same id is safe either way.
                    if dropped < self.options.dropped_retries {
                        tokio::time::sleep(self.options.dropped_backoff * 2u32.pow(dropped)).await;
                        dropped += 1;
                        continue;
                    }
                    return Err(ModelError::Http(error));
                }
            };
            let status = response.status();
            if status.is_success() {
                return self.read_stream(response, on_delta).await;
            }
            let wait = retry_after(response.headers());
            let text = response.text().await.unwrap_or_default();
            let value: Option<serde_json::Value> = serde_json::from_str(&text).ok();
            let error = value
                .clone()
                .and_then(|value| serde_json::from_value::<ErrorBody>(value).ok());
            // The code is read from the raw body too, so a `request_charged` whose charge this
            // client cannot read (an unknown currency, no charge at all) is still a charged one.
            let code_text = value
                .as_ref()
                .and_then(|value| value["error"]["code"].as_str())
                .unwrap_or("");
            let code = error.as_ref().map(|body| body.error.code);
            match (status.as_u16(), code) {
                (409, Some(ErrorCode::RequestInFlight)) => {
                    let started = *waiting_since.get_or_insert_with(Instant::now);
                    let pause = wait
                        .map_or(self.options.default_backoff, Duration::from_secs)
                        .min(self.options.longest_backoff);
                    if started.elapsed() + pause > self.options.in_flight_wait {
                        return Err(failure(
                            CloudFailureKind::ResultLost,
                            "the result was lost: the call was still running on the gateway when the wait ended, and its charge is pending (the usage reconciliation books it)"
                                .into(),
                            None,
                            true,
                        ));
                    }
                    tokio::time::sleep(pause).await;
                }
                (409, _)
                    if code == Some(ErrorCode::RequestCharged)
                        || code_text == "request_charged" =>
                {
                    // The first attempt ran and its result was lost. The charge goes back to the
                    // caller to book and to check against its budgets before the call is made
                    // again as a new one; a charge this client cannot read is booked as a
                    // cost-unknown event.
                    let charge = error
                        .as_ref()
                        .and_then(|body| body.error.charge)
                        .map(charged);
                    return Err(failure(
                        CloudFailureKind::ChargedConflict,
                        "the gateway had already run and charged this call, and its result was lost"
                            .into(),
                        charge,
                        charge.is_none(),
                    ));
                }
                (401, _) => {
                    return Err(failure(
                        CloudFailureKind::KeyRevoked,
                        "the Imperium Cloud key was revoked or is not recognised; sign in again"
                            .into(),
                        None,
                        false,
                    ));
                }
                (402, _) => {
                    let cap = error
                        .as_ref()
                        .and_then(|body| body.error.cap)
                        .map_or_else(String::new, |cap| format!(" ({cap:?})"));
                    return Err(failure(
                        CloudFailureKind::BudgetStop,
                        format!(
                            "Imperium Cloud stopped the call: the balance or a spending cap is used up{cap}; paid work stops until you top up or the cap resets"
                        ),
                        None,
                        false,
                    ));
                }
                (403 | 451, _) => {
                    let message = error.map_or_else(
                        || "no route meets the data policy".to_string(),
                        |body| body.error.message,
                    );
                    return Err(failure(
                        CloudFailureKind::PolicyRefused,
                        format!("Imperium Cloud refused the request's data policy: {message}"),
                        None,
                        false,
                    ));
                }
                (status, _) => {
                    return Err(ModelError::Status {
                        status,
                        body: imperium_api::mask_keys(&text).chars().take(2000).collect(),
                        retry_after_s: wait,
                    });
                }
            }
        }
    }

    async fn read_stream(
        &self,
        response: reqwest::Response,
        on_delta: &mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> Result<Completion, ModelError> {
        // From the first byte of a `200` the call is dispatched, so any failure after it is
        // charged: by the amount the gateway names, or by an amount nobody here can know.
        let broken = |what: String| {
            failure(
                CloudFailureKind::Failed,
                format!("the Imperium Cloud stream broke ({what}); the call may be charged"),
                None,
                true,
            )
        };
        let mut assembler = Assembler::trusting_the_charge();
        let mut lines = DataLines::default();
        let mut stream = response.bytes_stream();
        let mut done = false;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| broken(error.to_string()))?;
            for payload in lines.push(&chunk) {
                if payload == "[DONE]" {
                    done = true;
                    break;
                }
                let value: serde_json::Value = serde_json::from_str(&payload)
                    .map_err(|error| broken(format!("{error} in {payload}")))?;
                if value.get("error").is_some() {
                    // The gateway failed after the stream began: the call is charged.
                    let body: ErrorBody = serde_json::from_value(value)
                        .map_err(|error| broken(format!("{error} in {payload}")))?;
                    let charge = body.error.charge.map(charged);
                    let note = if body.error.estimated {
                        " (the charge is the full hold: the provider reported no usage)"
                    } else {
                        ""
                    };
                    return Err(failure(
                        CloudFailureKind::Failed,
                        format!(
                            "Imperium Cloud failed mid-stream: {}{note}",
                            body.error.message
                        ),
                        charge,
                        charge.is_none(),
                    ));
                }
                let chunk: StreamChunk = serde_json::from_value(value)
                    .map_err(|error| broken(format!("{error} in {payload}")))?;
                let fragments = assembler.apply(chunk);
                if let Some(thinking) = &fragments.thinking {
                    on_delta(StreamDelta::Thinking(thinking));
                }
                if let Some(text) = &fragments.text {
                    on_delta(StreamDelta::Text(text));
                }
            }
            if done {
                break;
            }
        }
        let mut completion = assembler.finish();
        // A `200` answer is a charged call. A stream that ended with no usage chunk, or with one
        // whose cost or currency cannot be read, left the charge unknown: it is booked as a call
        // of unknown cost, never silently as free.
        match &mut completion.usage {
            None => {
                completion.usage = Some(Usage {
                    cost_unknown: true,
                    ..Usage::default()
                });
            }
            Some(usage) if usage.charged.is_none() => usage.cost_unknown = true,
            Some(_) => {}
        }
        Ok(completion)
    }
}

fn failure(
    kind: CloudFailureKind,
    message: String,
    charged: Option<Charged>,
    cost_unknown: bool,
) -> ModelError {
    ModelError::Cloud(CloudFailure {
        kind,
        message,
        charged,
        cost_unknown,
    })
}

fn charged(charge: Charge) -> Charged {
    Charged {
        micro: charge.cost_micro,
        currency: match charge.currency {
            Currency::Aud => BillingCurrency::Aud,
            Currency::Usd => BillingCurrency::Usd,
        },
    }
}

impl ChatClient for ImperiumClient {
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
            self.call(request, &mut on_delta).await
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(self.call(request, on_delta))
    }
}
