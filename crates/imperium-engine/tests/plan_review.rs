//! `plan.approval = "review"`: writes wait for the user's approval of a submitted plan.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::routing::post;
use common::{openai_model, serve_chat, sse, text_body, until};
use imperium_api::PermissionMode;
use imperium_engine::{Session, SessionConfig};
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;

fn call(name: &str, arguments: serde_json::Value) -> String {
    sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":name,"function":{"name":name,"arguments":arguments.to_string()}}
    ]}}]}))
}

/// The root writes, submits a plan, writes again and finishes.
async fn session(dir: &std::path::Path) -> Session {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let step = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                let write = |path: &str| {
                    call(
                        "write_file",
                        serde_json::json!({"path": path, "content": "x"}),
                    )
                };
                let reply = match step {
                    0 => write("early.txt"),
                    1 => call("submit_plan", serde_json::json!({"plan": "write late.txt"})),
                    2 => write("late.txt"),
                    _ => text_body("done"),
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let url = format!("{}/v1", serve_chat(app).await);
    let workspace = Workspace::new(dir).unwrap();
    // Full mode: review holds writes whatever the session's own mode is.
    workspace.permissions().set_mode(PermissionMode::Full);
    workspace.permissions().plan_gate().require_plan_review();
    Session::spawn(SessionConfig {
        model: Some(openai_model("model", url)),
        max_steps: 8,
        ..common::session_config("test".into(), workspace, dir.join(".journal/test.jsonl"))
    })
    .unwrap()
}

/// Runs to the review and returns the events' receiver and the request id.
async fn to_review(
    session: &Session,
) -> (
    tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
    u64,
) {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PlanReviewRequested { .. })
    })
    .await;
    match seen.last().map(|event| &event.event) {
        Some(SessionEvent::PlanReviewRequested { request_id, .. }) => (events, *request_id),
        other => panic!("no review: {other:?}"),
    }
}

#[tokio::test]
async fn writes_run_only_after_the_plan_is_approved() {
    let dir = tempfile::tempdir().unwrap();
    let session = session(dir.path()).await;
    let (mut events, request_id) = to_review(&session).await;
    assert!(!dir.path().join("early.txt").exists());
    assert_eq!(
        session.permission_mode(),
        PermissionMode::Full,
        "not overwritten"
    );

    assert!(session.respond_plan_review(request_id, true, None, None));
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;
    assert!(dir.path().join("late.txt").exists());
    assert!(
        session.workspace().permissions().plan_gate().plan_held(),
        "the approval ends with the turn"
    );
}

#[tokio::test]
async fn a_refusal_and_a_stop_leave_writes_refused() {
    for stop in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let session = session(dir.path()).await;
        let (mut events, request_id) = to_review(&session).await;
        if stop {
            session.stop();
            until(&mut events, "root", |event| {
                matches!(event, SessionEvent::PlanReviewResolved { .. })
            })
            .await;
            assert!(!session.respond_plan_review(request_id, true, None, None));
        } else {
            assert!(session.respond_plan_review(request_id, false, None, None));
            until(&mut events, "root", |event| {
                matches!(event, SessionEvent::TurnCompleted { .. })
            })
            .await;
        }
        assert!(!dir.path().join("late.txt").exists());
    }
}
