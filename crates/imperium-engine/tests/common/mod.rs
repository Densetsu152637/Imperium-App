//! Shared fixtures for engine integration tests.

// Each integration target uses only the helpers it needs.
#![allow(dead_code)]

use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use imperium_config::Enforce;
use imperium_engine::{ResolvedModel, Session, SessionConfig, default_resume_policy};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use serde_json::Value;
use tokio::sync::broadcast;

/// The common session fixture. Each test supplies its own identity, workspace and journal,
/// plus any model, step cap or integration needed by its scenario.
pub(crate) fn session_config(
    id: String,
    workspace: Workspace,
    journal_path: PathBuf,
) -> SessionConfig {
    SessionConfig {
        id,
        workspace,
        effort: Default::default(),
        model: None,
        catalog: Vec::new(),
        routing: Default::default(),
        clients: Default::default(),
        local: None,
        tools: Vec::new(),
        notices: Vec::new(),
        extensions: Default::default(),
        memory: None,
        context: None,
        enforce: Enforce::Warn,
        pre_approved: Vec::new(),
        launcher: None,
        instructions: None,
        personality: None,
        resume: false,
        resume_policy: default_resume_policy(),
        max_steps: 0,
        loop_guard: Default::default(),
        auto_compact: false,
        auto_compact_at: None,
        harness: Default::default(),
        attachments: Default::default(),
        auto_permissions: Default::default(),
        attended: true,
        keep_agent_state: true,
        journal_path,
        background: None,
        checkpoints: None,
        budget_gate: None,
        knowledge: Default::default(),
    }
}

/// Resolve a hosted fake model with no key, pricing, context cap or reasoning override.
pub(crate) fn openai_model(model: &str, base_url: String) -> ResolvedModel {
    ResolvedModel {
        spec: format!("fake:{model}"),
        endpoint: Endpoint {
            base_url,
            api_key: None,
        },
        model: model.into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

/// Serve a loopback model router for this test's Tokio runtime and return its OpenAI base URL.
pub(crate) async fn serve_chat(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// Encode a single streaming completion chunk followed by the end marker.
pub(crate) fn sse(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Send a prompt and collect its events through successful completion.
pub(crate) async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        assert!(
            !matches!(event, SessionEvent::TurnFailed { .. }),
            "turn failed: {event:?}"
        );
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// Collect events until the named agent emits one matching the predicate.
pub(crate) async fn until(
    events: &mut broadcast::Receiver<AgentEvent>,
    agent: &str,
    wanted: impl Fn(&SessionEvent) -> bool,
) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("an event within 15 s")
            .unwrap();
        let done = event.agent_id == agent && wanted(&event.event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

/// Encode text and the usage frame used by the scripted question and session fakes.
pub(crate) fn text_body(text: &str) -> String {
    let chunk = serde_json::json!({"choices":[{"delta":{"content":text}}]});
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":150,"completion_tokens":10}}"#
    )
}
