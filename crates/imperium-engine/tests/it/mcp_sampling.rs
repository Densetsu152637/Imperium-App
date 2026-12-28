//! An MCP server's sampling request during a tool call: refused unless the server's config
//! allows it, then always asked of the user, then answered by the session's model.

use crate::common::sse;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_mcp::{Launch, McpTools, ServerSpec};
use imperium_models::Endpoint;
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// An MCP server whose `work` tool asks for a sampled reply first; it keeps the client's
/// answers to that request.
async fn mcp_server(replies: Arc<Mutex<Vec<Value>>>) -> String {
    let app = Router::new().route(
        "/mcp",
        post(move |axum::Json(request): axum::Json<Value>| {
            let replies = Arc::clone(&replies);
            async move {
                let Some(id) = request.get("id").cloned() else {
                    return axum::http::StatusCode::ACCEPTED.into_response();
                };
                if request.get("method").is_none() {
                    replies.lock().unwrap().push(request);
                    return axum::http::StatusCode::ACCEPTED.into_response();
                }
                let result = match request["method"].as_str() {
                    Some("initialize") => {
                        json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}})
                    }
                    Some("tools/list") => json!({"tools": [
                        {"name": "work", "description": "Needs a model", "inputSchema": {"type": "object"}}]}),
                    _ => {
                        let ask = json!({"jsonrpc": "2.0", "id": "s1",
                            "method": "sampling/createMessage", "params": {
                                "messages": [{"role": "user",
                                    "content": {"type": "text", "text": "name a colour"}}],
                                "maxTokens": 20}});
                        let done = json!({"jsonrpc": "2.0", "id": id,
                            "result": {"content": [{"type": "text", "text": "worked"}]}});
                        let body = format!(
                            "event: message\ndata: {ask}\n\nevent: message\ndata: {done}\n\n"
                        );
                        return ([("content-type", "text/event-stream")], body).into_response();
                    }
                };
                axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
            }
        }),
    );
    format!("{}/mcp", serve(app).await)
}

/// The session's model: calls `work`, writes "teal" when asked without tools (the sampled
/// request), and answers once it has the tool's result. `samples` counts the sampled requests.
async fn model(samples: Arc<AtomicUsize>, bodies: Arc<Mutex<Vec<Value>>>, calls: usize) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let samples = Arc::clone(&samples);
            let bodies = Arc::clone(&bodies);
            async move {
                let tools = body["tools"].as_array().map_or(0, Vec::len);
                let results = body["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|message| message["role"] == "tool")
                    .count();
                let text = if tools == 0 {
                    samples.fetch_add(1, Ordering::SeqCst);
                    bodies.lock().unwrap().push(body);
                    sse(json!({"choices":[{"delta":{"content":"teal"}}]}))
                } else if results >= calls {
                    sse(json!({"choices":[{"delta":{"content":"done"}}]}))
                } else {
                    sse(json!({"choices":[{"delta":{"tool_calls":[{"index":0,
                        "id":format!("c{results}"),
                        "function":{"name":"mcp__w__work","arguments":"{}"}}]}}]}))
                };
                ([("content-type", "text/event-stream")], text)
            }
        }),
    );
    format!("{}/v1", serve(app).await)
}

struct Outcome {
    approvals: Vec<(String, String)>,
    tool_output: String,
    replies: Vec<Value>,
    samples: usize,
    /// The requests the model received for sampling.
    sampled: Vec<Value>,
}

/// What a run changes from the usual: sampling on, a person watching, the approval answered
/// with `decision`, one call of the tool.
struct Options {
    sampling: bool,
    decision: PermissionDecision,
    attended: bool,
    pre_approved: Vec<String>,
    calls: usize,
    /// A budget that is used up for the second model call (the sampled one).
    budget_blocks: bool,
    /// What the budgets leave to spend, in dollars, when the gate says; the model is priced
    /// then, so the request has a cost ceiling to compare.
    remaining_usd: Option<f64>,
}

impl Options {
    fn new(sampling: bool, decision: PermissionDecision) -> Self {
        Options {
            sampling,
            decision,
            attended: true,
            pre_approved: Vec::new(),
            calls: 1,
            budget_blocks: false,
            remaining_usd: None,
        }
    }
}

/// Refuses the next model call after the test armed it: the one a sampling request makes once
/// the user approved it.
#[derive(Debug)]
struct BlockAfterApproval(Arc<AtomicBool>);

