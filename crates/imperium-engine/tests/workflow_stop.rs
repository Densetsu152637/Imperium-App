//! A stopped run that may be resumed keeps its working subagents as interrupted, which is what
//! a resumed run takes up again.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentStatus, SessionEvent};
use imperium_tools::Workspace;

/// A session whose root has spawned one child that works until it is ended.
async fn session_with_a_working_child(dir: &std::path::Path) -> Session {
    let requests = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_body: axum::Json<serde_json::Value>| {
            let step = requests.fetch_add(1, Ordering::SeqCst);
            async move {
                // The root spawns once; every later request (the child's) never ends.
                if step > 0 {
                    std::future::pending::<()>().await;
                }
                let call = serde_json::json!([{"index":0,"id":"a","function":
                    {"name":"spawn_agent","arguments":r#"{"brief":"work"}"#}}]);
                let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":call}}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint: Endpoint {
                base_url,
                api_key: None,
            },
            model: "model".into(),
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: None,
        }),
        max_steps: 5,
        ..common::session_config(
            "test".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".journal/test.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("delegate".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        if matches!(event.event, SessionEvent::TaskSpawned { .. }) {
            break;
        }
    }
    session
}

fn children(session: &Session) -> Vec<AgentStatus> {
    session
        .agents()
        .into_iter()
        .filter(|agent| agent.agent_id != "root")
        .map(|agent| agent.status)
        .collect()
}

#[tokio::test]
async fn a_resumable_stop_leaves_the_working_child_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let session = session_with_a_working_child(dir.path()).await;
    session.cancel_workflow(true);
    assert_eq!(children(&session), [AgentStatus::Interrupted]);
}

#[tokio::test]
async fn a_completed_run_ends_the_child_it_left_working() {
    let dir = tempfile::tempdir().unwrap();
    let session = session_with_a_working_child(dir.path()).await;
    session.end_workflow_agents();
    assert_eq!(children(&session), [AgentStatus::Failed]);
}
