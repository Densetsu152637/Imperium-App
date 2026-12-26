//! Model calls to the `imperium` endpoint kind through a session, against the fake gateway
//!: text and a tool call, the gateway's charge as the cost,
//! the retry rules, and a `402` as a budget stop that no escalation works around.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    StartFuture, ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec, parse_arguments,
};
use imperium_cloud_fake::{ChatFailure, FakeCloud};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const MODEL: &str = "anthropic/claude-test";

/// A fake whose address the client may treat as the Imperium host, and the `imperium:` model on it.
///
/// A session always offers its built-in tools, and the fake answers a request that offers tools
/// with a call to the first of them. So the model reaches the fake through a pass-through that
/// keeps only the tool named `keep` (or none), which leaves the fake's own behaviour untouched.
async fn gateway(keep: Option<&'static str>) -> (Arc<FakeCloud>, ResolvedModel) {
    gateway_with(keep, None).await
}

/// [`gateway`] where the gateway already ran and charged the first request's id (`conflict_micro`).
async fn gateway_with(
    keep: Option<&'static str>,
    conflict_micro: Option<i64>,
) -> (Arc<FakeCloud>, ResolvedModel) {
    let fake = Arc::new(FakeCloud::start().await);
    let origin = pass_through(Arc::clone(&fake), keep, conflict_micro).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    let model = ResolvedModel {
        spec: format!("imperium:{MODEL}"),
        endpoint: Endpoint {
            base_url: format!("{origin}/v1"),
            api_key: Some(fake.test_key().expose_secret().to_string()),
        },
        model: MODEL.into(),
        // The gateway's charge is the cost; no local price exists for an `imperium` row.
        pricing: None,
        local: false,
        context_window: None,
        kind: "imperium".into(),
        reasoning: Some(true),
    };
    (fake, model)
}

