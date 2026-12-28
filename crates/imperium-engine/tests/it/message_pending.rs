//! A message sent with `send_from` to an idle session is pending only until its turn ends, and
//! one taken back before then starts no turn.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::common::text_body;
use axum::Router;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use tokio::sync::broadcast;

async fn completed(events: &mut broadcast::Receiver<AgentEvent>) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        if matches!(event.event, SessionEvent::TurnCompleted { .. }) {
            return;
        }
    }
}

#[tokio::test]
async fn a_message_on_an_idle_session_stops_being_pending_and_can_be_taken_back() {
    let requests = Arc::new(AtomicUsize::new(0));
    let served = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_body: axum::Json<serde_json::Value>| {
            served.fetch_add(1, Ordering::SeqCst);
            async { ([("content-type", "text/event-stream")], text_body("done")) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir().unwrap();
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
        ..crate::common::session_config(
            "test".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".journal/test.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();

    // The first turn brings the session to its idle wait.
    session
        .send_from("m1".into(), "one".into(), "schedule".into())
        .unwrap();
    completed(&mut events).await;
    assert!(!session.message_pending("m1"));

    session
        .send_from("m2".into(), "two".into(), "schedule".into())
        .unwrap();
    completed(&mut events).await;
    assert!(!session.message_pending("m2"));

    // Taken back before the idle loop has it: no turn, so the next one is the third request.
    session
        .send_from("m3".into(), "three".into(), "schedule".into())
        .unwrap();
    session.withdraw_message("m3");
    session
        .send_from("m4".into(), "four".into(), "other".into())
        .unwrap();
    completed(&mut events).await;
    assert!(!session.message_pending("m3"));
    assert!(!session.message_pending("m4"));
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}
