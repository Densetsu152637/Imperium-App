//! `agents.max_concurrent`: a spawn beyond the cap waits and then runs, and one cancelled while
//! it waits ends without a model call.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_engine::{Session, SessionConfig};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

#[derive(Default)]
struct Seen {
    running: AtomicUsize,
    most: AtomicUsize,
    briefs: Mutex<Vec<String>>,
}

fn stream(delta: &Value) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": delta}]})
    )
}

/// The root spawns `first` and `second` at once, awaits them and answers; each subagent takes
/// `slow` to answer.
async fn serve(seen: Arc<Seen>, slow: Duration) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let last = messages.last().cloned().unwrap_or_default();
                let root = body["tools"].as_array().is_some_and(|tools| {
                    tools
                        .iter()
                        .any(|tool| tool["function"]["name"] == "spawn_agent")
                });
                let reply = if root && last["role"] == "user" {
                    let calls: Vec<Value> = ["first", "second"]
                        .iter()
                        .enumerate()
                        .map(|(index, brief)| {
                            json!({"index": index, "id": format!("call-{brief}"),
                                "function": {"name": "spawn_agent",
                                    "arguments": json!({"brief": brief}).to_string()}})
                        })
                        .collect();
                    stream(&json!({"tool_calls": calls}))
                } else if root
                    && last["content"]
                        .as_str()
                        .is_some_and(|text| text.starts_with("started "))
                {
                    stream(&json!({"tool_calls": [{"index": 0, "id": "call-await",
                        "function": {"name": "await_tasks", "arguments": "{}"}}]}))
                } else if root {
                    stream(&json!({"content": "done"}))
                } else {
                    let asked = last["content"].as_str().unwrap_or_default().to_owned();
                    seen.briefs.lock().unwrap().push(asked);
                    let now = seen.running.fetch_add(1, Ordering::SeqCst) + 1;
                    seen.most.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(slow).await;
                    seen.running.fetch_sub(1, Ordering::SeqCst);
                    stream(&json!({"content": "all done"}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

async fn start(slow: Duration) -> (tempfile::TempDir, Arc<Seen>, Session) {
    let project = tempfile::tempdir().unwrap();
    let seen = Arc::new(Seen::default());
    let url = serve(Arc::clone(&seen), slow).await;
    let workspace = Workspace::new(project.path()).unwrap();
    workspace.permissions().set_mode(PermissionMode::Full);
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", url)),
        ..crate::common::session_config(
            "slots".into(),
            workspace,
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    session.set_agent_cap(1);
    (project, seen, session)
}

async fn next(events: &mut broadcast::Receiver<AgentEvent>) -> AgentEvent {
    tokio::time::timeout(Duration::from_secs(20), events.recv())
        .await
        .expect("an event within 20 s")
        .unwrap()
}

#[tokio::test]
async fn a_spawn_beyond_the_cap_waits_and_then_runs() {
    let (_project, seen, session) = start(Duration::from_millis(300)).await;
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let (mut finished, mut waited) = (0, false);
    loop {
        let event = next(&mut events).await;
        match event.event {
            SessionEvent::Notice { message } if event.agent_id != ROOT_AGENT => {
                waited |= message == "waiting for an agent slot";
            }
            SessionEvent::TaskFinished { ok, .. } => {
                assert!(ok);
                finished += 1;
            }
            // A subagent's turn completes too; only the root's ends the run.
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!((finished, waited), (2, true));
    assert_eq!(seen.most.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_task_cancelled_while_queued_makes_no_model_call() {
    let (_project, seen, session) = start(Duration::from_secs(2)).await;
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut cancelled = None;
    loop {
        let event = next(&mut events).await;
        match event.event {
            SessionEvent::Notice { message } if message == "waiting for an agent slot" => {
                session.cancel_agent(&event.agent_id).unwrap();
                cancelled = Some(event.agent_id);
            }
            SessionEvent::TaskFinished { task_id, ok, .. } => {
                assert_eq!(ok, cancelled.as_ref() != Some(&task_id));
            }
            // A subagent's turn completes too; only the root's ends the run.
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert!(cancelled.is_some());
    assert_eq!(seen.briefs.lock().unwrap().len(), 1);
}
