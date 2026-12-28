//! `POST /v1/chat/completions`: checks the request, takes a slot on the model the way any caller
//! does (loading it, queueing, and reporting through `model.residency`), and relays the model
//! server's answer, rewriting only the model id. Streamed answers are relayed as they come.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use imperium_api::{
    BillingCurrency, Charged, Effort, LocalLease, LocalModels, LocalRequest, Pricing, Priority,
    Usage, holder,
};
use imperium_engine::ResolvedModel;
use imperium_local::supervisor::Supervisor;
use imperium_models::{DataLines, ReasoningStyle, stream_failure};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use self::resend::answer;
use super::error::ApiError;
use super::{ApiState, models};
use crate::DaemonState;
use crate::budgets::{self, CallUsage, SOURCE_API};

mod resend;

/// Request fields relayed to the model server as the client sent them. Everything else is
/// dropped: the server-specific fields of llama.cpp (such as `id_slot` or `grammar`) are the
/// runtime's to set, not the caller's.
const RELAYED: &[&str] = &[
    "messages",
    "temperature",
    "top_p",
    "stop",
    "presence_penalty",
    "frequency_penalty",
    "logit_bias",
    "seed",
    "response_format",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "user",
    "logprobs",
    "top_logprobs",
];

/// Characters of text counted as an inline image or file in a prompt estimate.
const INLINE_DATA_CHARS: f64 = 3000.0;

/// Chunks of a streamed answer held for a slow client before the model server is made to wait.
const STREAM_BACKLOG: usize = 32;

/// Longest a hosted model's endpoint may take to begin its answer (for a call that is not
/// streamed, to finish it) when `runtime.llamacpp.max_wait_s` is not set to something else.
/// A local model gets its own `max_wait_s`: see [`start_limit`].
const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(600);
/// Longest a streamed answer may go without a chunk before the call is given up.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// Longest the client may leave a streamed chunk unread before the call is given up, so a
/// client that stops reading cannot hold a slot for ever.
const CLIENT_STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Tokens of reply a call without `max_tokens` is expected to use when it is admitted to the
/// budgets; what it really uses is recorded when it ends.
const DEFAULT_REPLY_RESERVE: u64 = 1024;

