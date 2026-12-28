//! Permission requests and questions after a daemon restart: an answer to one from before it is
//! refused, and a new request has an id of its own.

use crate::common::config::fake_daemon as daemon;
use crate::common::rpc::immediate_result_id_1 as call;

use std::sync::Arc;
use std::time::Duration;

use imperium_core::Connection;
use imperium_engine::Session;
use imperium_protocol::jsonrpc::codes;
use imperium_protocol::session::SessionEvent;
use serde_json::json;

/// A model that always asks to write a file.
async fn writing_model() -> String {
    let arguments = json!({"path": "out.txt", "content": "x"}).to_string();
    let chunk = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1",
        "function": {"name": "write_file", "arguments": arguments}}]}}]});
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    crate::common::http::serve_completions(move || async move {
        ([("content-type", "text/event-stream")], body)
    })
    .await
}

/// Sends a message and waits for the id of the request its file write raises.
async fn asked(session: &Session) -> u64 {
    let mut events = session.subscribe();
    session.send("write it".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("a request within 20 s")
            .unwrap()
            .event;
        if let SessionEvent::PermissionRequested { request_id, .. } = event {
            return request_id;
        }
    }
}

#[tokio::test]
async fn an_answer_from_before_a_restart_is_refused_and_runs_nothing() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let url = writing_model().await;
    let killed = daemon(home.path(), &url);
    let (session, _) = killed
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let old = asked(&session).await;

    // The first daemon still holds its waiting session, so its record is as a kill leaves it.
    // The kill would release its journal too.
    session.release_journal();
    let state = daemon(home.path(), &url);
    assert_eq!(state.resume_sessions(), 1);
    let session = state.session(&id).unwrap();
    let mut user = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
    let hello =
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 67}});
    call(&mut user, "system.handshake", hello).unwrap();
    let new = asked(&session).await;
    assert!(new > old, "{new} after {old}");

    for (method, answer) in [
        ("session.respond", json!({"decision": "allow"})),
        ("session.respond", json!({"decision": "deny"})),
        ("session.answer", json!({"answers": ["yes"]})),
    ] {
        let mut params = answer;
        params["session_id"] = json!(id);
        params["request_id"] = json!(old);
        let error = call(&mut user, method, params).expect_err("nothing waits for it");
        assert_eq!(error.code, codes::INVALID_PARAMS, "{}", error.message);
        assert!(
            error.message.contains("no longer waits"),
            "{}",
            error.message
        );
    }
    assert!(session.is_asking(), "the new request still waits");
    assert!(!project.path().join("out.txt").exists());
}
