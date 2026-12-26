//! `spawn_agent`'s `deadline_s` is checked before anything starts: a value outside 10 to 86,400
//! seconds is refused with a message the model reads, and no subagent runs.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::{ChatMessage, Effort, FunctionCall, ToolCall};
use imperium_engine::{ChatClient, ChatClients, ResolvedModel, Session, SessionConfig};
use imperium_models::{ChatFuture, ChatRequest, Completion, Endpoint};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;

/// Spawns one subagent with the deadline the user's message names, and keeps what the tool
/// answered.
#[derive(Debug, Default)]
struct Recorder {
    arguments: &'static str,
    results: Mutex<Vec<String>>,
    calls: Mutex<usize>,
}

impl ChatClient for Recorder {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            *self.calls.lock().unwrap() += 1;
            let result = request
                .messages
                .iter()
                .rev()
                .find_map(|message| match message {
                    ChatMessage::Tool { content, .. } => Some(content.clone()),
                    _ => None,
                });
            let tool_calls = match result {
                Some(result) => {
                    self.results.lock().unwrap().push(result);
                    Vec::new()
                }
                None => vec![ToolCall {
                    id: "c1".into(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: "spawn_agent".into(),
                        arguments: self.arguments.into(),
                    },
                }],
            };
            if tool_calls.is_empty() {
                on_text("done");
            }
            Ok(Completion {
                text: if tool_calls.is_empty() {
                    "done".into()
                } else {
                    String::new()
                },
                tool_calls,
                ..Completion::default()
            })
        })
    }
}

/// Runs one turn whose model calls `spawn_agent` with `arguments`, and returns what the tool
/// answered. Fails unless only the root called a model (no subagent was started).
async fn refused(arguments: &'static str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder {
        arguments,
        ..Recorder::default()
    });
    let mut clients = ChatClients::default();
    let shared = Arc::clone(&recorder);
    clients.register("recorder", move |_http, _endpoint| {
        Arc::clone(&shared) as Arc<dyn ChatClient>
    });
    let session = Session::spawn(SessionConfig {
        effort: Effort::Medium,
        model: Some(ResolvedModel {
            spec: "custom:plain".to_string(),
            endpoint: Endpoint {
                base_url: "http://unreachable.invalid/v1".into(),
                api_key: None,
            },
            model: "plain".into(),
            pricing: None,
            local: false,
            context_window: None,
            kind: "recorder".into(),
            reasoning: None,
        }),
        clients,
        max_steps: 5,
        keep_agent_state: false,
        ..common::session_config(
            "deadline".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join("journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("turn failed: {message}"),
            _ => {}
        }
    }
    let results = recorder.results.lock().unwrap().clone();
    assert_eq!(results.len(), 1, "{results:?}");
    // Only the root called a model: no subagent was started.
    assert_eq!(*recorder.calls.lock().unwrap(), 2);
    results[0].clone()
}

#[tokio::test]
async fn a_deadline_under_ten_seconds_is_refused_with_a_message() {
    let result = refused(r#"{"brief":"look","deadline_s":5}"#).await;
    assert!(
        result.contains("deadline_s must be between 10 and 86400") && result.contains('5'),
        "{result}"
    );
}

#[tokio::test]
async fn a_deadline_over_a_day_is_refused_with_a_message() {
    let result = refused(r#"{"brief":"look","deadline_s":86401}"#).await;
    assert!(
        result.contains("deadline_s must be between 10 and 86400") && result.contains("86401"),
        "{result}"
    );
}

#[tokio::test]
async fn a_deadline_that_is_not_a_whole_number_is_refused() {
    let result = refused(r#"{"brief":"look","deadline_s":30.5}"#).await;
    assert!(result.contains("30.5"), "{result}");
}
