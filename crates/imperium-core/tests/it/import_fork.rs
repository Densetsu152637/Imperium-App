//! Forking an imported session: `session.branch` with an environment makes an ordinary session
//! there and seeds only the conversation from the bundle.

use crate::common::config::fake_daemon as daemon;
use crate::common::events::after_turns;
use crate::common::rpc::reply_message_30 as call;

use std::sync::{Arc, Mutex};

use imperium_core::{Connection, DaemonState};
use serde_json::{Value, json};

/// A model that answers `ok` and records every request.
async fn serve(seen: Arc<Mutex<Vec<Value>>>) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        seen.lock().unwrap().push(body);
        async move {
            let chunk = json!({"choices": [{"delta": {"content": "ok"}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await
}

async fn handshake(mut connection: Connection) -> Connection {
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}}),
    )
    .await
    .unwrap();
    connection
}

async fn user(state: &Arc<DaemonState>) -> Connection {
    handshake(Connection::new(Arc::clone(state)).as_desktop_app_for_tests()).await
}

/// A session with one turn, bundled and imported: the imported session's id.
async fn imported(state: &Arc<DaemonState>, connection: &mut Connection, folder: &str) -> String {
    let (session, _) = state.create_session(folder, None).unwrap();
    let id = session.id().to_string();
    session.send("from the other side".into()).unwrap();
    after_turns(state, &id, 1).await;
    state.archive(&id).unwrap();
    call(
        connection,
        "session.bundle",
        json!({"session_id": id, "dry_run": true}),
    )
    .await
    .unwrap();
    let made = call(connection, "session.bundle", json!({"session_id": id}))
        .await
        .unwrap();
    let path = made["file"]["path"].as_str().unwrap();
    let import = call(connection, "session.import", json!({"path": path}))
        .await
        .unwrap();
    import["session_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn an_imported_session_forks_into_the_chosen_environment_for_the_user_only() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = serve(Arc::clone(&seen)).await;
    let home = tempfile::tempdir().unwrap();
    let there = tempfile::tempdir().unwrap();
    let here = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let source = imported(&state, &mut connection, &there.path().display().to_string()).await;
    let environment = call(
        &mut connection,
        "environments.create",
        json!({"name": "Here", "folders": [here.path()]}),
    )
    .await
    .unwrap();
    let environment = environment["id"].as_str().unwrap().to_string();

    let refused = call(
        &mut connection,
        "session.branch",
        json!({"session_id": source}),
    )
    .await
    .unwrap_err();
    assert!(refused.contains("environment"), "{refused}");
    // A caller that cannot be told from a person (loopback TCP, a phone, an agent's process).
    let mut other = handshake(Connection::new(Arc::clone(&state))).await;
    let sessions = state.archived_sessions().len();
    call(
        &mut other,
        "session.branch",
        json!({"session_id": source, "environment_id": environment}),
    )
    .await
    .unwrap_err();
    assert_eq!(state.archived_sessions().len(), sessions);

    let forked = call(
        &mut connection,
        "session.branch",
        json!({"session_id": source, "environment_id": environment}),
    )
    .await
    .unwrap();
    let id = forked["session_id"].as_str().unwrap().to_string();
    let fork = state.session(&id).expect("the fork runs");
    let summary = state.summary(&fork);
    assert_eq!(
        summary.environment_id.as_deref(),
        Some(environment.as_str())
    );
    assert!(summary.imported_from.is_none());
    assert_eq!(summary.branched_from.unwrap().session_id, source);

    // The system prompt is the one any new session in that environment gets.
    let plain = call(
        &mut connection,
        "session.create",
        json!({"environment_id": environment}),
    )
    .await
    .unwrap();
    let plain = plain["session_id"].as_str().unwrap().to_string();
    state.session(&plain).unwrap().send("plain".into()).unwrap();
    after_turns(&state, &plain, 1).await;
    // A turn's request offers tools; the one that names the session does not, and may be later.
    let turn = || {
        let seen = seen.lock().unwrap();
        let turns = seen.iter().rev().find(|body| body["tools"].is_array());
        turns.unwrap()["messages"].clone()
    };
    let own = turn()[0].to_string().replace(&plain, "SESSION");

    fork.send("go on".into()).unwrap();
    after_turns(&state, &id, 2).await;
    let messages = turn();
    // Alike but for the session's own folders, which are named by its id.
    assert_eq!(messages[0].to_string().replace(&id, "SESSION"), own);
    let text = messages.to_string();
    assert!(text.contains("from the other side"), "{text}");
    assert!(text.contains("go on"), "{text}");
}
