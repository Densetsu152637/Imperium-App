//! A scripted model and a turn runner for the default-tier command tests. Each of those tests is
//! its own test process: the guarded folders are process-wide, and a test's are deleted with it.

use crate::common::http::sse;

use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use serde_json::{Value, json};

/// A model that makes one `run_command` call per request, in order, then replies.
pub async fn fake_model(commands: Vec<String>) -> String {
    let commands = Arc::new(commands);
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let commands = Arc::clone(&commands);
        async move {
            let done = body["messages"].as_array().map_or(0, |messages| {
                messages.iter().filter(|m| m["role"] == "tool").count()
            });
            let body = match commands.get(done) {
                Some(command) => sse(json!({"choices":[{"delta":{"tool_calls":[{
                    "index": 0, "id": format!("c{done}"),
                    "function": {"name": "run_command",
                                 "arguments": json!({"command": command}).to_string()}
                }]}}]})),
                None => sse(json!({"choices":[{"delta":{"content":"Done."}}]})),
            };
            ([("content-type", "text/event-stream")], body)
        }
    })
    .await
}

pub async fn call(connection: &mut Connection, method: &str, params: Value) -> Value {
    let handled = crate::common::rpc::request(connection, 2, method, params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(60), deferred)
            .await
            .expect("a reply within 60 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

/// Runs one turn, approving every request (the user saying yes), and returns what each command
/// answered, `(ok, output)`.
pub async fn run_turn(state: &Arc<DaemonState>, session_id: &str) -> Vec<(bool, String)> {
    let session = state.session(session_id).unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut results = Vec::new();
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::PermissionRequested { request_id, .. } => {
                    session
                        .respond(request_id, PermissionDecision::Allow)
                        .unwrap();
                }
                SessionEvent::ToolFinished { ok, output, .. } => results.push((ok, output)),
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends");
    results
}
