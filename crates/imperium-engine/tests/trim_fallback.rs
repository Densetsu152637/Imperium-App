//! When a summary cannot be had the conversation still has to fit: old tool results are
//! stubbed, oldest first, with the brief and the recent turns kept; and a conversation that
//! cannot fit its model's window even so ends the turn without a request being sent.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const WINDOW: u64 = 14_000;

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

impl Fake {
    fn turns(&self) -> Vec<Value> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|body| !is_summary(body))
            .cloned()
            .collect()
    }

    fn total(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

fn is_summary(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You summarise"))
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Reads a.txt when a user message is the last thing it sees, finishes after a result; every
/// summary request fails.
async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                if is_summary(&body) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "no summary today").into_response();
                }
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let reads = messages.iter().filter(|m| m["role"] == "tool").count();
                let after_user = messages.last().is_some_and(|m| m["role"] == "user");
                let reply = if after_user {
                    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                        "id": format!("call-{reads}"), "function": {"name": "read_file",
                        "arguments": "{\"path\":\"a.txt\"}"}}]}}]}))
                } else {
                    stream(json!({"choices": [{"delta": {"content": "finished"}}]}))
                };
                ([("content-type", "text/event-stream")], reply).into_response()
            }
        }),
    );
    common::serve_chat(app).await
}

fn start_in(
    url: &str,
    dir: &std::path::Path,
    auto_compact_at: Option<f64>,
    window: u64,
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
            context_window: Some(window),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 12,
        auto_compact_at,
        harness: imperium_config::HarnessSettings {
            // The summary is what fails; clearing stale results first would hide the fallback.
            clear_stale_results: false,
            ..Default::default()
        },
        ..common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// Sends `text` and returns the events up to the turn's end (completed or failed).
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        let done = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn tool_texts(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn a_failed_summary_stubs_old_tool_results_and_keeps_the_brief_and_the_recent_turns() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(2_000)).unwrap();
    let session = start_in(&url, dir.path(), Some(0.85), WINDOW);

    let mut notices = Vec::new();
    for round in 0..8 {
        let events = turn(&session, &format!("brief {round}: read a.txt")).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
            "round {round}: {events:?}"
        );
        for event in events {
            if let SessionEvent::Notice { message } = event {
                notices.push(message);
            }
        }
    }

    assert!(
        notices.iter().any(|m| m.contains("could not be compacted")),
        "the summary failed: {notices:?}"
    );
    assert!(
        notices.iter().any(|m| m.contains("trimmed")),
        "old results were trimmed: {notices:?}"
    );
    let turns = fake.turns();
    let last = turns.last().unwrap();
    let results = tool_texts(last);
    assert!(!results.is_empty());
    let stubbed = results
        .iter()
        .filter(|text| text.starts_with("[result cleared: "))
        .count();
    assert!(stubbed > 0, "old results are stubs: {results:?}");
    // The newest result is whole, and the calls stay: every result still answers a call.
    assert!(!results.last().unwrap().starts_with("[result cleared: "));
    assert_eq!(
        last["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "assistant" && message["tool_calls"].is_array())
            .count(),
        results.len()
    );
    // The first brief is still the first user message.
    let first_user = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap();
    assert!(
        first_user["content"].as_str().unwrap().contains("brief 0"),
        "{first_user}"
    );
}

#[tokio::test]
async fn a_conversation_that_cannot_fit_the_window_fails_the_turn_without_a_request() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    // A window smaller than the system prompt and tools alone (about 5,200 tokens): nothing in
    // the conversation can be trimmed, and compaction is off.
    let session = start_in(&url, dir.path(), None, 4_000);

    let events = turn(&session, "hello").await;

    let failure = events.iter().find_map(|event| match event {
        SessionEvent::TurnFailed { message, .. } => Some(message.clone()),
        _ => None,
    });
    let message =
        failure.unwrap_or_else(|| panic!("the turn failed: {events:?} requests {}", fake.total()));
    assert!(message.contains("does not fit"), "{message}");
    assert_eq!(fake.total(), 0, "no request was sent");
}

/// A loose sanity check, not the engine's count: a request body's serialized size at four
/// characters a token. The engine counts JSON more densely, so this is not an over-estimate.
fn approx_tokens(request: &Value) -> u64 {
    request.to_string().len() as u64 / 4
}

#[tokio::test]
async fn an_oversized_but_trimmable_conversation_is_trimmed_and_sent_once_within_the_window() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(2_000)).unwrap();
    // Compaction is off: only the pre-request fit can keep the conversation within the window.
    let session = start_in(&url, dir.path(), None, WINDOW);

    let mut trimmed_round = None;
    for round in 0..10 {
        let before = fake.total();
        let events = turn(&session, &format!("brief {round}: read a.txt")).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
            "round {round}: {events:?}"
        );
        let trimmed = events.iter().any(
            |event| matches!(event, SessionEvent::Notice { message } if message.contains("trimmed")),
        );
        if trimmed {
            // One request for the read, one for the reply: the trim cost no extra request and
            // none was sent over the window.
            assert_eq!(fake.total() - before, 2, "requests in the trimmed round");
            trimmed_round = Some(round);
            break;
        }
    }
    assert!(
        trimmed_round.is_some(),
        "the conversation outgrew the window"
    );
    for request in fake.turns() {
        assert!(
            approx_tokens(&request) <= WINDOW,
            "a request exceeded the window: {} tokens",
            approx_tokens(&request)
        );
    }
}

#[tokio::test]
async fn a_trimmable_conversation_that_still_overflows_fails_the_turn_without_a_request() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    // Small results at first, then one that fills the room: the window holds the system
    // prompt and tools (about 5,200 tokens) and little more.
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(400)).unwrap();
    let session = start_in(&url, dir.path(), None, 6_500);

    // Two ordinary rounds leave old tool results that can be trimmed.
    for round in 0..2 {
        let events = turn(&session, &format!("brief {round}: read a.txt")).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
            "round {round}: {events:?}"
        );
    }
    let before = fake.total();

    // The next read is larger, and it is the newest result, which is never trimmed: after the
    // read the request for the reply cannot be made to fit even with the old results gone.
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(2_000)).unwrap();
    let events = turn(&session, "brief 2: read a.txt").await;

    assert!(
        events.iter().any(
            |event| matches!(event, SessionEvent::Notice { message } if message.contains("trimmed"))
        ),
        "old results were trimmed first: {events:?}"
    );
    let failure = events.iter().find_map(|event| match event {
        SessionEvent::TurnFailed { message, .. } => Some(message.clone()),
        _ => None,
    });
    let message = failure.unwrap_or_else(|| panic!("the turn failed: {events:?}"));
    assert!(message.contains("does not fit"), "{message}");
    assert_eq!(
        fake.total(),
        before + 1,
        "only the read was requested; the oversized reply request was never sent"
    );
}
