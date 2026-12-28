//! `/v1/chat/completions` and `/v1/models`.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use imperium_cloud_client::catalogue::{Capabilities, ModelEntry, ModelList, Pricing, RoutePolicy};
use imperium_cloud_client::chat::{
    ChatChunk, ChatRequest, ChatResponse, Choice, ChunkChoice, CompletionTokensDetails, Content,
    Delta, FinishReason, FunctionCall, FunctionDelta, Message, PromptTokensDetails, Role, ToolCall,
    ToolCallDelta, ToolChoice, ToolChoiceMode, ToolType, Usage,
};
use imperium_cloud_client::currency::Currency;
use imperium_cloud_client::error::{CapKind, Charge, ErrorBody, ErrorCode};
use imperium_cloud_client::key::ApiKey;
use imperium_cloud_client::policy::{DATA_POLICY_HEADER, DataPolicy, REQUEST_ID_HEADER, RequestId};
use imperium_cloud_client::scenario::Scenario;
use imperium_cloud_client::sse::{DONE_EVENT, encode_event};

use crate::util::{api_error, json_response, unix_now};
use crate::world::{
    ChargeEntry, ChatFailure, IdState, MidStreamKind, Shared, World, authenticate, scenario_of,
    unauthorized,
};

const PROMPT_TOKENS: u64 = 12;
const COMPLETION_TOKENS: u64 = 8;

/// Everything decided about a request before the answer starts.
struct Plan {
    key_secret: String,
    key_label: String,
    request: ChatRequest,
    request_id: Option<String>,
    mid: Option<(usize, MidStreamKind)>,
    slow: Option<Duration>,
    charge: Charge,
    tool: Option<String>,
    completion_id: String,
}

fn bad_request(message: &str) -> Response {
    api_error(&ErrorBody::new(ErrorCode::InvalidRequest, message), None)
}

fn conflict(state: IdState) -> Response {
    match state {
        IdState::InFlight => api_error(
            &ErrorBody::new(
                ErrorCode::RequestInFlight,
                "this request id is still being served",
            ),
            Some(1),
        ),
        IdState::Charged(charge) => api_error(
            &ErrorBody::new(
                ErrorCode::RequestCharged,
                "this request id was already served and charged",
            )
            .with_charge(charge),
            None,
        ),
    }
}

fn failure_response(failure: ChatFailure) -> Response {
    let (body, retry) = match failure {
        ChatFailure::Unauthorized => return unauthorized(),
        ChatFailure::InsufficientBalance => (
            ErrorBody::new(ErrorCode::InsufficientBalance, "balance used up")
                .with_cap(CapKind::Balance),
            None,
        ),
        ChatFailure::CapExceeded => (
            ErrorBody::new(ErrorCode::CapExceeded, "daily cap used up").with_cap(CapKind::Daily),
            None,
        ),
        ChatFailure::Forbidden => (
            ErrorBody::new(
                ErrorCode::DataPolicyWidening,
                "the request asked for a weaker data policy than the account default",
            ),
            None,
        ),
        ChatFailure::RateLimited { retry_after_secs } => (
            ErrorBody::new(ErrorCode::RateLimited, "rate limit reached"),
            Some(retry_after_secs),
        ),
        ChatFailure::NoRoute => (
            ErrorBody::new(
                ErrorCode::NoRouteForPolicy,
                "no provider route meets the data policy",
            ),
            None,
        ),
        ChatFailure::ProviderError => (
            ErrorBody::new(ErrorCode::ProviderError, "the provider failed"),
            None,
        ),
        ChatFailure::Unavailable => (
            ErrorBody::new(ErrorCode::ServiceUnavailable, "the ledger is unreachable"),
            Some(1),
        ),
        ChatFailure::MidStream { .. } => (
            ErrorBody::new(ErrorCode::ProviderError, "the provider failed"),
            None,
        ),
    };
    api_error(&body, retry)
}

fn scenario_failure(scenario: Option<Scenario>) -> Option<ChatFailure> {
    match scenario? {
        Scenario::InsufficientBalance => Some(ChatFailure::InsufficientBalance),
        Scenario::RateLimited => Some(ChatFailure::RateLimited {
            retry_after_secs: 1,
        }),
        Scenario::NoRoute => Some(ChatFailure::NoRoute),
        Scenario::ProviderError => Some(ChatFailure::ProviderError),
        Scenario::MidStreamFailure => Some(ChatFailure::MidStream {
            after_chunks: 1,
            kind: MidStreamKind::ErrorEvent,
        }),
        _ => None,
    }
}