pub(super) async fn chat_completions(State(api): State<Arc<ApiState>>, body: Bytes) -> Response {
    match handle(&api, &body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn handle(api: &ApiState, body: &[u8]) -> Result<Response, ApiError> {
    let daemon = api.daemon.upgrade().ok_or_else(ApiError::shutting_down)?;
    // Held for the whole call, the stream included: the cap is on work in flight.
    let permit = daemon
        .openai()
        .try_permit(daemon.settings().api.openai_compatible.max_concurrent)
        .ok_or_else(ApiError::too_many_calls)?;
    let request: Value = serde_json::from_slice(body)
        .map_err(|error| ApiError::invalid(format!("The body is not valid JSON: {error}")))?;
    let request = request
        .as_object()
        .ok_or_else(|| ApiError::invalid("The body must be a JSON object."))?;
    let (served, resolved) = resolve_request(&daemon, request)?;
    let options = RequestOptions::parse(request)?;
    let mut cloud = CloudCall::hold(&daemon, api, request, &resolved, options.client_cap)?;
    let prompt_estimate = estimate_tokens(
        request.get("messages").unwrap_or(&Value::Null),
        request.get("tools").unwrap_or(&Value::Null),
    );
    // Admitted to the budgets for what the call is expected to use, which counts against them
    // for calls that arrive meanwhile: the API is a source of its own, so a budget can cap it,
    // and nobody can answer an "ask" budget here, so it refuses like a "block" one.
    let expected = Usage {
        prompt_tokens: u64::from(prompt_estimate),
        completion_tokens: options.client_cap.unwrap_or(DEFAULT_REPLY_RESERVE),
        cached_tokens: 0,
        cache_write_tokens: 0,
        charged: None,
        cost_unknown: false,
    };
    // A Cloud call is admitted at its worst case, which the hard caps hold too.
    let cost = match &cloud {
        Some(cloud) => crate::cloud::caps::held(&daemon, cloud.hold) as f64 / 1_000_000.0,
        None => resolved
            .pricing
            .map_or(0.0, |pricing| pricing.cost_usd(&expected)),
    };
    let reservation = budgets::reserve_api_call(
        &daemon,
        &served.id,
        expected.prompt_tokens + expected.completion_tokens,
        cost,
    )
    .map_err(|stop| {
        // Nothing is sent, so nothing stays held.
        if let Some(cloud) = cloud.take() {
            crate::cloud::caps::release(&daemon, cloud.hold, Some(0));
        }
        ApiError::budget(stop)
    })?;
    let lease = if resolved.local {
        Some(take_slot(&daemon, api, &resolved, prompt_estimate).await?)
    } else {
        None
    };
    // Asked of the server only when the request could keep a strict output.
    let strict = match &lease {
        Some(lease) if serves_cursus(&resolved) => {
            strict_support(&api.http, &lease.base_url, request, options.streaming).await
        }
        _ => Strict::default(),
    };
    let outgoing = Outgoing {
        strict,
        api,
        request,
        resolved: &resolved,
        options: &options,
        reasons: options.effort.is_some() && daemon.model_reasons(&served.id),
        cloud: cloud
            .as_ref()
            .map(|cloud| (cloud.request_id.clone(), cloud.max_tokens)),
    };
    // From here the call counts, whether it ends or the client goes away first (see `Call`).
    let mut call = Call {
        local: resolved
            .local
            .then(|| {
                daemon
                    .local_runtime()
                    .map(|local| Arc::clone(&local.supervisor))
            })
            .flatten(),
        daemon,
        id: served.id,
        model: resolved.model.clone(),
        pricing: resolved.pricing,
        prompt_estimate,
        started: Instant::now(),
        finished: AtomicBool::new(false),
        _reservation: reservation,
        _permit: permit,
        hold: cloud.map(|cloud| cloud.hold),
    };
    let limit = start_limit(&call.daemon, &resolved);
    let (response, lease) = answer(&mut call, &outgoing, limit, lease).await?;
    relay_response(call, response, lease, options).await
}

/// The request as it goes to the model's server, which may be asked twice ([`answer`]).
struct Outgoing<'a> {
    api: &'a ApiState,
    request: &'a Map<String, Value>,
    resolved: &'a ResolvedModel,
    options: &'a RequestOptions,
    /// The model takes the effort the client asked for.
    reasons: bool,
    /// What the Cursus server of the call holds a reply to.
    strict: Strict,
    /// For an Imperium Cloud call: its request id and the reply cap it was held for.
    cloud: Option<(String, u32)>,
}

/// What an Imperium Cloud call is sent with, its worst case held under the hard caps.
struct CloudCall {
    request_id: String,
    max_tokens: u32,
    hold: u64,
}

impl CloudCall {
    /// Numbers and holds a call to an Imperium Cloud model; `None` for any other model. Nothing
    /// is sent unless the stored key goes to the Imperium host.
    fn hold(
        daemon: &DaemonState,
        api: &ApiState,
        request: &Map<String, Value>,
        resolved: &ResolvedModel,
        client_cap: Option<u64>,
    ) -> Result<Option<Self>, ApiError> {
        if resolved.kind != imperium_config::IMPERIUM_KIND {
            return Ok(None);
        }
        imperium_api::cloud_host::check(&resolved.endpoint.base_url)
            .map_err(|refusal| ApiError::unavailable(refusal.message().to_string()))?;
        // Two bytes to a token errs on the large side; the caps bound it by the context window.
        let bytes: usize = ["messages", "tools", "response_format"]
            .iter()
            .filter_map(|key| request.get(*key))
            .map(|value| value.to_string().len())
            .sum();
        // Each API call is its own "session" for the per-session cap.
        let session = format!("{SOURCE_API}:{}", api.next_request());
        let held = crate::cloud::caps::reserve(
            daemon,
            &session,
            &resolved.spec,
            (bytes / 2) as u64,
            client_cap.map(|cap| u32::try_from(cap).unwrap_or(u32::MAX)),
        )
        .map_err(ApiError::budget)?;
        let (Some(hold), Some(max_tokens)) = (held.hold, held.max_tokens) else {
            return Err(ApiError::unavailable(
                "This Imperium Cloud model cannot be held against the caps.".to_string(),
            ));
        };
        Ok(Some(Self {
            request_id: imperium_models::new_request_id().as_str().to_string(),
            max_tokens,
            hold,
        }))
    }
}

impl Outgoing<'_> {
    /// To the server of the slot `lease`, or to the model's endpoint without one.
    fn on(&self, lease: Option<&LocalLease>) -> reqwest::RequestBuilder {
        let endpoint = &self.resolved.endpoint;
        let base_url = lease.map_or(&endpoint.base_url, |lease| &lease.base_url);
        let mut upstream = prepare_upstream(
            self.request,
            self.resolved,
            self.options,
            lease,
            base_url,
            self.reasons,
            self.strict,
        );
        if let Some((_, max_tokens)) = &self.cloud {
            upstream["max_tokens"] = json!(max_tokens);
        }
        let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
        let mut sending = self.api.http.post(url).json(&upstream);
        if let Some((request_id, _)) = &self.cloud {
            sending = sending.header(imperium_cloud_client::policy::REQUEST_ID_HEADER, request_id);
        }
        match endpoint.api_key.as_ref().filter(|_| lease.is_none()) {
            Some(key) => sending.bearer_auth(key),
            None => sending,
        }
    }
}

fn resolve_request(
    daemon: &DaemonState,
    request: &Map<String, Value>,
) -> Result<(models::Candidate, ResolvedModel), ApiError> {
    let requested = request
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid("`model` is required."))?;
    if !request
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty())
    {
        return Err(ApiError::invalid(
            "`messages` is required and must not be empty.",
        ));
    }
    if request.get("n").and_then(Value::as_u64).unwrap_or(1) != 1 {
        return Err(ApiError::invalid("Only n = 1 is supported."));
    }
    let served = models::find(daemon, requested)
        .map_err(|hint| ApiError::model_not_found(requested, &hint))?;
    let resolved = daemon
        .resolve_model(Some(&served.id))
        .map_err(|error| ApiError::unavailable(error.to_string()))?;
    daemon
        .check_selectable(&resolved)
        .map_err(ApiError::unavailable)?;
    // An API token holder spends the Imperium Cloud wallet only once the user has said so
    // (`allow_local_api`, set through the gate, in the signed caps).
    if resolved.kind == imperium_config::IMPERIUM_KIND
        && !crate::cloud::limits(daemon).allow_local_api
    {
        return Err(ApiError::unavailable(models::CLOUD_NOT_ALLOWED.to_string()));
    }
    let wants_tools = request
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    if wants_tools && !models::supports_tools(&daemon.settings(), &served.id) {
        return Err(ApiError::invalid(format!(
            "The server behind `{}` is not set up for tool calls (vLLM needs \
             --enable-auto-tool-choice in runtime.vllm.extra_args).",
            served.id
        )));
    }
    Ok((served, resolved))
}

