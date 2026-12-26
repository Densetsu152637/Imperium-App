//! Compaction on a local thinking model whose chat template refuses contradictory thinking
//! settings, as Qwen4's does: the summary is asked for in a form the template takes, and one
//! that fails all the same leaves the conversation whole.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};

const REFUSAL: &str = "Jinja Exception: Conflicting thinking settings: enable_thinking=false with reasoning_effort=low.";

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
    /// Every summary request is refused, however it is written.
    no_summaries: AtomicBool,
}

impl Fake {
    fn last(&self) -> Value {
        self.requests.lock().unwrap().last().unwrap().clone()
    }

    fn refuses(&self, body: &Value) -> bool {
        let off = body["chat_template_kwargs"]["enable_thinking"] == json!(false);
        (off && body["reasoning_effort"].is_string())
            || (is_summary(body) && self.no_summaries.load(Ordering::SeqCst))
    }
}

fn is_summary(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You summarise"))
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                let refused = fake.refuses(&body);
                let text = if is_summary(&body) { "SUMMARY" } else { "done" };
                fake.requests.lock().unwrap().push(body);
                if refused {
                    return (StatusCode::INTERNAL_SERVER_ERROR, REFUSAL).into_response();
                }
                let chunk = json!({"choices": [{"delta": {"content": text}}]});
                let reply = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                ([("content-type", "text/event-stream")], reply).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

#[derive(Debug)]
struct Runtime {
    url: String,
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.url.clone(), Some(0), None, ())) })
    }
}

fn start(url: &str, dir: &std::path::Path) -> Session {
    Session::spawn(SessionConfig {
        id: "s".into(),
        workspace: Workspace::new(dir).unwrap(),
        model: Some(ResolvedModel {
            spec: "llamacpp:thinker".into(),
            endpoint: Endpoint {
                base_url: String::new(),
                api_key: None,
            },
            model: "thinker".into(),
            pricing: None,
            local: true,
            context_window: Some(100_000),
            kind: "llamacpp".into(),
            reasoning: Some(true),
        }),
        catalog: Vec::new(),
        routing: imperium_config::RoutingSettings::default(),
        clients: Default::default(),
        local: Some(Arc::new(Runtime { url: url.into() })),
        tools: Vec::new(),
        notices: Vec::new(),
        extensions: Default::default(),
        memory: None,
        context: None,
        enforce: imperium_config::Enforce::Warn,
        pre_approved: Vec::new(),
        launcher: None,
        resume: false,
        resume_policy: imperium_engine::default_resume_policy(),
        instructions: None,
        personality: None,
        max_steps: 5,
        loop_guard: Default::default(),
        auto_compact: false,
        auto_compact_at: None,
        attended: true,
        attachments: Default::default(),
        auto_permissions: Default::default(),
        harness: Default::default(),
        background: None,
        checkpoints: None,
        budget_gate: None,
        keep_agent_state: true,
        effort: Default::default(),
        knowledge: Default::default(),
        journal_path: dir.join(".sessions/s.jsonl"),
    })
    .unwrap()
}

async fn turn(session: &Session, text: &str) {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::TurnCompleted { .. } => return,
            SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
}

/// The conversation of a request: its messages after the system prompt.
fn said(body: &Value) -> Vec<String> {
    let messages = body["messages"].as_array().unwrap();
    let text = |message: &Value| message["content"].as_str().unwrap_or_default().to_string();
    messages[1..].iter().map(text).collect()
}

#[tokio::test]
async fn a_summary_is_written_by_a_model_whose_template_refuses_an_effort_without_thinking() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path());
    for text in ["one", "two", "three"] {
        turn(&session, text).await;
    }
    let fit = session.compact().await.expect("the summary was written");
    assert_eq!(fit.compaction.unwrap().summarised_messages, 2);
    let summary = fake.last();
    assert!(is_summary(&summary), "{summary}");
    assert_eq!(summary["chat_template_kwargs"]["enable_thinking"], false);
    turn(&session, "four").await;
    assert!(said(&fake.last())[0].contains("SUMMARY"));
    // The turns themselves think at the session's effort.
    assert_eq!(fake.last()["reasoning_effort"], "medium");
}

#[tokio::test]
async fn a_summary_that_fails_leaves_the_conversation_whole() {
    let fake = Arc::new(Fake::default());
    fake.no_summaries.store(true, Ordering::SeqCst);
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path());
    for text in ["one", "two", "three"] {
        turn(&session, text).await;
    }
    session.compact().await.expect_err("no summary was written");
    turn(&session, "four").await;
    let kept = said(&fake.last());
    assert_eq!(
        kept,
        ["one", "done", "two", "done", "three", "done", "four"]
    );
}
