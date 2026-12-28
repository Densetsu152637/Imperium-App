//! The `run_workflow` tool: the root has it only in the turn answering a message offered it, and
//! an agent never does.

use crate::common::text_body;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig, WorkflowOffer, WorkflowStarter};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// Every request body the endpoint saw.
type Seen = Arc<Mutex<Vec<Value>>>;

fn call_body(name: &str, arguments: &str) -> String {
    let chunk = json!({"choices":[{"delta":{"tool_calls":[
        {"index":0,"id":"c","function":{"name":name,"arguments":arguments}}
    ]}}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Calls `run_workflow` once per user message, then ends the turn.
async fn endpoint(seen: Seen) -> Endpoint {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let last = body["messages"].as_array().and_then(|m| m.last()).cloned();
                seen.lock().unwrap().push(body);
                let reply = match last {
                    Some(message) if message["role"] == "user" => {
                        call_body("run_workflow", r#"{"workflow":"std:x","args":{"a":1}}"#)
                    }
                    _ => text_body("done"),
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Endpoint {
        base_url,
        api_key: None,
    }
}

fn offered(body: &Value) -> bool {
    body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tool| tool["function"]["name"] == "run_workflow")
}

async fn finish_turn(
    events: &mut tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } => return,
            SessionEvent::TurnFailed { message, .. } => panic!("failed: {message}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn run_workflow_is_offered_and_runs_only_in_the_offered_turn() {
    let seen: Seen = Arc::default();
    let endpoint = endpoint(Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint,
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
    let started: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
    let record = Arc::clone(&started);
    let starter: WorkflowStarter = Arc::new(move |workflow, args| {
        record.lock().unwrap().push((workflow, args));
        Box::pin(async { Ok("run-1".to_string()) })
    });

    // A plain message: the tool is not listed and a call to it starts nothing.
    session.send("run a workflow".into()).unwrap();
    finish_turn(&mut events).await;
    assert!(!offered(&seen.lock().unwrap()[0]));
    assert!(started.lock().unwrap().is_empty());

    seen.lock().unwrap().clear();
    session
        .send_offering_workflow("run a workflow".into(), starter)
        .unwrap();
    finish_turn(&mut events).await;
    assert!(offered(&seen.lock().unwrap()[0]));
    assert_eq!(
        *started.lock().unwrap(),
        [("std:x".to_string(), json!({"a": 1}))]
    );
    // The call answered with the run's id at once.
    let answered = seen.lock().unwrap()[1]["messages"].to_string();
    assert!(answered.contains("started workflow run run-1"));

    // The offer ends with its turn.
    seen.lock().unwrap().clear();
    session.send("again".into()).unwrap();
    finish_turn(&mut events).await;
    assert!(!offered(&seen.lock().unwrap()[0]));
    assert_eq!(started.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_borderline_offer_needs_a_yes_before_the_first_model_call() {
    let seen: Seen = Arc::default();
    let endpoint = endpoint(Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint,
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
    for (answer, agreed) in [("No", false), ("", false), ("Yes", true)] {
        seen.lock().unwrap().clear();
        let starter: WorkflowStarter = Arc::new(|_, _| Box::pin(async { Ok("run-1".to_string()) }));
        let ask = Some("Run this as a workflow swarm (tier 2)?".to_string());
        session
            .send_with_offer(
                "a swarm of bees".into(),
                Vec::new(),
                WorkflowOffer { starter, ask },
            )
            .unwrap();
        let request_id = loop {
            let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("an event within 10 s")
                .unwrap();
            if let SessionEvent::QuestionsAsked { request_id, .. } = event.event {
                break request_id;
            }
        };
        assert!(
            seen.lock().unwrap().is_empty(),
            "asked before any model call"
        );
        session.answer(request_id, vec![answer.into()]).unwrap();
        finish_turn(&mut events).await;
        assert_eq!(offered(&seen.lock().unwrap()[0]), agreed, "{answer:?}");
    }
}