struct RequestOptions {
    streaming: bool,
    wants_usage: bool,
    effort: Option<Effort>,
    client_cap: Option<u64>,
}

impl RequestOptions {
    fn parse(request: &Map<String, Value>) -> Result<Self, ApiError> {
        let streaming = request
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let wants_usage = request
            .get("stream_options")
            .and_then(|options| options.get("include_usage"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let effort = match request.get("reasoning_effort").and_then(Value::as_str) {
            Some(level) => Some(
                level
                    .parse::<Effort>()
                    .map_err(|error| ApiError::invalid(error.to_string()))?,
            ),
            None => None,
        };
        let client_cap = request
            .get("max_tokens")
            .or_else(|| request.get("max_completion_tokens"))
            .and_then(Value::as_u64);
        Ok(Self {
            streaming,
            wants_usage,
            effort,
            client_cap,
        })
    }
}

fn prepare_upstream(
    request: &Map<String, Value>,
    resolved: &ResolvedModel,
    options: &RequestOptions,
    lease: Option<&LocalLease>,
    base_url: &str,
    reasons: bool,
    strict: Strict,
) -> Value {
    let mut upstream = relayed_body(request, &resolved.model, options.streaming);
    if serves_cursus(resolved) {
        cursus_compatible(&mut upstream, strict);
    }
    if let Some(lease) = &lease {
        // The reservation the runtime made for this call caps its reply; the slot pins the
        // request to the cache of the prompt the holder used last.
        if let Some(cap) = lease.max_tokens {
            let cap = u64::from(cap);
            upstream["max_tokens"] = json!(options.client_cap.map_or(cap, |asked| asked.min(cap)));
        }
        if let Some(slot) = lease.slot {
            upstream["id_slot"] = json!(slot);
            upstream["cache_prompt"] = json!(true);
        }
    }
    if upstream.get("max_tokens").is_none()
        && let Some(asked) = options.client_cap
    {
        upstream["max_tokens"] = json!(asked);
    }
    if let Some(effort) = options.effort
        && reasons
    {
        ReasoningStyle::for_base_url(base_url).apply(&mut upstream, effort);
    }

    upstream
}

async fn relay_response(
    call: Call,
    response: reqwest::Response,
    lease: Option<LocalLease>,
    options: RequestOptions,
) -> Result<Response, ApiError> {
    if options.streaming {
        return Ok(stream(call, response, lease, options.wants_usage));
    }
    let mut answer: Value = match response.json().await {
        Ok(answer) => answer,
        Err(error) => {
            call.abandon();
            return Err(ApiError::upstream(
                502,
                &format!("the reply was not JSON: {error}"),
            ));
        }
    };
    drop(lease);
    let usage = call.read_usage(&answer);
    let reply_chars = answer["choices"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|choice| text_length(&choice["message"]))
        .sum();
    call.finish(usage, reply_chars, Some(call.started.elapsed()));
    if let Some(object) = answer.as_object_mut() {
        object.insert("model".into(), json!(call.id));
        // llama.cpp's timing report is the runtime's own business.
        object.remove("timings");
    }
    Ok(axum::Json(answer).into_response())
}

/// How long the model's server may take to begin its answer (to finish it, for a call that is
/// not streamed): a local model's own `max_wait_s`, from the launch settings that already cap how
/// long a call waits for its slot (a CPU-lane row sets it for slow models); a hosted endpoint
/// gets the global `runtime.llamacpp.max_wait_s`.
fn start_limit(daemon: &DaemonState, model: &ResolvedModel) -> Duration {
    let seconds = match daemon.local_runtime().filter(|_| model.local) {
        Some(local) => local.supervisor.launch(&model.model).max_wait_s,
        None => daemon.settings().runtime.llamacpp.max_wait_s,
    };
    if seconds == 0 {
        DEFAULT_START_TIMEOUT
    } else {
        Duration::from_secs(seconds)
    }
}

/// Waits for the model's server to answer the request, for at most `limit`. A refusal to connect
/// used nothing, so the call is given up; a server that held the request and never answered did
/// use the model, so the call is left to be recorded by its estimate when it is dropped.
async fn begin<T>(
    call: &Call,
    limit: Duration,
    sending: impl std::future::Future<Output = Result<T, reqwest::Error>>,
) -> Result<T, ApiError> {
    match tokio::time::timeout(limit, sending).await {
        Ok(Ok(began)) => Ok(began),
        Ok(Err(error)) => {
            call.abandon();
            Err(ApiError::unreachable(format!(
                "The model's server did not answer: {}",
                error.without_url()
            )))
        }
        Err(_) => Err(ApiError::unreachable(format!(
            "The model's server did not begin its answer within {} s.",
            limit.as_secs()
        ))),
    }
}

/// Takes a slot on a local model like any caller: the model is loaded if needed, and the call
/// queues behind the others while every slot is busy. The request is an interactive one.
async fn take_slot(
    daemon: &Arc<DaemonState>,
    api: &ApiState,
    model: &ResolvedModel,
    prompt_estimate: u32,
) -> Result<LocalLease, ApiError> {
    let local = daemon.local_runtime().ok_or_else(|| {
        ApiError::unavailable("No local models are set up; add a model folder in Imperium first.")
    })?;
    let caller = holder("api", &api.next_request().to_string());
    let request = LocalRequest {
        priority: Priority::Interactive,
        prompt_tokens: Some(prompt_estimate),
        uncapped: false,
        extra_reply: 0,
        expected_prompt: None,
    };
    local
        .supervisor
        .acquire_with(&model.model, &caller, request)
        .await
        .map_err(|error| {
            ApiError::unavailable(format!(
                "Could not load local model {}: {error}",
                model.model
            ))
        })
}

/// The request body for the model server: the relayed fields, the model's own id, and a
/// streaming request that also asks for usage, which budgets need.
fn relayed_body(request: &Map<String, Value>, model: &str, streaming: bool) -> Value {
    let mut body = Map::new();
    for key in RELAYED {
        if let Some(value) = request.get(*key).filter(|value| !value.is_null()) {
            body.insert((*key).to_string(), value.clone());
        }
    }
    // An empty tool list is refused by some servers and means nothing.
    if body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        body.remove("tools");
        body.remove("tool_choice");
        body.remove("parallel_tool_calls");
    }
    body.insert("model".into(), json!(model));
    body.insert("stream".into(), json!(streaming));
    if streaming {
        body.insert("stream_options".into(), json!({"include_usage": true}));
    }
    Value::Object(body)
}

/// Whether the model is served by `cursus-server`.
fn serves_cursus(resolved: &ResolvedModel) -> bool {
    resolved
        .spec
        .split_once(':')
        .is_some_and(|(endpoint, _)| endpoint == imperium_config::CURSUS_ENDPOINT)
}

/// What a running Cursus server says it holds a reply to (`GET /props`, `capabilities`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Strict {
    json_schema: bool,
    required_tool: bool,
}

