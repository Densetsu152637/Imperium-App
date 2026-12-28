//! Characterisation of the native turn loop: the order of the events a turn emits across tool
//! rounds, a usage-limit pause, the loop guard, mid-turn compaction and a stop. Clients depend
//! on this order, so a refactor of the loop must leave it as it is.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::{LoopGuardConfig, ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const SUMMARY: &str = "Summary: the agent read a.txt several times.";

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"choices": [{"delta": {"content": content}}]}))
}

fn read_a(id: usize) -> String {
    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
        "id": format!("call-{id}"), "function": {"name": "read_file",
        "arguments": "{\"path\":\"a.txt\"}"}}]}}]}))
}

fn is_summary(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You summarise"))
}

type Script = dyn Fn(usize, &Value) -> axum::response::Response + Send + Sync;

/// An endpoint whose n-th request (from 0) is answered by `script(n, body)`.
async fn serve(script: Arc<Script>) -> String {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let script = Arc::clone(&script);
            async move { script(index, &body) }
        }),
    );
    crate::common::serve_chat(app).await
}

fn sse(body: String) -> axum::response::Response {
    ([("content-type", "text/event-stream")], body).into_response()
}

fn start(
    url: &str,
    dir: &std::path::Path,
    loop_guard: LoopGuardConfig,
    auto_compact_at: Option<f64>,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url.into(),
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            // The built-in tools and the system prompt take about 7,000 tokens: the third read
            // is the one that crosses 0.85 of this window.
            context_window: Some(12_000),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 12,
        loop_guard,
        auto_compact_at,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// The event's variant name, plus the message of the two kinds that carry one worth pinning.
fn label(event: &SessionEvent) -> String {
    let debug = format!("{event:?}");
    let name: String = debug
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    match event {
        SessionEvent::Notice { message } | SessionEvent::TurnFailed { message, .. } => {
            format!("{name}: {message}")
        }
        SessionEvent::ToolStarted { tool, .. } => format!("{name}: {tool}"),
        _ => name,
    }
}

/// Collapses runs of the same label into one with a count.
fn runs(labels: Vec<String>) -> Vec<String> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for label in labels {
        match out.last_mut() {
            Some((last, count)) if *last == label => *count += 1,
            _ => out.push((label, 1)),
        }
    }
    out.into_iter()
        .map(|(label, count)| {
            if count > 1 {
                format!("{label} x{count}")
            } else {
                label
            }
        })
        .collect()
}

/// Everything a turn emits, from the start to its end, with `on_event` called on each event.
async fn record(
    session: &Session,
    text: &str,
    mut on_event: impl FnMut(&SessionEvent),
) -> Vec<String> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        on_event(&event);
        seen.push(label(&event));
        if matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        ) {
            return runs(seen);
        }
    }
}

fn check(actual: &[String], expected: &[&str]) {
    assert_eq!(actual, expected, "{actual:#?}");
}

#[tokio::test]
async fn tool_rounds_and_a_mid_turn_compaction_keep_their_order() {
    let url = serve(Arc::new(|_, body| {
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let summarised = messages.iter().any(|message| {
            message["content"]
                .as_str()
                .is_some_and(|text| text.contains("<conversation-summary>"))
        });
        let reads = messages.iter().filter(|m| m["role"] == "tool").count();
        sse(if is_summary(body) {
            format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices": [{"delta": {"content": SUMMARY}}]}),
                json!({"choices": [], "usage": {"prompt_tokens": 700, "completion_tokens": 40}})
            )
        } else if summarised {
            text("finished")
        } else {
            read_a(reads)
        })
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_400)).unwrap();
    let session = start(&url, dir.path(), LoopGuardConfig::off(), Some(0.85));
    let seen = record(&session, "read a.txt until you are done", |_| {}).await;
    check(&seen, COMPACTION);
}

#[tokio::test]
async fn a_usage_limit_pause_and_the_loop_guard_nudge_keep_their_order() {
    let url = serve(Arc::new(|index, _| match index {
        0 => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "3600")],
            "usage limit reached",
        )
            .into_response(),
        1..=4 => sse(read_a(index)),
        _ => sse(text("done")),
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
    let session = Arc::new(start(&url, dir.path(), LoopGuardConfig::default(), None));
    let resumer = Arc::clone(&session);
    let seen = record(&session, "go", |event| {
        if matches!(event, SessionEvent::Paused { .. }) {
            resumer.resume_now();
        }
    })
    .await;
    check(&seen, LIMIT_AND_GUARD);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_call_is_sent_again_on_resume() {
    let slow = Arc::new(Mutex::new(true));
    let url = serve(Arc::new(move |_, _| {
        // The first call is answered only after a pause the test stops the session within;
        // the call sent again answers at once.
        let pause = std::mem::take(&mut *slow.lock().unwrap());
        if pause {
            std::thread::sleep(Duration::from_millis(1_500));
        }
        sse(text("done"))
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = Arc::new(start(&url, dir.path(), LoopGuardConfig::default(), None));
    let control = Arc::clone(&session);
    let mut stopped = false;
    let mut resumed = false;
    let seen = record(&session, "go", |event| {
        if matches!(event, SessionEvent::TurnStarted { .. }) && !stopped {
            stopped = true;
            let control = Arc::clone(&control);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                control.stop();
                while !control.is_stopped() {
                    tokio::task::yield_now().await;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                control.resume_work();
            });
        }
        resumed |= matches!(event, SessionEvent::WorkStopped {});
    })
    .await;
    assert!(resumed);
    check(&seen, STOPPED);
}

const COMPACTION: &[&str] = &[
    "TurnStarted",
    "StatusChanged",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "CompactionStarted",
    "ModelCallCompleted",
    "ContextCompacted",
    "TextDelta",
    "ModelCallCompleted",
    "ContextBreakdown",
    "TurnCompleted",
];
const LIMIT_AND_GUARD: &[&str] = &[
    "TurnStarted",
    "StatusChanged",
    "Paused",
    "StatusChanged",
    "Resumed",
    "StatusChanged",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "Notice: loop guard: read_file({\"path\":\"a.txt\"}) returned the same result 3 times in a row; the agent is told to change approach",
    "ModelCallCompleted",
    "ContextBreakdown",
    "ToolStarted: read_file",
    "ToolFinished",
    "TextDelta",
    "ModelCallCompleted",
    "ContextBreakdown",
    "TurnCompleted",
];
const STOPPED: &[&str] = &[
    "TurnStarted",
    "StatusChanged",
    "WorkStopped",
    "StatusChanged",
    "Notice: the model call was cancelled because the session was stopped; it is sent again on resume",
    "WorkResumed",
    "StatusChanged",
    "TextDelta",
    "ModelCallCompleted",
    "ContextBreakdown",
    "TurnCompleted",
];
