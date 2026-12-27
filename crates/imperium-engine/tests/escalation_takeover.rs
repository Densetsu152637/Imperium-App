//! A takeover is capped, can be cancelled and is handed back exactly once. A fake endpoint plays
//! the root and the subagent it delegates to.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::escalation::{Binding, EscalationConfig};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_protocol::escalation::HandbackStatus;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, RejectionKind, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};


fn call(id: &str, name: &str, arguments: &Value) -> String {
    common::sse(
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
    )
}

fn messages<'a>(body: &'a Value, role: &'a str) -> impl DoubleEndedIterator<Item = &'a str> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(move |message| message["role"] == role)
        .map(|message| message["content"].as_str().unwrap_or_default())
}

/// What the taken-over subagent does.
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    Finishes,
    /// Calls a tool again and again.
    NeverFinishes,
    /// Its model call never answers.
    Hangs,
}

async fn serve(takes: Takes) -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (step, reads) = (Arc::clone(&step), Arc::clone(&reads));
            async move {
                let subagent = messages(&body, "system")
                    .next()
                    .is_some_and(|system| system.starts_with("You are an Imperium subagent"));
                let read = || {
                    let n = reads.fetch_add(1, Ordering::SeqCst);
                    let path = json!({"path": format!("missing-{n}.txt")});
                    call(&format!("r{n}"), "read_file", &path)
                };
                let reply = if !subagent {
                    match step.fetch_add(1, Ordering::SeqCst) {
                        0 => call("root0", "spawn_agent", &json!({"brief": "work"})),
                        1 => call("root1", "await_tasks", &json!({})),
                        _ => common::text_body("all done"),
                    }
                } else if messages(&body, "user").any(|text| text.contains("<escalation-takeover>"))
                {
                    match takes {
                        Takes::Finishes => common::text_body("took over"),
                        Takes::NeverFinishes => read(),
                        Takes::Hangs => std::future::pending().await,
                    }
                } else {
                    read()
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    common::serve_chat(app).await
}

fn start(url: &str, dir: &Path) -> Session {
    Session::spawn_with(
        SessionConfig {
            model: Some(common::openai_model("m", url.into())),
            max_steps: 4,
            ..common::session_config(
                "s".into(),
                Workspace::new(dir).unwrap(),
                dir.join(".sessions/s.jsonl"),
            )
        },
        SessionOptions {
            escalation: Some(EscalationConfig {
                binding: Binding {
                    profile: "consul".into(),
                    kinds: vec![RejectionKind::ToolFailed],
                    threshold: 1,
                },
                profiles: imperium_extensions::builtin_profiles(&["consul"]),
                hook: None,
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap()
}

fn handbacks(seen: &[AgentEvent]) -> Vec<HandbackStatus> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::EscalationHandback(handback) => Some(handback.status),
            _ => None,
        })
        .collect()
}

async fn run(takes: Takes) -> Vec<HandbackStatus> {
    let dir = tempfile::tempdir().unwrap();
    let url = serve(takes).await;
    let session = start(&url, dir.path());
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Vec::new();
    if takes == Takes::Hangs {
        seen = common::until(&mut events, "t1", |event| {
            matches!(event, SessionEvent::EscalationTakeover(_))
        })
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        session.cancel_agent("t1").unwrap();
    }
    seen.extend(
        common::until(&mut events, ROOT_AGENT, |event| {
            matches!(event, SessionEvent::TurnCompleted { .. })
        })
        .await,
    );
    handbacks(&seen)
}

#[tokio::test]
async fn a_takeover_that_ends_is_handed_back_once() {
    assert_eq!(run(Takes::Finishes).await, [HandbackStatus::Finished]);
}

#[tokio::test]
async fn a_never_finishing_takeover_stops_at_the_cap() {
    assert_eq!(run(Takes::NeverFinishes).await, [HandbackStatus::Failed]);
}

#[tokio::test]
async fn a_cancelled_takeover_hands_back_cancelled() {
    assert_eq!(run(Takes::Hangs).await, [HandbackStatus::Cancelled]);
}