impl Strict {
    fn from_props(props: &Value) -> Self {
        let says = |name: &str| props["capabilities"][name].as_bool() == Some(true);
        Self {
            json_schema: says("json_schema"),
            required_tool: says("tool_choice_required"),
        }
    }
}

/// Longest a running server may take to answer `GET /props`.
const PROPS_TIMEOUT: Duration = Duration::from_secs(5);

/// The [`Strict`] support of the server at `base_url`, asked only for a request that asks for a
/// strict output and does not stream (`cursus-server` refuses one that does). A server that
/// does not answer holds a reply to nothing.
async fn strict_support(
    http: &reqwest::Client,
    base_url: &str,
    request: &Map<String, Value>,
    streaming: bool,
) -> Strict {
    let asks = request
        .get("response_format")
        .is_some_and(|format| format["type"] == "json_schema")
        || request.get("tool_choice").and_then(Value::as_str) == Some("required");
    if streaming || !asks {
        return Strict::default();
    }
    let base = base_url.trim_end_matches('/');
    let url = format!("{}/props", base.strip_suffix("/v1").unwrap_or(base));
    let props = async {
        let response = http.get(url).timeout(PROPS_TIMEOUT).send().await?;
        response.error_for_status()?.json::<Value>().await
    };
    props
        .await
        .map(|props| Strict::from_props(&props))
        .unwrap_or_default()
}

/// Fits a request to what `cursus-server` takes: never `stop`, which it does not implement, and
/// a `json_schema` `response_format` or a required `tool_choice` only as far as `strict` says the
/// server holds a reply to it, the request does not stream and asks for no token scores, and
/// never both: a required tool goes without a schema, and a schema without tools to call. Any
/// other `response_format` is dropped, and any other forced or named tool falls back to `auto`.
fn cursus_compatible(body: &mut Value, strict: Strict) {
    let Some(body) = body.as_object_mut() else {
        return;
    };
    let strictly = body.get("stream").and_then(Value::as_bool) != Some(true)
        && body.get("logprobs").and_then(Value::as_bool) != Some(true);
    let has_tools = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    let functions_only = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools
                .iter()
                .all(|tool| tool.get("type").is_none_or(|kind| kind == "function"))
        });
    let required = strictly
        && strict.required_tool
        && has_tools
        && functions_only
        && body.get("tool_choice").and_then(Value::as_str) == Some("required");
    if let Some(choice) = body.get("tool_choice")
        && !required
        && !matches!(choice.as_str(), Some("none" | "auto"))
    {
        body.insert("tool_choice".into(), json!("auto"));
    }
    let calls_tools = has_tools && body.get("tool_choice").and_then(Value::as_str) != Some("none");
    let schema = strictly
        && strict.json_schema
        && !calls_tools
        && body
            .get("response_format")
            .is_some_and(|format| format["type"] == "json_schema");
    body.remove("stop");
    if !schema {
        body.remove("response_format");
    }
}

