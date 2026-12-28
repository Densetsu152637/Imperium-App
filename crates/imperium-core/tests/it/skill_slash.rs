//! `session.send` and a `/<skill>` message: the daemon invokes the skill only when the client
//! marks the message `typed` (a person typed it); without the flag the text reaches the model
//! as written and no skill counts as loaded.

use crate::common::config::steering_daemon as daemon;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_core::Connection;
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::{AgentEvent, ExtensionKind, SessionEvent};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// A model that answers every request at once, recording each request's messages as JSON text.
async fn serve(seen: Arc<Mutex<Vec<String>>>) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let seen = Arc::clone(&seen);
        async move {
            seen.lock().unwrap().push(body["messages"].to_string());
            let chunk = json!({"choices": [{"delta": {"content": "ok"}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await
}

async fn call(connection: &mut Connection, id: i64, method: &str, params: Value) -> Value {
    let handled = crate::common::rpc::request(connection, id, method, params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(20), deferred)
            .await
            .expect("an answer within 20 s"),
        (None, None) => panic!("no reply"),
    };
    match response.outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{error:?}"),
    }
}

/// Waits for the root agent's turn to end; whether a skill was loaded during it.
async fn turn_loads_skill(events: &mut broadcast::Receiver<AgentEvent>) -> bool {
    let mut loaded = false;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("an event within 15 s")
            .unwrap();
        if event.agent_id != "root" {
            continue;
        }
        match event.event {
            SessionEvent::ExtensionLoaded {
                kind: ExtensionKind::Skill,
                name,
                ..
            } if name == "deploy" => loaded = true,
            SessionEvent::TurnCompleted { .. } => return loaded,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn only_a_typed_message_invokes_a_skill() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = serve(Arc::clone(&seen)).await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let skill = imperium_config::Paths::under(home.path())
        .config_dir()
        .join("skills/deploy");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy the site\ndisable-model-invocation: true\n---\nDeploy to $ARGUMENTS.\n",
    )
    .unwrap();
    let state = daemon(home.path(), &url);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let session_id = session.id().to_string();
    let mut events = session.subscribe();
    let mut connection = Connection::new(Arc::clone(&state));
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 2}});
    call(&mut connection, 1, "system.handshake", handshake).await;

    // No `typed` (an agent's brief, `mcp-serve`, an older client): sent as written.
    let params = json!({"session_id": session_id, "text": "/deploy staging"});
    call(&mut connection, 2, "session.send", params).await;
    assert!(!turn_loads_skill(&mut events).await, "nothing is invoked");
    // Every request so far (a title request may come too) saw the text as written.
    let first = seen.lock().unwrap().join(" ");
    assert!(first.contains("/deploy staging"), "{first}");
    assert!(!first.contains("Deploy to staging."), "{first}");

    // Typed by a person: the skill is invoked with its arguments and counts as loaded.
    let params = json!({"session_id": session_id, "text": "/deploy staging", "typed": true});
    call(&mut connection, 3, "session.send", params).await;
    assert!(turn_loads_skill(&mut events).await, "the skill is invoked");
    let all = seen.lock().unwrap().join(" ");
    assert!(all.contains("Deploy to staging."), "{all}");
}