/// The function the model calls, when the request offers tools (and does not forbid them).
fn tool_to_call(request: &ChatRequest) -> Option<String> {
    match &request.tool_choice {
        Some(ToolChoice::Mode(ToolChoiceMode::None)) => None,
        Some(ToolChoice::Function(named)) => Some(named.function.name.clone()),
        _ => request
            .tools
            .as_ref()
            .and_then(|tools| tools.first())
            .map(|tool| tool.function.name.clone()),
    }
}

// The error side is the finished HTTP answer; boxing it would only add noise to a test fake.
#[allow(clippy::result_large_err)]
fn prepare(world: &Shared, headers: &HeaderMap, body: &Bytes) -> Result<Plan, Response> {
    let mut w = world.lock().expect("fake world lock");
    let key: ApiKey = authenticate(&w, headers).ok_or_else(unauthorized)?;
    let scenario = scenario_of(Some(&key), headers);
    let request_id = match headers.get(REQUEST_ID_HEADER.to_ascii_lowercase()) {
        None => None,
        Some(value) => {
            let text = value.to_str().unwrap_or("");
            let id = RequestId::parse(text)
                .map_err(|_| bad_request("Imperium-Request-Id must be a ULID"))?;
            Some(id.to_string())
        }
    };
    let id_key = request_id
        .as_ref()
        .map(|id| (key.expose_secret().to_string(), id.clone()));
    if let Some(state) = id_key.as_ref().and_then(|id_key| w.ids.get(id_key)) {
        return Err(conflict(*state));
    }
    let request: ChatRequest = serde_json::from_slice(body)
        .map_err(|_| bad_request("the body is not a chat completion request"))?;

    let mut mid = None;
    if let Some(failure) = scenario_failure(scenario).or_else(|| w.chat_script.pop_front()) {
        match failure {
            ChatFailure::MidStream { after_chunks, kind } if request.stream => {
                mid = Some((after_chunks, kind));
            }
            other => return Err(failure_response(other)),
        }
    }

    let requested = match headers.get(DATA_POLICY_HEADER.to_ascii_lowercase()) {
        None => None,
        Some(value) => Some(
            value
                .to_str()
                .unwrap_or("")
                .parse::<DataPolicy>()
                .map_err(|_| bad_request("unknown Imperium-Data-Policy"))?,
        ),
    };
    let effective = DataPolicy::narrow(w.cfg.data_policy, requested)
        .map_err(|_| failure_response(ChatFailure::Forbidden))?;
    let models = w.models();
    let model = models
        .iter()
        .find(|model| model.id == request.model)
        .ok_or_else(|| {
            api_error(
                &ErrorBody::new(ErrorCode::ModelNotFound, "no such model in the catalogue"),
                None,
            )
        })?;
    if !model.serves(effective) {
        return Err(failure_response(ChatFailure::NoRoute));
    }
    let charge = Charge {
        cost_micro: w.cfg.request_cost_micro,
        currency: w.currency(),
    };
    if w.balance_micro < charge.cost_micro {
        return Err(failure_response(ChatFailure::InsufficientBalance));
    }
    if let Some(id_key) = id_key {
        w.ids.insert(id_key, IdState::InFlight);
    }
    let label = w
        .keys
        .get(key.expose_secret())
        .map_or_else(String::new, |info| info.label.clone());
    let completion_id = w.next_id("chatcmpl-fake");
    Ok(Plan {
        key_secret: key.expose_secret().to_string(),
        key_label: label,
        tool: tool_to_call(&request),
        slow: (scenario == Some(Scenario::Slow)).then_some(w.cfg.slow_hold),
        request,
        request_id,
        mid,
        charge,
        completion_id,
    })
}