/// One call to the model, with what it takes to account for it when it ends.
struct Call {
    daemon: Arc<DaemonState>,
    /// The Imperium spec the client used.
    id: String,
    /// The model's own name at its server.
    model: String,
    pricing: Option<Pricing>,
    prompt_estimate: u32,
    started: Instant,
    /// The local runtime, when the model is local: it keeps the measured speed.
    local: Option<Arc<Supervisor>>,
    /// Whether the call has been recorded (or given up as not having used anything).
    finished: AtomicBool,
    /// What the call was admitted to the budgets for; released after the call is recorded.
    _reservation: budgets::ApiReservation,
    /// The call's place among the calls in flight.
    _permit: tokio::sync::OwnedSemaphorePermit,
    /// An Imperium Cloud call's hold under the hard caps.
    hold: Option<u64>,
}

impl Drop for Call {
    /// A call that ends without being finished, such as one whose client disconnected, has
    /// already used the model: it is recorded by estimate (the prompt it sent and nothing of
    /// the reply), so a client that always hangs up cannot use the models unmetered.
    fn drop(&mut self) {
        self.finish(None, 0, None);
    }
}

impl Call {
    /// Gives the call up as one that used nothing (the model's server refused it).
    fn abandon(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }

    /// Frees the hold of a call the gateway refused. Only a refusal that cannot have been
    /// charged frees it: a conflict or a server error keeps the worst case.
    fn refused(&self, status: StatusCode) {
        if let Some(hold) = self.hold
            && status.is_client_error()
            && status != StatusCode::CONFLICT
        {
            crate::cloud::caps::release(&self.daemon, hold, Some(0));
        }
    }

    /// The usage an answer reports, with the gateway's charge for an Imperium Cloud call (no
    /// other server's `cost_micro` is believed).
    fn read_usage(&self, value: &Value) -> Option<Usage> {
        let mut usage = read_usage(value)?;
        if self.hold.is_some() {
            usage.charged = read_charge(&value["usage"]);
        }
        Some(usage)
    }

    /// A call given up is sent once more, with a prompt of `prompt` tokens by the server's count.
    fn sent_again(&mut self, prompt: u32) {
        self.prompt_estimate = prompt;
        self.finished.store(false, Ordering::SeqCst);
    }

    /// Counts the call against the budgets as an `api` call, once, and, for a local model,
    /// records how fast it generated. Without usage from the server, the call counts by
    /// estimate.
    fn finish(&self, usage: Option<Usage>, reply_chars: usize, generating: Option<Duration>) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        let usage = usage.unwrap_or(Usage {
            prompt_tokens: u64::from(self.prompt_estimate),
            completion_tokens: (reply_chars as u64).div_ceil(3),
            cached_tokens: 0,
            cache_write_tokens: 0,
            charged: None,
            cost_unknown: false,
        });
        let charged = usage.charged;
        // With no charge known the hold stays at its worst case.
        if let Some(hold) = self.hold {
            crate::cloud::caps::release(&self.daemon, hold, charged.map(|charged| charged.micro));
        }
        let (cost_usd, currency) = match charged {
            Some(charged) => (
                Some(charged.micro as f64 / 1_000_000.0),
                Some(match charged.currency {
                    BillingCurrency::Aud => "AUD".to_string(),
                    BillingCurrency::Usd => "USD".to_string(),
                }),
            ),
            None => (self.pricing.map(|pricing| pricing.cost_usd(&usage)), None),
        };
        budgets::record(
            &self.daemon,
            &CallUsage {
                environment_id: None,
                source: Some(SOURCE_API.into()),
                spec: self.id.clone(),
                tokens: usage.prompt_tokens.saturating_add(usage.completion_tokens),
                cost_usd,
                currency,
                ..Default::default()
            },
            None,
        );
        if let (Some(local), Some(generating)) = (&self.local, generating)
            && usage.completion_tokens > 0
            && !generating.is_zero()
        {
            local.record_throughput(&self.model, usage.completion_tokens, generating);
        }
    }
}

/// Relays a streamed answer. The model server's connection and the slot are held by a task that
/// ends with the answer or when the client goes away, whichever comes first.
fn stream(
    call: Call,
    response: reqwest::Response,
    lease: Option<LocalLease>,
    wants_usage: bool,
) -> Response {
    let (send, receive) = mpsc::channel::<Bytes>(STREAM_BACKLOG);
    tokio::spawn(pump(
        call,
        response.bytes_stream(),
        lease,
        send,
        wants_usage,
    ));
    let body = Body::from_stream(futures_util::stream::unfold(
        receive,
        |mut receive| async move {
            receive
                .recv()
                .await
                .map(|chunk| (Ok::<_, Infallible>(chunk), receive))
        },
    ));
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        "text/event-stream".parse().expect("a header"),
    );
    headers.insert(header::CACHE_CONTROL, "no-cache".parse().expect("a header"));
    headers.insert("x-accel-buffering", "no".parse().expect("a header"));
    response
}

