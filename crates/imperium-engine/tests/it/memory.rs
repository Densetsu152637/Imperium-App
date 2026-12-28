//! Phase 5 exit criterion: a global memory saved in one session is recalled in a new
//! session.

use crate::common::sse;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{MemorySettings, MemoryWrite, WritePolicy};
use imperium_engine::{Session, SessionConfig, SessionMemory};
use imperium_memory::Store;
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// The first session's model saves a memory; every later call answers and records the last
/// user message it was sent.
async fn model(last_user: Arc<Mutex<String>>) -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let step = Arc::clone(&step);
            let last_user = Arc::clone(&last_user);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                if let Some(user) = messages.iter().rev().find(|m| m["role"] == "user") {
                    *last_user.lock().unwrap() = user["content"].as_str().unwrap_or_default().into();
                }
                let body = if step.fetch_add(1, Ordering::SeqCst) == 0 {
                    let arguments = json!({
                        "name": "release-checklist",
                        "description": "How releases are cut",
                        "type": "project",
                        "scope": "global",
                        "body": "Releases are tagged vX.Y.Z from main after the CI gate passes."
                    });
                    sse(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"m",
                        "function":{"name":"memory_remember","arguments":arguments.to_string()}}]}}]}))
                } else {
                    sse(json!({"choices":[{"delta":{"content":"ok"}}]}))
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(id: &str, url: &str, data: &std::path::Path, project: &std::path::Path) -> Session {
    start_with(id, url, data, project, WritePolicy::Ask)
}

fn start_with(
    id: &str,
    url: &str,
    data: &std::path::Path,
    project: &std::path::Path,
    policy: WritePolicy,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", url.into())),
        memory: Some(SessionMemory {
            embedder: None,
            store: Store::new(data),
            settings: MemorySettings {
                write: MemoryWrite {
                    global: policy,
                    ..MemoryWrite::default()
                },
                ..MemorySettings::default()
            },
            environment: None,
        }),
        max_steps: 5,
        ..crate::common::session_config(
            id.into(),
            Workspace::new(project).unwrap(),
            data.join(format!("{id}.jsonl")),
        )
    })
    .unwrap()
}

/// Runs one turn, approving any permission request, and returns its events.
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        if let SessionEvent::PermissionRequested { request_id, .. } = &event {
            session
                .respond(*request_id, PermissionDecision::Allow)
                .unwrap();
        }
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        if let SessionEvent::TurnFailed { message, .. } = &event {
            panic!("{message}");
        }
        seen.push(event);
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn plan_mode_refuses_to_save_a_memory() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let url = model(Arc::new(Mutex::new(String::new()))).await;
    let session = start("planned", &url, data.path(), project.path());
    session.set_permission_mode(imperium_api::PermissionMode::Plan);
    let events = turn(&session, "Remember how we cut releases.").await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::PermissionRequested { .. })),
        "plan mode refuses without asking"
    );
    assert!(events.iter().any(|e| matches!(e,
        SessionEvent::ToolFinished { ok: false, output, .. } if output.contains("plan mode"))));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::MemorySaved { .. }))
    );
    assert!(!data.path().join("memory/global").exists());
}

#[tokio::test]
async fn a_memory_saved_in_one_session_is_recalled_in_the_next() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let last_user = Arc::new(Mutex::new(String::new()));
    let url = model(Arc::clone(&last_user)).await;

    let first = start("first", &url, data.path(), project.path());
    let events = turn(&first, "Remember how we cut releases.").await;
    assert!(events.iter().any(|e| matches!(e,
        SessionEvent::PermissionRequested { tool, .. } if tool == "memory_remember")));
    assert!(events.iter().any(|e| matches!(e,
        SessionEvent::MemorySaved { name, scope } if name == "release-checklist" && scope == "global")));
    assert!(
        data.path()
            .join("memory/global/release-checklist.md")
            .is_file()
    );

    let second = start("second", &url, data.path(), project.path());
    let events = turn(&second, "Cut a release for the new version please").await;
    assert!(events.iter().any(|e| matches!(e,
        SessionEvent::MemoryUsed { names } if names == &["release-checklist"])));
    let sent = last_user.lock().unwrap().clone();
    assert!(sent.starts_with("<relevant-memories>"), "{sent}");
    assert!(sent.contains("tagged vX.Y.Z from main"), "{sent}");
    assert!(
        sent.ends_with("Cut a release for the new version please"),
        "{sent}"
    );
}

#[tokio::test]
async fn a_capped_turn_asks_before_saving_a_memory_even_when_the_policy_is_auto() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let url = model(Arc::new(Mutex::new(String::new()))).await;
    // Without the cap, an auto policy saves without asking.
    let free = start_with("free", &url, data.path(), project.path(), WritePolicy::Auto);
    let events = turn(&free, "Remember how we cut releases.").await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::PermissionRequested { .. }))
    );
    assert!(
        data.path()
            .join("memory/global/release-checklist.md")
            .is_file()
    );
    std::fs::remove_dir_all(data.path().join("memory")).unwrap();

    // In a capped turn it asks, and a refusal saves nothing.
    let url = model(Arc::new(Mutex::new(String::new()))).await;
    let capped = start_with(
        "capped",
        &url,
        data.path(),
        project.path(),
        WritePolicy::Auto,
    );
    capped.workspace().permissions().cap();
    let mut events = capped.subscribe();
    capped.send("Remember how we cut releases.".into()).unwrap();
    let mut asked = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested {
                request_id, tool, ..
            } => {
                asked.push(tool);
                capped
                    .respond(request_id, PermissionDecision::deny_with("no"))
                    .unwrap();
            }
            SessionEvent::MemorySaved { .. } => panic!("saved without approval"),
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!(asked, ["memory_remember"]);
    assert!(!data.path().join("memory/global").exists());
}
