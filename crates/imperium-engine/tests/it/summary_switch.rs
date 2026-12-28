//! `IMPERIUM_TEST_FAIL_SUMMARY`: in a debug build every summary call fails, and none is sent. The
//! variable is the whole process's, so the test runs again, alone, in a process that has it.
#![cfg(debug_assertions)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// This test's full name in the `it` program: what the child process is told to run.
const SWITCH_TEST: &str =
    "summary_switch::every_summary_call_fails_and_the_turn_goes_on_without_one";

#[tokio::test]
async fn every_summary_call_fails_and_the_turn_goes_on_without_one() {
    // The workspace forbids `unsafe`, so the test runs itself again with the variable set.
    if std::env::var_os("IMPERIUM_TEST_FAIL_SUMMARY").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([SWITCH_TEST, "--exact", "--test-threads=1"])
            .env("IMPERIUM_TEST_FAIL_SUMMARY", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        // A name that matches no test exits 0 as well, so the child must say that it ran one.
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let mut seen = seen.lock().unwrap();
                seen.push(body);
                let delta = if seen.len() > 8 {
                    json!({"content": "finished"})
                } else {
                    json!({"tool_calls": [{"index": 0, "id": format!("call-{}", seen.len()),
                        "function": {"name": "read_file",
                            "arguments": "{\"path\":\"a.txt\"}"}}]})
                };
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"choices": [{"delta": delta}]})
                    ),
                )
            }
        }),
    );
    let url = crate::common::serve_chat(app).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url,
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            context_window: Some(10_000),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 12,
        loop_guard: imperium_engine::LoopGuardConfig::off(),
        auto_compact_at: Some(0.85),
        // Task scopes (on by default since c62ee2707) would cull the repeated reads and add their
        // four tools; this test is about the path without them.
        harness: imperium_config::HarnessSettings {
            task_scope: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".sessions/s.jsonl"),
        )
    })
    .unwrap();

    let events = crate::common::turn(&session, "read a.txt until you are done").await;

    let requests = requests.lock().unwrap();
    assert!(requests.iter().all(|body| {
        !body["messages"][0]["content"]
            .as_str()
            .is_some_and(|system| system.starts_with("You summarise"))
    }));
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::Notice { message } if message.contains("IMPERIUM_TEST_FAIL_SUMMARY")
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. }))
    );
}