async fn pump(
    call: Call,
    chunks: impl futures_util::Stream<Item = Result<Bytes, reqwest::Error>> + Send,
    lease: Option<LocalLease>,
    send: mpsc::Sender<Bytes>,
    wants_usage: bool,
) {
    let mut lines = DataLines::default();
    let mut chunks = Box::pin(chunks);
    let mut usage = None;
    let mut reply_chars = 0usize;
    let mut first_token: Option<Instant> = None;
    'relay: loop {
        let chunk = match tokio::time::timeout(STREAM_IDLE_TIMEOUT, chunks.next()).await {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(None) => break,
            Ok(Some(Err(error))) => {
                let failure = ApiError::unreachable(format!(
                    "The model's server stopped answering: {}",
                    error.without_url()
                ));
                deliver(&send, event(&failure.to_json())).await;
                break;
            }
            Err(_) => {
                let failure = ApiError::unreachable(format!(
                    "The model's server sent nothing for {} s; the call was given up.",
                    STREAM_IDLE_TIMEOUT.as_secs()
                ));
                deliver(&send, event(&failure.to_json())).await;
                break;
            }
        };
        for payload in lines.push(&chunk) {
            if payload == "[DONE]" {
                deliver(&send, Bytes::from_static(b"data: [DONE]\n\n")).await;
                break 'relay;
            }
            let Ok(mut value) = serde_json::from_str::<Value>(&payload) else {
                continue;
            };
            if let Some(error) = stream_failure(&value["error"]) {
                let recovery = lease
                    .as_ref()
                    .and_then(|lease| lease.failure_reporter.as_ref())
                    .and_then(|report| report(error.diagnostic()));
                let message = recovery.unwrap_or_else(|| error.to_string());
                let failure = ApiError::upstream(502, &message);
                deliver(&send, event(&failure.to_json())).await;
                break 'relay;
            }
            let carries_usage = value.get("usage").is_some_and(|usage| !usage.is_null());
            if let Some(read) = call.read_usage(&value) {
                usage = Some(read);
            }
            let produced: usize = value["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|choice| text_length(&choice["delta"]))
                .sum();
            if produced > 0 {
                first_token.get_or_insert_with(Instant::now);
                reply_chars += produced;
            }
            // The usage chunk was asked for by Imperium; clients get it only if they asked.
            let usage_only = carries_usage && value["choices"].as_array().is_none_or(Vec::is_empty);
            if usage_only && !wants_usage {
                continue;
            }
            if let Some(object) = value.as_object_mut() {
                object.insert("model".into(), json!(call.id));
                object.remove("timings");
                if !wants_usage {
                    object.remove("usage");
                }
            }
            if !deliver(&send, event(&value)).await {
                // The client went away or stopped reading: dropping the model server's
                // connection stops the generation, and the call counts for what it produced.
                break 'relay;
            }
        }
    }
    drop(lease);
    call.finish(
        usage,
        reply_chars,
        first_token
            .map(|first| first.elapsed())
            .or_else(|| Some(call.started.elapsed())),
    );
    // The call's claim on the budgets and its place among the calls in flight end before the
    // client sees the end of the answer, so a call it sends next finds them free.
    drop(call);
    drop(send);
}

/// Hands a chunk to the client's response body. False when the client has gone, or has left
/// the chunk unread for [`CLIENT_STALL_TIMEOUT`].
async fn deliver(send: &mpsc::Sender<Bytes>, chunk: Bytes) -> bool {
    matches!(
        tokio::time::timeout(CLIENT_STALL_TIMEOUT, send.send(chunk)).await,
        Ok(Ok(()))
    )
}

fn event(value: &Value) -> Bytes {
    Bytes::from(format!("data: {value}\n\n"))
}

/// The characters of text a message or delta carries, reasoning included.
fn text_length(message: &Value) -> usize {
    ["content", "reasoning_content"]
        .iter()
        .filter_map(|key| message[*key].as_str())
        .map(|text| text.chars().count())
        .sum()
}

/// The gateway's charge in a `usage` object: `cost_micro` in `currency`.
fn read_charge(usage: &Value) -> Option<Charged> {
    Some(Charged {
        micro: usage["cost_micro"].as_i64()?,
        currency: match usage["currency"].as_str()? {
            "AUD" => BillingCurrency::Aud,
            "USD" => BillingCurrency::Usd,
            _ => return None,
        },
    })
}

/// The usage a response or stream chunk reports, if it does.
fn read_usage(value: &Value) -> Option<Usage> {
    let usage = value.get("usage")?.as_object()?;
    let count = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0);
    Some(Usage {
        prompt_tokens: usage.get("prompt_tokens").and_then(Value::as_u64)?,
        completion_tokens: count(usage.get("completion_tokens")),
        cache_write_tokens: 0,
        cached_tokens: count(
            usage
                .get("prompt_tokens_details")
                .and_then(|details| details.get("cached_tokens")),
        ),
        charged: None,
        cost_unknown: false,
    })
}

/// What a model server's error body says, in its own words when it has them.
fn failure_detail(body: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let message = parsed.as_ref().and_then(|value| {
        let error = value.get("error")?;
        error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str())
            .map(str::to_string)
    });
    message.unwrap_or_else(|| body.chars().take(300).collect())
}