fn settle(world: &Shared, plan: &Plan) {
    let mut w = world.lock().expect("fake world lock");
    w.balance_micro -= plan.charge.cost_micro;
    if let Some(id) = &plan.request_id {
        w.ids.insert(
            (plan.key_secret.clone(), id.clone()),
            IdState::Charged(plan.charge),
        );
    }
    w.charges.push(ChargeEntry {
        model: plan.request.model.clone(),
        key_label: plan.key_label.clone(),
        day: crate::util::today(),
        charge: plan.charge,
        prompt_tokens: PROMPT_TOKENS,
        completion_tokens: COMPLETION_TOKENS,
    });
}

fn usage(charge: Charge) -> Usage {
    Usage {
        prompt_tokens: PROMPT_TOKENS,
        completion_tokens: COMPLETION_TOKENS,
        total_tokens: PROMPT_TOKENS + COMPLETION_TOKENS,
        prompt_tokens_details: Some(PromptTokensDetails { cached_tokens: 0 }),
        completion_tokens_details: Some(CompletionTokensDetails {
            reasoning_tokens: 0,
        }),
        cost_micro: charge.cost_micro,
        currency: charge.currency,
    }
}

fn chunk(plan: &Plan, delta: Delta, finish: Option<FinishReason>) -> ChatChunk {
    ChatChunk {
        id: plan.completion_id.clone(),
        object: "chat.completion.chunk".to_string(),
        created: unix_now(),
        model: plan.request.model.clone(),
        choices: vec![ChunkChoice {
            index: 0,
            delta,
            finish_reason: finish,
        }],
        usage: None,
    }
}

/// The content chunks of the answer (everything before the usage chunk).
fn content_chunks(plan: &Plan) -> Vec<ChatChunk> {
    let mut chunks = vec![chunk(
        plan,
        Delta {
            role: Some(Role::Assistant),
            content: Some(String::new()),
            tool_calls: None,
        },
        None,
    )];
    if let Some(name) = &plan.tool {
        let piece = |id: Option<&str>, name: Option<&str>, args: &str| Delta {
            tool_calls: Some(vec![ToolCallDelta {
                index: 0,
                id: id.map(str::to_string),
                kind: id.map(|_| ToolType::Function),
                function: Some(FunctionDelta {
                    name: name.map(str::to_string),
                    arguments: Some(args.to_string()),
                }),
            }]),
            ..Delta::default()
        };
        chunks.push(chunk(
            plan,
            piece(Some("call_fake_1"), Some(name), ""),
            None,
        ));
        chunks.push(chunk(plan, piece(None, None, "{\"input\":"), None));
        chunks.push(chunk(plan, piece(None, None, "\"test\"}"), None));
        chunks.push(chunk(plan, Delta::default(), Some(FinishReason::ToolCalls)));
    } else {
        for word in ["Hello", " from", " the", " Imperium", " fake."] {
            chunks.push(chunk(
                plan,
                Delta {
                    content: Some(word.to_string()),
                    ..Delta::default()
                },
                None,
            ));
        }
        chunks.push(chunk(plan, Delta::default(), Some(FinishReason::Stop)));
    }
    chunks
}

fn answer_message(plan: &Plan) -> (Message, FinishReason) {
    match &plan.tool {
        Some(name) => (
            Message {
                role: Role::Assistant,
                content: None,
                name: None,
                tool_calls: Some(vec![ToolCall {
                    id: "call_fake_1".to_string(),
                    kind: ToolType::Function,
                    function: FunctionCall {
                        name: name.clone(),
                        arguments: "{\"input\":\"test\"}".to_string(),
                    },
                }]),
                tool_call_id: None,
            },
            FinishReason::ToolCalls,
        ),
        None => (
            Message {
                role: Role::Assistant,
                content: Some(Content::Text("Hello from the Imperium fake.".to_string())),
                name: None,
                tool_calls: None,
                tool_call_id: None,
            },
            FinishReason::Stop,
        ),
    }
}

/// `POST /v1/chat/completions`.
pub(crate) async fn completions(
    State(world): State<Shared>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let plan = match prepare(&world, &headers, &body) {
        Ok(plan) => plan,
        Err(response) => return response,
    };
    if plan.request.stream {
        return stream_response(world, plan);
    }
    if let Some(hold) = plan.slow {
        tokio::time::sleep(hold).await;
    }
    settle(&world, &plan);
    let (message, finish) = answer_message(&plan);
    json_response(
        200,
        &ChatResponse {
            id: plan.completion_id.clone(),
            object: "chat.completion".to_string(),
            created: unix_now(),
            model: plan.request.model.clone(),
            choices: vec![Choice {
                index: 0,
                message,
                finish_reason: Some(finish),
            }],
            usage: usage(plan.charge),
        },
    )
}