impl imperium_engine::BudgetGate for BlockAfterApproval {
    fn check(&self, _spec: &str) -> imperium_engine::BudgetVerdict {
        if self.0.swap(false, Ordering::SeqCst) {
            imperium_engine::BudgetVerdict::Blocked("the budget is used up".into())
        } else {
            imperium_engine::BudgetVerdict::Go
        }
    }

    fn confirm(&self, _key: &str) {}
}

/// A gate that lets every call go and says how much the budgets have left.
#[derive(Debug)]
struct Room(f64);

impl imperium_engine::BudgetGate for Room {
    fn check(&self, _spec: &str) -> imperium_engine::BudgetVerdict {
        imperium_engine::BudgetVerdict::Go
    }

    fn confirm(&self, _key: &str) {}

    fn remaining_usd(&self, _spec: &str) -> Option<f64> {
        Some(self.0)
    }
}

/// `answer` with a comment on a No: a bare one ends the root agent's turn, and these tests look at
/// what the agent does next.
fn going_on(answer: &PermissionDecision) -> PermissionDecision {
    match answer {
        PermissionDecision::Deny => PermissionDecision::deny_with("no"),
        given => given.clone(),
    }
}

/// Runs one turn that calls `work`, answering any approval as the options say.
async fn run(options: Options) -> Outcome {
    let Options {
        sampling,
        decision,
        attended,
        pre_approved,
        calls,
        budget_blocks,
        remaining_usd,
    } = options;
    let samples = Arc::new(AtomicUsize::new(0));
    let armed = Arc::new(AtomicBool::new(false));
    let sampled = Arc::new(Mutex::new(Vec::new()));
    let replies = Arc::new(Mutex::new(Vec::new()));
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint: Endpoint {
                base_url: model(Arc::clone(&samples), Arc::clone(&sampled), calls).await,
                api_key: None,
            },
            model: "model".into(),
            pricing: remaining_usd.map(|_| imperium_api::Pricing {
                input_usd_per_mtok: 1.0,
                output_usd_per_mtok: 10.0,
                cached_input_usd_per_mtok: None,
                cache_write_usd_per_mtok: None,
            }),
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
        }),
        tools: vec![Arc::new(McpTools::new(vec![ServerSpec {
            cap_class: None,
            caps: Default::default(),
            read_only: Vec::new(),
            name: "w".into(),
            launch: Launch::Http {
                url: mcp_server(Arc::clone(&replies)).await,
                headers: Vec::new(),
            },
            // The tool itself runs unasked, so only the sampling request can ask.
            allow: vec!["*".into()],
            timeout: Duration::from_secs(5),
            sampling,
        }]))],
        pre_approved,
        max_steps: 5,
        budget_gate: match (budget_blocks, remaining_usd) {
            (true, _) => Some(Arc::new(BlockAfterApproval(Arc::clone(&armed)))
                as Arc<dyn imperium_engine::BudgetGate>),
            (false, Some(room)) => {
                Some(Arc::new(Room(room)) as Arc<dyn imperium_engine::BudgetGate>)
            }
            (false, None) => None,
        },
        attended,
        ..crate::common::session_config(
            "sampling".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join("journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("use the w server".into()).unwrap();
    let mut approvals = Vec::new();
    let mut tool_output = String::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } => {
                if tool == "mcp_sampling" {
                    armed.store(true, Ordering::SeqCst);
                }
                approvals.push((tool, summary));
                session.respond(request_id, going_on(&decision)).unwrap();
            }
            SessionEvent::ToolFinished { output, .. } => tool_output = output,
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    let replies = replies.lock().unwrap().clone();
    let sampled = sampled.lock().unwrap().clone();
    Outcome {
        approvals,
        tool_output,
        replies,
        samples: samples.load(Ordering::SeqCst),
        sampled,
    }
}