/// A rough size of the prompt in tokens, for the reservation a local model makes: three
/// characters to a token with a quarter more as margin, an inline image or file as a fixed
/// allowance, and the chat template's own tokens.
fn estimate_tokens(messages: &Value, tools: &Value) -> u32 {
    fn characters(value: &Value) -> f64 {
        match value {
            Value::String(text) if text.starts_with("data:") => INLINE_DATA_CHARS,
            Value::String(text) => text.chars().count() as f64,
            Value::Array(items) => items.iter().map(characters).sum(),
            Value::Object(fields) => fields
                .iter()
                .map(|(key, value)| key.len() as f64 + characters(value))
                .sum(),
            _ => 1.0,
        }
    }
    let content = characters(messages) + characters(tools);
    (content / 3.0 * 1.25 + 64.0)
        .ceil()
        .min(f64::from(u32::MAX)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_relayed_fields_reach_the_model_server() {
        let request = json!({
            "model": "llamacpp:m",
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.2,
            "stop": ["\n"],
            "id_slot": 3,
            "grammar": "root ::= x",
            "chat_template_kwargs": {"enable_thinking": true},
            "tools": [],
            "tool_choice": "auto",
            "top_p": null,
        });
        let body = relayed_body(request.as_object().unwrap(), "m", false);
        assert_eq!(
            body,
            json!({
                "model": "m",
                "messages": [{"role": "user", "content": "hi"}],
                "temperature": 0.2,
                "stop": ["\n"],
                "stream": false,
            })
        );
        let streamed = relayed_body(request.as_object().unwrap(), "m", true);
        assert_eq!(streamed["stream_options"], json!({"include_usage": true}));
    }

    const BOTH: Strict = Strict {
        json_schema: true,
        required_tool: true,
    };

    fn asking(streaming: bool) -> Value {
        json!({
            "model": "princeps-lite",
            "messages": [],
            "stream": streaming,
            "stop": ["END"],
            "response_format": {"type": "json_schema", "json_schema": {"name": "a", "schema": {}}},
        })
    }

    fn calling(streaming: bool) -> Value {
        json!({
            "stream": streaming,
            "stop": ["END"],
            "tools": [{"type": "function", "function": {"name": "f"}}],
            "tool_choice": "required",
        })
    }

    #[test]
    fn a_cursus_request_keeps_a_strict_output_only_where_the_server_holds_it() {
        let mut body = asking(false);
        cursus_compatible(&mut body, BOTH);
        assert!(body.get("stop").is_none());
        assert_eq!(body["response_format"]["type"], "json_schema");
        let mut body = calling(false);
        cursus_compatible(&mut body, BOTH);
        assert!(body.get("stop").is_none());
        assert_eq!(body["tool_choice"], "required");
        for (mut schema, mut tool, strict) in [
            (asking(false), calling(false), Strict::default()),
            (asking(true), calling(true), BOTH),
        ] {
            cursus_compatible(&mut schema, strict);
            cursus_compatible(&mut tool, strict);
            assert!(schema.get("stop").is_none() && schema.get("response_format").is_none());
            assert!(tool.get("stop").is_none());
            assert_eq!(tool["tool_choice"], "auto");
        }
        // Never both: the required tool goes without the schema, and a schema never with tools.
        let mut both = calling(false);
        both["response_format"] = asking(false)["response_format"].clone();
        let mut auto = both.clone();
        cursus_compatible(&mut both, BOTH);
        assert_eq!(both["tool_choice"], "required");
        assert!(both.get("response_format").is_none());
        auto["tool_choice"] = json!("auto");
        cursus_compatible(&mut auto, BOTH);
        assert!(auto.get("response_format").is_none());
        // Other formats and named tools are fitted whatever the server says.
        let mut other = json!({
            "response_format": {"type": "json_object"},
            "tool_choice": {"type": "function", "function": {"name": "f"}},
        });
        cursus_compatible(&mut other, BOTH);
        assert!(other.get("response_format").is_none());
        assert_eq!(other["tool_choice"], "auto");
        let mut scored = asking(false);
        scored["logprobs"] = json!(true);
        cursus_compatible(&mut scored, BOTH);
        assert!(scored.get("response_format").is_none());
    }

    #[tokio::test]
    async fn strict_support_is_read_from_the_running_servers_props() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = axum::Router::new().route(
            "/props",
            axum::routing::get(|| async {
                axum::Json(json!({"capabilities": {
                    "json_schema": true, "tool_choice_required": false}}))
            }),
        );
        tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        let http = reqwest::Client::new();
        let request = asking(false);
        let request = request.as_object().unwrap();
        assert_eq!(
            strict_support(&http, &base, request, false).await,
            Strict {
                json_schema: true,
                required_tool: false,
            }
        );
        // A streamed request is not asked about, and keeps nothing.
        assert_eq!(
            strict_support(&http, &base, request, true).await,
            Strict::default()
        );
    }

    #[test]
    fn usage_is_read_from_a_response_or_a_final_chunk() {
        let chunk = json!({"choices": [], "usage": {
            "prompt_tokens": 30, "completion_tokens": 5,
            "prompt_tokens_details": {"cached_tokens": 10}}});
        assert_eq!(
            read_usage(&chunk),
            Some(Usage {
                prompt_tokens: 30,
                completion_tokens: 5,
                cached_tokens: 10,
                cache_write_tokens: 0,
                charged: None,
                cost_unknown: false,
            })
        );
        assert_eq!(read_usage(&json!({"choices": [], "usage": null})), None);
        assert_eq!(read_usage(&json!({"choices": []})), None);
    }

    #[test]
    fn inline_images_do_not_swamp_the_prompt_estimate() {
        let big = "x".repeat(2_000_000);
        let messages = json!([{"role": "user", "content": [
            {"type": "text", "text": "what is this?"},
            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{big}")}},
        ]}]);
        let estimate = estimate_tokens(&messages, &Value::Null);
        assert!((1000..3000).contains(&estimate), "{estimate}");
        assert!(estimate_tokens(&json!([]), &Value::Null) >= 64);
    }

    fn daemon() -> (tempfile::TempDir, Arc<DaemonState>) {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let daemon = DaemonState::with_secrets(
            imperium_config::Paths::under(home.path()),
            settings,
            None,
            Arc::new(imperium_config::MemorySecrets::new()),
        );
        (home, daemon)
    }

    /// A call admitted to the budgets and the places in flight, whose prompt is estimated at 42
    /// tokens.
    fn call(daemon: &Arc<DaemonState>) -> Call {
        Call {
            local: None,
            daemon: Arc::clone(daemon),
            id: "llamacpp:m".into(),
            model: "m".into(),
            pricing: None,
            prompt_estimate: 42,
            started: Instant::now(),
            finished: AtomicBool::new(false),
            _reservation: budgets::reserve_api_call(daemon, "llamacpp:m", 100, 0.0).unwrap(),
            _permit: daemon.openai().try_permit(4).unwrap(),
            hold: None,
        }
    }

    fn recorded_tokens(daemon: &DaemonState) -> u64 {
        let today = chrono::Local::now().date_naive();
        daemon.budgets().usage(today, 1, None).0[0].tokens
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_never_begins_its_answer_is_given_up_on_and_the_call_still_counts() {
        let (_home, daemon) = daemon();
        let call = call(&daemon);
        let never = std::future::pending::<Result<(), reqwest::Error>>();
        let begun = tokio::time::Instant::now();
        let error = begin(&call, Duration::from_secs(600), never)
            .await
            .unwrap_err();
        assert!(begun.elapsed() >= Duration::from_secs(600));
        let message = error.to_json()["error"]["message"].to_string();
        assert!(message.contains("within 600 s"), "{message}");
        // The server held the request, so the model was used: dropping the call records it.
        assert_eq!(recorded_tokens(&daemon), 0);
        drop(call);
        assert_eq!(recorded_tokens(&daemon), 42);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_that_goes_quiet_is_given_up_on_after_the_idle_timeout() {
        let (_home, daemon) = daemon();
        let call = call(&daemon);
        let hello =
            Bytes::from_static(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n");
        let chunks = futures_util::stream::iter([Ok::<Bytes, reqwest::Error>(hello)])
            .chain(futures_util::stream::pending());
        let (send, mut receive) = mpsc::channel(8);
        let begun = tokio::time::Instant::now();
        pump(call, chunks, None, send, false).await;
        assert!(begun.elapsed() >= STREAM_IDLE_TIMEOUT);
        assert_eq!(STREAM_IDLE_TIMEOUT, Duration::from_secs(300));
        let first = String::from_utf8(receive.recv().await.unwrap().to_vec()).unwrap();
        assert!(first.contains("\"Hi\""), "{first}");
        let second = String::from_utf8(receive.recv().await.unwrap().to_vec()).unwrap();
        assert!(second.contains("sent nothing for 300 s"), "{second}");
        assert!(receive.recv().await.is_none(), "the stream ends");
        // What came before the silence is counted: the prompt, and a reply of two characters.
        assert_eq!(recorded_tokens(&daemon), 43);
    }

    #[test]
    fn a_hosted_endpoint_waits_as_long_as_runtime_max_wait_s_says() {
        let (_home, daemon) = daemon();
        let hosted = ResolvedModel {
            spec: "x:m".into(),
            endpoint: imperium_engine::Endpoint {
                base_url: "http://127.0.0.1:9/v1".into(),
                api_key: None,
            },
            model: "m".into(),
            pricing: None,
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
        };
        assert_eq!(start_limit(&daemon, &hosted), Duration::from_secs(600));
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_stops_reading_is_given_up_on() {
        let (send, mut receive) = mpsc::channel::<Bytes>(1);
        assert!(deliver(&send, Bytes::from_static(b"a")).await);
        // The body is full and nobody reads it: the next chunk waits, then gives up.
        assert!(!deliver(&send, Bytes::from_static(b"b")).await);
        // A reader that has gone is given up on at once.
        receive.close();
        assert!(!deliver(&send, Bytes::from_static(b"c")).await);
    }

    #[test]
    fn a_servers_error_message_is_passed_on() {
        assert_eq!(
            failure_detail(r#"{"error":{"message":"context too long","type":"x"}}"#),
            "context too long"
        );
        assert_eq!(failure_detail(r#"{"error":"nope"}"#), "nope");
        assert_eq!(failure_detail("plain text"), "plain text");
    }
}

#[cfg(test)]
mod charge_tests {
    use super::*;

    #[test]
    fn a_charge_needs_an_amount_and_a_known_currency() {
        let charge = read_charge(&json!({"cost_micro": 1500, "currency": "AUD"})).unwrap();
        assert_eq!(
            (charge.micro, charge.currency),
            (1500, BillingCurrency::Aud)
        );
        for unknown in [
            json!({}),
            json!({"cost_micro": 1500}),
            json!({"cost_micro": 1500, "currency": "EUR"}),
        ] {
            assert!(read_charge(&unknown).is_none(), "{unknown}");
        }
    }
}