fn stream_response(world: Shared, plan: Plan) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        if let Some(hold) = plan.slow {
            tokio::time::sleep(hold).await;
        }
        let chunks = content_chunks(&plan);
        for (index, content) in chunks.iter().enumerate() {
            if plan.mid.is_some_and(|(after, _)| after == index) {
                fail_mid_stream(&world, &plan, &tx).await;
                return;
            }
            if tx
                .send(Ok(Bytes::from(encode_event(content))))
                .await
                .is_err()
            {
                // The client went away; the request was dispatched, so it is still charged.
                settle(&world, &plan);
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if plan.mid.is_some() {
            fail_mid_stream(&world, &plan, &tx).await;
            return;
        }
        settle(&world, &plan);
        if plan.request.wants_usage_chunk() {
            let mut last = chunk(&plan, Delta::default(), None);
            last.choices.clear();
            last.usage = Some(usage(plan.charge));
            let _ = tx.send(Ok(Bytes::from(encode_event(&last)))).await;
        }
        let _ = tx.send(Ok(Bytes::from(DONE_EVENT))).await;
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// The injected failure: an error event or a dropped connection. The request was dispatched, so
/// it is settled like a client disconnect: at the full hold, flagged `estimated`, and the id
/// becomes `request_charged`.
async fn fail_mid_stream(
    world: &Shared,
    plan: &Plan,
    tx: &tokio::sync::mpsc::Sender<Result<Bytes, std::io::Error>>,
) {
    settle(world, plan);
    match plan.mid.map(|(_, kind)| kind) {
        Some(MidStreamKind::Disconnect) => {
            let _ = tx
                .send(Err(std::io::Error::other("injected disconnect")))
                .await;
        }
        _ => {
            let body = ErrorBody::new(ErrorCode::ProviderError, "the provider failed mid-stream")
                .with_charge(plan.charge)
                .estimated();
            let _ = tx.send(Ok(Bytes::from(encode_event(&body)))).await;
        }
    }
}

/// `GET /v1/models`.
pub(crate) async fn models(State(world): State<Shared>, headers: HeaderMap) -> Response {
    let w = world.lock().expect("fake world lock");
    if authenticate(&w, &headers).is_none() {
        return unauthorized();
    }
    json_response(
        200,
        &ModelList {
            object: "list".to_string(),
            data: w.models(),
        },
    )
}

impl World {
    /// The catalogue this fake serves.
    pub(crate) fn models(&self) -> Vec<ModelEntry> {
        self.cfg
            .models
            .clone()
            .unwrap_or_else(|| default_models(self.cfg.currency))
    }
}

pub(crate) fn default_models(currency: Currency) -> Vec<ModelEntry> {
    let entry =
        |id: &str, provider: &str, trains: bool, zdr: bool, input: i64, output: i64| ModelEntry {
            id: id.to_string(),
            object: "model".to_string(),
            created: 1_764_000_000,
            owned_by: provider.to_string(),
            pricing: Pricing {
                currency,
                price_version: "2026-11-29".to_string(),
                input_micro_per_mtok: input,
                cached_input_micro_per_mtok: input / 10,
                output_micro_per_mtok: output,
                reasoning_micro_per_mtok: output,
            },
            context_window: 200_000,
            max_output: 16_000,
            capabilities: Capabilities {
                tools: true,
                vision: !trains,
                reasoning: !trains,
                prompt_caching: zdr,
            },
            data_policy: vec![RoutePolicy {
                provider: provider.to_string(),
                trains_on_data: trains,
                retention_days: if zdr { Some(0) } else { Some(30) },
                zdr,
                regions: vec!["us".to_string(), "eu".to_string()],
            }],
        };
    vec![
        entry(
            "anthropic/claude-test",
            "anthropic",
            false,
            true,
            3_000_000,
            15_000_000,
        ),
        entry(
            "openai/gpt-test",
            "openai",
            false,
            false,
            1_250_000,
            10_000_000,
        ),
        entry(
            "community/open-test",
            "community",
            true,
            false,
            100_000,
            400_000,
        ),
    ]
}