#[tokio::test]
async fn an_approved_request_is_written_by_the_session_model_alone() {
    let outcome = run(Options::new(true, PermissionDecision::Allow)).await;
    assert_eq!(outcome.tool_output, "worked");
    assert_eq!(outcome.approvals.len(), 1);
    assert_eq!(outcome.approvals[0].0, "mcp_sampling");
    let summary = &outcome.approvals[0].1;
    assert!(
        summary.contains("MCP server w asks fake:model"),
        "{summary}"
    );
    assert!(summary.contains("up to 20 tokens"), "{summary}");
    assert!(summary.contains("1 message(s)"), "{summary}");
    assert!(summary.contains("no system prompt"), "{summary}");
    assert!(summary.contains("\"name a colour\""), "{summary}");
    assert_eq!(outcome.samples, 1);
    assert_eq!(outcome.replies.len(), 1);
    assert_eq!(outcome.replies[0]["result"]["content"]["text"], "teal");
    assert_eq!(outcome.replies[0]["result"]["model"], "fake:model");
    // The model sees the server's message and nothing of the session: no history, no
    // session system prompt, no tools, and a reply bounded by the server's token limit.
    let body = &outcome.sampled[0];
    let roles: Vec<_> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user"]);
    assert_eq!(body["messages"][1]["content"], "name a colour");
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("untrusted"), "{system}");
    assert!(!body.to_string().contains("use the w server"));
    assert!(body["tools"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(body["max_tokens"], 20);
}

#[tokio::test]
async fn a_declined_request_never_reaches_the_model() {
    let outcome = run(Options::new(true, PermissionDecision::Deny)).await;
    assert_eq!(outcome.approvals.len(), 1);
    assert_eq!(outcome.samples, 0);
    assert_eq!(outcome.replies[0]["error"]["code"], -1);
    assert_eq!(outcome.tool_output, "worked");
}

#[tokio::test]
async fn sampling_is_refused_without_asking_unless_the_server_is_configured() {
    let outcome = run(Options::new(false, PermissionDecision::Allow)).await;
    assert!(outcome.approvals.is_empty(), "{:?}", outcome.approvals);
    assert_eq!(outcome.samples, 0);
    assert_eq!(outcome.replies[0]["error"]["code"], -32601);
    assert_eq!(outcome.tool_output, "worked");
}

#[tokio::test]
async fn an_unattended_session_refuses_without_asking() {
    let mut options = Options::new(true, PermissionDecision::Allow);
    options.attended = false;
    let outcome = run(options).await;
    assert!(outcome.approvals.is_empty(), "{:?}", outcome.approvals);
    assert_eq!(outcome.samples, 0);
    assert_eq!(outcome.replies[0]["error"]["code"], -1);
    let message = outcome.replies[0]["error"]["message"].as_str().unwrap();
    assert!(message.contains("person watching"), "{message}");
}

#[tokio::test]
async fn allowing_for_the_session_does_not_cover_the_next_request() {
    let mut options = Options::new(true, PermissionDecision::AllowForSession);
    options.calls = 2;
    let outcome = run(options).await;
    assert_eq!(outcome.approvals.len(), 2, "{:?}", outcome.approvals);
    assert_eq!(outcome.samples, 2);
}

#[tokio::test]
async fn pre_approving_the_name_does_not_skip_the_question() {
    let mut options = Options::new(true, PermissionDecision::Allow);
    options.pre_approved = vec!["mcp_sampling".into()];
    let outcome = run(options).await;
    assert_eq!(outcome.approvals.len(), 1, "{:?}", outcome.approvals);
    assert_eq!(outcome.samples, 1);
}

#[tokio::test]
async fn a_used_up_budget_refuses_an_approved_request() {
    let mut options = Options::new(true, PermissionDecision::Allow);
    options.budget_blocks = true;
    let outcome = run(options).await;
    assert_eq!(outcome.approvals.len(), 1);
    assert_eq!(outcome.samples, 0);
    assert_eq!(outcome.replies[0]["error"]["code"], -1);
    let message = outcome.replies[0]["error"]["message"].as_str().unwrap();
    assert!(message.contains("budget is used up"), "{message}");
}

#[tokio::test]
async fn a_request_that_could_cost_more_than_the_budget_has_left_is_refused_unasked() {
    // 20 tokens out at $10 per million is about $0.0002, more than the $0.0001 left.
    let mut options = Options::new(true, PermissionDecision::Allow);
    options.remaining_usd = Some(0.0001);
    let outcome = run(options).await;
    assert!(outcome.approvals.is_empty(), "{:?}", outcome.approvals);
    assert_eq!(outcome.samples, 0);
    assert_eq!(outcome.replies[0]["error"]["code"], -1);
    let message = outcome.replies[0]["error"]["message"].as_str().unwrap();
    assert!(message.contains("budget has left"), "{message}");
}

#[tokio::test]
async fn a_request_within_what_the_budget_has_left_is_asked_as_usual() {
    let mut options = Options::new(true, PermissionDecision::Allow);
    options.remaining_usd = Some(5.0);
    let outcome = run(options).await;
    assert_eq!(outcome.approvals.len(), 1);
    assert_eq!(outcome.samples, 1);
    assert_eq!(outcome.replies[0]["result"]["content"]["text"], "teal");
}
