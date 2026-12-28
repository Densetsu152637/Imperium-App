//! A persistent agent on a small window loads its rarely used core tools on demand when its
//! fixed context is over its share, can still call them, and warns when that is not enough.

use std::sync::{Arc, Mutex};

use axum::routing::post;
use axum::{Json, Router};
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};

const OVER: &str = "the fixed context is over its share of the window: ";

/// Searches for `list_dir`, calls it, then answers. Keeps every request.
async fn serve() -> (String, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    let chat = post(move |Json(body): Json<Value>| async move {
        let count = {
            let mut seen = seen.lock().unwrap();
            seen.push(body);
            seen.len()
        };
        let call = |name: &str, arguments: &str| {
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("c{count}"),
                "function": {"name": name, "arguments": arguments}}]}}]})
        };
        let chunk = match count {
            1 => call("tool_search", r#"{"names":["list_dir"]}"#),
            2 => call("list_dir", r#"{"path":"."}"#),
            _ => json!({"choices": [{"delta": {"content": "done"}}]}),
        };
        (
            [("content-type", "text/event-stream")],
            crate::common::sse(chunk),
        )
    });
    let app = Router::new().route("/v1/chat/completions", chat);
    (crate::common::serve_chat(app).await, requests)
}

/// Runs one turn and returns the requests the model got and the turn's events.
async fn run(window: u64, mode: HarnessMode) -> (Vec<Value>, Vec<SessionEvent>) {
    let (base_url, requests) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            context_window: Some(window),
            ..crate::common::openai_model("q", base_url)
        }),
        // More than 35% of a 20,000-token window by itself.
        instructions: Some("alpha ".repeat(8_000)),
        max_steps: 5,
        auto_compact: true,
        harness: HarnessSettings {
            tool_loading: mode,
            ..Default::default()
        },
        ..crate::common::session_config(
            "lean".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".journal/lean.jsonl"),
        )
    })
    .unwrap();
    let events = crate::common::turn(&session, "look at the folder").await;
    let requests = requests.lock().unwrap().clone();
    (requests, events)
}

fn offered(request: &Value) -> Vec<&str> {
    request["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect()
}

fn notices(events: &[SessionEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::Notice { message } => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_rare_tool_is_left_out_of_the_first_request_and_still_runs() {
    let (requests, events) = run(20_000, HarnessMode::On).await;
    let first = offered(&requests[0]);
    assert!(first.contains(&"read_file"), "{first:?}");
    assert!(!first.contains(&"list_dir"), "{first:?}");
    assert!(
        offered(&requests[1]).contains(&"list_dir"),
        "{:?} {events:?}",
        offered(&requests[1])
    );
    let messages = requests[2]["messages"].as_array().unwrap();
    let last = messages.last().unwrap()["content"].as_str().unwrap();
    assert!(last.contains("a.txt"), "{last}");
    let notices = notices(&events);
    let named = |text: &&str| text.contains("loaded on demand: list_dir");
    assert!(notices.iter().any(named), "{notices:?}");
    let warned = notices.iter().filter(|text| text.starts_with(OVER)).count();
    assert_eq!(warned, 1, "{notices:?}");
}

#[tokio::test]
async fn a_large_window_or_loading_off_changes_nothing() {
    for (window, mode) in [(200_000, HarnessMode::On), (20_000, HarnessMode::Off)] {
        let (requests, events) = run(window, mode).await;
        assert!(offered(&requests[0]).contains(&"list_dir"));
        assert!(notices(&events).iter().all(|text| !text.starts_with(OVER)));
    }
}