/// A server that forwards every request to `upstream` with its headers (the request id among
/// them) and its body, less the tools other than `keep`; returns its origin.
async fn pass_through(
    fake: Arc<FakeCloud>,
    keep: Option<&'static str>,
    conflict_micro: Option<i64>,
) -> String {
    use axum::body::Bytes;
    use axum::http::{HeaderMap, HeaderName, StatusCode};
    let upstream = fake.url();
    let first = Arc::new(AtomicUsize::new(0));
    let http = reqwest::Client::new();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, body: Bytes| {
            let (http, upstream) = (http.clone(), upstream.clone());
            let (fake, first) = (Arc::clone(&fake), Arc::clone(&first));
            async move {
                if let (Some(micro), 0) = (conflict_micro, first.fetch_add(1, Ordering::SeqCst)) {
                    let id = headers["imperium-request-id"].to_str().unwrap().to_string();
                    fake.script_request_id(
                        fake.test_key(),
                        &id,
                        imperium_cloud_fake::IdState::Charged(
                            imperium_cloud_client::error::Charge {
                                cost_micro: micro,
                                currency: imperium_cloud_client::currency::Currency::Usd,
                            },
                        ),
                    );
                }
                let mut json: Value = serde_json::from_slice(&body).unwrap();
                let kept: Vec<Value> = json["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|tool| Some(tool["function"]["name"].as_str().unwrap_or("")) == keep)
                    .cloned()
                    .collect();
                if kept.is_empty() {
                    json.as_object_mut().unwrap().remove("tools");
                } else {
                    json["tools"] = Value::Array(kept);
                }
                let mut request = http
                    .post(format!("{upstream}/v1/chat/completions"))
                    .body(json.to_string());
                for (name, value) in &headers {
                    if !matches!(name.as_str(), "host" | "content-length") {
                        request = request.header(name, value);
                    }
                }
                let reply = request.send().await.unwrap();
                let status = StatusCode::from_u16(reply.status().as_u16()).unwrap();
                let mut out = HeaderMap::new();
                for (name, value) in reply.headers() {
                    if matches!(name.as_str(), "content-type" | "retry-after") {
                        out.insert(
                            HeaderName::from_bytes(name.as_str().as_bytes()).unwrap(),
                            value.clone(),
                        );
                    }
                }
                (status, out, reply.bytes().await.unwrap())
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    origin
}

/// Offers `echo`, which the fake gateway's model calls with `{"input": "test"}`.
#[derive(Debug, Default)]
struct Echo {
    calls: Mutex<Vec<String>>,
}

#[derive(serde::Deserialize)]
struct EchoArgs {
    input: String,
}

impl ToolProvider for Echo {
    fn start(&self) -> StartFuture<'_> {
        Box::pin(async { Vec::new() })
    }

    fn instructions(&self) -> Option<&str> {
        None
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "echo".into(),
            description: "Echoes its input.".into(),
            parameters: json!({"type": "object", "properties": {"input": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "echo"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "echo".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let args: EchoArgs = parse_arguments(arguments)?;
            self.calls.lock().unwrap().push(args.input.clone());
            Ok(format!("echo: {}", args.input))
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn(
    dir: &tempfile::TempDir,
    model: ResolvedModel,
    catalog: Vec<CatalogModel>,
    escalation_attempts: u32,
    tools: Vec<Arc<dyn ToolProvider>>,
    max_steps: u32,
    gate: Option<Arc<dyn imperium_engine::BudgetGate>>,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(model),
        catalog,
        routing: imperium_config::RoutingSettings {
            escalation_attempts,
            ..imperium_config::RoutingSettings::default()
        },
        tools,
        max_steps,
        budget_gate: gate,
        harness: imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        ..common::session_config(
            "cloud".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".journal/cloud.jsonl"),
        )
    })
    .unwrap()
}

/// What a turn reported.
#[derive(Debug, Default)]
struct Turn {
    text: String,
    notices: Vec<String>,
    failure: Option<String>,
    /// The root's `cost_usd` at the end of the turn.
    cost: Option<f64>,
    /// The `cost_usd` of each model call event.
    call_costs: Vec<Option<f64>>,
    tools_ok: Vec<bool>,
}

async fn run_turn(session: &Session, message: &str, stop_after_tool: bool) -> Turn {
    let mut events = session.subscribe();
    session.send(message.into()).unwrap();
    let mut turn = Turn::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        let from_root = event.agent_id == ROOT_AGENT;
        match event.event {
            SessionEvent::TextDelta { text } if from_root => turn.text.push_str(&text),
            SessionEvent::Notice { message } => turn.notices.push(message),
            SessionEvent::ModelCallCompleted { cost_usd, .. } if from_root => {
                turn.call_costs.push(cost_usd);
            }
            SessionEvent::ToolFinished { ok, .. } if from_root => {
                turn.tools_ok.push(ok);
                if stop_after_tool {
                    break;
                }
            }
            SessionEvent::TurnCompleted { cost_usd, .. } if from_root => {
                turn.cost = cost_usd;
                break;
            }
            SessionEvent::TurnFailed { message, .. } if from_root => {
                turn.failure = Some(message);
                break;
            }
            _ => {}
        }
    }
    turn
}

#[tokio::test]
async fn a_session_on_an_imperium_model_streams_text_and_records_the_gateways_charge() {
    let (fake, model) = gateway(None).await;
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(&dir, model, Vec::new(), 0, Vec::new(), 5, None);
    let turn = run_turn(&session, "say hello", false).await;
    assert_eq!(turn.failure, None);
    assert_eq!(turn.text, "Hello from the Imperium fake.");
    // The usage record holds the ledger's charge: 1,500 micro-units, with no price configured.
    assert_eq!(turn.cost, Some(0.0015));
    assert!(
        turn.call_costs.iter().all(|cost| *cost == Some(0.0015)),
        "{turn:?}"
    );
    assert_eq!(fake.charges().len(), 1);
    assert_eq!(fake.charges()[0].1.cost_micro, 1_500);
    let requests = fake.requests_to("/v1/chat/completions");
    assert_eq!(requests.len(), 1);
    assert!(requests[0].header("imperium-request-id").is_some());
    let body: Value = requests[0].json().unwrap();
    assert_eq!(body["model"], MODEL);
}

#[tokio::test]
async fn a_session_on_an_imperium_model_runs_a_tool() {
    let (fake, model) = gateway(Some("echo")).await;
    let echo = Arc::new(Echo::default());
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(
        &dir,
        model,
        Vec::new(),
        0,
        vec![Arc::clone(&echo) as Arc<dyn ToolProvider>],
        3,
        None,
    );
    let turn = run_turn(&session, "use the tool", true).await;
    assert_eq!(turn.failure, None);
    assert_eq!(turn.tools_ok, [true]);
    assert_eq!(echo.calls.lock().unwrap().as_slice(), ["test"]);
    assert!(!fake.requests_to("/v1/chat/completions").is_empty());
}

/// A `5xx` the engine retries (a `503` pauses and resumes under the session's resume policy) is a
/// new call with a new `Imperium-Request-Id`, never the failed call's id.
#[tokio::test]
async fn the_engines_retry_after_a_503_uses_a_new_request_id() {
    let (fake, model) = gateway(None).await;
    fake.script_chat(ChatFailure::Unavailable);
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(&dir, model, Vec::new(), 0, Vec::new(), 5, None);
    let turn = run_turn(&session, "say hello", false).await;
    assert_eq!(turn.failure, None, "{turn:?}");
    assert_eq!(turn.text, "Hello from the Imperium fake.");
    let ids: Vec<String> = fake
        .requests_to("/v1/chat/completions")
        .iter()
        .map(|request| request.header("imperium-request-id").unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_ne!(ids[0], ids[1], "a retry after a received 5xx is a new call");
}

/// `402` stops the turn with a budget message, is sent once, and no escalation moves the task to
/// a stronger paid model, though `routing.escalation_attempts` allows one.
#[tokio::test]
async fn a_402_is_a_budget_stop_that_no_escalation_works_around() {
    let (fake, weak) = gateway(None).await;
    fake.script_chat(ChatFailure::InsufficientBalance);

    // The root model and the stronger route are ordinary endpoints that count their requests.
    let counted = |requests: Arc<AtomicUsize>, script: Vec<String>| async move {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |_body: axum::Json<Value>| {
                let step = requests.fetch_add(1, Ordering::SeqCst);
                let reply = script
                    .get(step)
                    .cloned()
                    .unwrap_or_else(|| text_body("fixed"));
                async move { ([("content-type", "text/event-stream")], reply) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Endpoint {
            base_url,
            api_key: None,
        }
    };
    let strong_requests = Arc::new(AtomicUsize::new(0));
    let strong = counted(Arc::clone(&strong_requests), Vec::new()).await;
    let spawn_call = json!({"brief": "do it", "model": "weak", "access": "read"}).to_string();
    let root_script = vec![
        call_body("spawn_agent", &spawn_call),
        call_body("await_tasks", "{}"),
    ];
    let root = counted(Arc::new(AtomicUsize::new(0)), root_script).await;
    let plain = |spec: &str, endpoint: Endpoint| ResolvedModel {
        spec: spec.into(),
        endpoint,
        model: "model".into(),
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
        pricing: None,
    };
    let row = |id: &str, model: ResolvedModel, tier| CatalogModel {
        id: id.into(),
        model,
        tier,
        location: imperium_config::Location::Cloud,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let catalog = vec![
        row("weak", weak, imperium_config::Tier::Basic),
        row(
            "strong",
            plain("strong:m", strong),
            imperium_config::Tier::Strong,
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(
        &dir,
        plain("fake:model", root),
        catalog,
        1,
        Vec::new(),
        5,
        None,
    );
    let mut events = session.subscribe();
    session.send("delegate".into()).unwrap();
    let mut notices = Vec::new();
    let mut subagent_failure = None;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        match event.event {
            SessionEvent::Notice { message } => notices.push(message),
            SessionEvent::TurnFailed { message, .. } if event.agent_id != ROOT_AGENT => {
                subagent_failure = Some(message);
            }
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => break,
            _ => {}
        }
    }
    let failure = subagent_failure.expect("the subagent's turn failed");
    assert!(
        failure.contains("balance or a spending cap is used up"),
        "{failure}"
    );
    assert_eq!(
        fake.requests_to("/v1/chat/completions").len(),
        1,
        "a 402 is never retried"
    );
    assert_eq!(
        strong_requests.load(Ordering::SeqCst),
        0,
        "no escalation to a stronger paid model: {notices:?}"
    );
    assert!(
        !notices.iter().any(|notice| notice.contains("retrying on")),
        "{notices:?}"
    );
}

fn text_body(text: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"content":text}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":150,"completion_tokens":10}}"#
    )
}

fn call_body(name: &str, arguments: &str) -> String {
    let call = json!([{"index":0,"id":"a","function":{"name":name,"arguments":arguments}}]);
    let chunk = json!({"choices":[{"delta":{"tool_calls":call}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// A `402` on the root's own call ends the turn with the budget message.
#[tokio::test]
async fn a_402_on_the_root_ends_the_turn_with_a_budget_message() {
    let (fake, model) = gateway(None).await;
    fake.script_chat(ChatFailure::CapExceeded);
    let dir = tempfile::tempdir().unwrap();
    let session = spawn(&dir, model, Vec::new(), 1, Vec::new(), 5, None);
    let turn = run_turn(&session, "say hello", false).await;
    let failure = turn.failure.expect("the turn failed");
    assert!(failure.contains("spending cap is used up"), "{failure}");
    assert_eq!(fake.requests_to("/v1/chat/completions").len(), 1);
}

/// A gate that keeps accounts: counts what it is asked to book, and says it booked it.
#[derive(Debug, Default)]
struct Books {
    charges: Mutex<Vec<Option<f64>>>,
}

impl imperium_engine::BudgetGate for Books {
    fn check(&self, _spec: &str) -> imperium_engine::BudgetVerdict {
        imperium_engine::BudgetVerdict::Go
    }

    fn confirm(&self, _key: &str) {}

    fn record_charge(&self, _spec: &str, cost: Option<f64>, _currency: Option<&str>) -> bool {
        self.charges.lock().unwrap().push(cost);
        true
    }
}

/// A gate that keeps no accounts leaves `record_charge` as it is.
#[derive(Debug)]
struct NoBooks;

impl imperium_engine::BudgetGate for NoBooks {
    fn check(&self, _spec: &str) -> imperium_engine::BudgetVerdict {
        imperium_engine::BudgetVerdict::Go
    }

    fn confirm(&self, _key: &str) {}
}

/// A charged conflict is booked once: through a gate that keeps accounts (and then the turn
/// shows a notice and emits no charge event), or through the event when the gate does not.
#[tokio::test]
async fn a_charged_conflict_is_booked_through_the_gate_or_the_event_never_both() {
    for with_books in [true, false] {
        let (fake, model) = gateway_with(None, Some(5_000)).await;
        let books = Arc::new(Books::default());
        let gate: Arc<dyn imperium_engine::BudgetGate> = if with_books {
            Arc::clone(&books) as Arc<dyn imperium_engine::BudgetGate>
        } else {
            Arc::new(NoBooks)
        };
        let dir = tempfile::tempdir().unwrap();
        let session = spawn(&dir, model, Vec::new(), 0, Vec::new(), 5, Some(gate));
        let mut events = session.subscribe();
        session.send("say hello".into()).unwrap();
        let mut zero_token_costs = Vec::new();
        let mut notices = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("an event within 20 s")
                .unwrap();
            match event.event {
                SessionEvent::ModelCallCompleted {
                    usage, cost_usd, ..
                } if usage.prompt_tokens == 0 && usage.completion_tokens == 0 => {
                    zero_token_costs.push(cost_usd);
                }
                SessionEvent::Notice { message } => notices.push(message),
                SessionEvent::TurnCompleted { cost_usd, .. } => {
                    // The failed attempt's 0.005 and the call's 0.0015.
                    assert!((cost_usd.unwrap() - 0.0065).abs() < 1e-9, "{cost_usd:?}");
                    break;
                }
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        assert_eq!(fake.requests_to("/v1/chat/completions").len(), 2);
        if with_books {
            assert_eq!(books.charges.lock().unwrap().as_slice(), [Some(0.005)]);
            assert!(zero_token_costs.is_empty(), "{zero_token_costs:?}");
            assert!(
                notices.iter().any(|notice| notice.contains("US$0.005")),
                "{notices:?}"
            );
        } else {
            assert_eq!(zero_token_costs, [Some(0.005)]);
        }
    }
}
