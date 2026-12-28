//! TOOLFAIL/2: what a refused call tells the model. A session nobody can answer says so instead
//! of reporting a user's decision, and the workflow gate asks only for context an agent has not
//! loaded yet, in any turn.

use crate::common::sse;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::Enforce;
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use imperium_workflow::{ContextIndex, Pack};
use serde_json::{Value, json};

fn call(name: &str, arguments: Value) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":name,
        "function":{"name":name,"arguments":arguments.to_string()}}]}}]}),
    )
}

fn text(content: &str) -> String {
    sse(json!({"choices":[{"delta":{"content":content}}]}))
}

/// The references listed as required in the manifest of the latest user message.
fn required_refs(body: &Value) -> Vec<String> {
    let user = last_user(body);
    user.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(" (required"))
        .map(|(reference, _)| reference.to_string())
        .collect()
}

fn last_user(body: &Value) -> String {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// Tool results after the latest user message: the step of the current turn.
fn step(body: &Value) -> usize {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let from = messages
        .iter()
        .rposition(|m| m["role"] == "user")
        .map_or(0, |at| at + 1);
    messages[from..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .count()
}

/// How many turns have started: user messages in the conversation.
fn turn(body: &Value) -> usize {
    body["messages"]
        .as_array()
        .map_or(0, |m| m.iter().filter(|m| m["role"] == "user").count())
}

async fn serve(app: Router) -> String {
    crate::common::serve_chat(app).await
}

fn model(url: &str) -> ResolvedModel {
    ResolvedModel {
        spec: "cloud:root".into(),
        endpoint: Endpoint {
            base_url: url.into(),
            api_key: None,
        },
        model: "root".into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

fn config(
    dir: &std::path::Path,
    url: &str,
    context: Option<ContextIndex>,
    enforce: Enforce,
) -> SessionConfig {
    SessionConfig {
        model: Some(model(url)),
        context: context.map(Arc::new),
        enforce,
        max_steps: 8,
        ..crate::common::session_config(
            "refusal".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".journal.jsonl"),
        )
    }
}

/// What the finished tool calls of the next turn said, answering every permission request with
/// `answer`; ends at the turn's completion.
async fn run_turn(
    events: &mut tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
    session: &Session,
    answer: PermissionDecision,
) -> Vec<(bool, String)> {
    let mut results = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::ToolFinished { ok, output, .. } => results.push((ok, output)),
            SessionEvent::PermissionRequested { request_id, .. } => {
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::TurnCompleted { .. } => return results,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
}

/// A model that writes a file, whatever it is told, then reports.
async fn writing_model() -> String {
    serve(Router::new().route(
        "/v1/chat/completions",
        post(|axum::Json(body): axum::Json<Value>| async move {
            let reply = match step(&body) {
                0 => call("write_file", json!({"path": "out.txt", "content": "x"})),
                _ => text("done"),
            };
            ([("content-type", "text/event-stream")], reply)
        }),
    ))
    .await
}

#[tokio::test]
async fn a_headless_denial_says_nobody_can_approve_and_a_users_denial_says_so() {
    for (headless, expect, absent) in [
        (
            true,
            "denied: headless evaluation has no one to approve",
            "The user denied",
        ),
        (false, "The user denied this action.", "headless"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let url = writing_model().await;
        let session = Session::spawn_with(
            config(dir.path(), &url, None, Enforce::Off),
            SessionOptions {
                headless,
                ..SessionOptions::default()
            },
        )
        .unwrap();
        let mut events = session.subscribe();
        session.send("write it".into()).unwrap();
        let results = run_turn(&mut events, &session, PermissionDecision::Deny).await;
        let (ok, output) = &results[0];
        assert!(!ok);
        assert!(output.starts_with(expect), "headless={headless}: {output}");
        assert!(!output.contains(absent), "headless={headless}: {output}");
        // Either way the message names the next step.
        assert!(
            output.contains("blocked") || output.contains("ask the user"),
            "{output}"
        );
        assert!(!dir.path().join("out.txt").exists());
    }
}

#[tokio::test]
async fn the_context_gate_does_not_ask_again_for_what_an_earlier_turn_loaded() {
    let pack = tempfile::tempdir().unwrap();
    std::fs::write(pack.path().join("AGENTS.md"), "Rules.\n").unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("AGENTS.md"), "Project rules.\n").unwrap();
    let context = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());

    // Turn one loads what the manifest requires, then writes. Turn two writes at once.
    let url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|axum::Json(body): axum::Json<Value>| async move {
            let file = format!("turn{}.txt", turn(&body));
            let write = json!({"path": file, "content": "x"});
            let reply = match (turn(&body), step(&body)) {
                (1, 0) => call("context_load", json!({"references": required_refs(&body)})),
                (1, 1) => call("write_file", write),
                (2, 0) => call("write_file", write),
                _ => text("done"),
            };
            ([("content-type", "text/event-stream")], reply)
        }),
    ))
    .await;
    let session = Session::spawn(config(
        project.path(),
        &url,
        Some(context),
        Enforce::RequiredBeforeAction,
    ))
    .unwrap();
    let mut events = session.subscribe();

    session.send("first".into()).unwrap();
    let first = run_turn(&mut events, &session, PermissionDecision::Allow).await;
    assert!(first.iter().all(|(ok, _)| *ok), "{first:?}");
    assert!(project.path().join("turn1.txt").is_file());

    session.send("second".into()).unwrap();
    let second = run_turn(&mut events, &session, PermissionDecision::Allow).await;
    assert!(
        second
            .iter()
            .all(|(ok, output)| *ok && !output.contains("load the required context first")),
        "the gate re-armed for context loaded in turn one: {second:?}"
    );
    assert!(project.path().join("turn2.txt").is_file());
}

#[tokio::test]
async fn a_gate_refusal_names_the_rule_and_the_next_step() {
    let pack = tempfile::tempdir().unwrap();
    std::fs::write(pack.path().join("AGENTS.md"), "Rules.\n").unwrap();
    let project = tempfile::tempdir().unwrap();
    let context = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], project.path());
    let url = writing_model().await;
    let session = Session::spawn(config(
        project.path(),
        &url,
        Some(context),
        Enforce::RequiredBeforeAction,
    ))
    .unwrap();
    let mut events = session.subscribe();
    session.send("write it".into()).unwrap();
    let results = run_turn(&mut events, &session, PermissionDecision::Allow).await;
    let (ok, output) = &results[0];
    assert!(!ok);
    for part in ["workflow gate", "context_load", "repeat this call"] {
        assert!(output.contains(part), "{part}: {output}");
    }
}

/// Issue #878: a file tool's call on a path in a pack's folder is still refused, without asking
/// the user, and the refusal names the reference that serves the file.
#[tokio::test]
async fn a_refused_pack_path_names_its_reference_and_opens_nothing() {
    let pack = tempfile::tempdir().unwrap();
    std::fs::write(pack.path().join("AGENTS.md"), "Rules of the pack.\n").unwrap();
    let project = tempfile::tempdir().unwrap();
    let loaded = Pack::load(pack.path()).unwrap();
    let reference = format!("load {}:AGENTS.md with context_load", loaded.name);
    let context = ContextIndex::new(vec![loaded], project.path());
    let entry = pack.path().join("AGENTS.md").display().to_string();
    let url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let entry = entry.clone();
            async move {
                let reply = match step(&body) {
                    0 => call("read_file", json!({"path": entry})),
                    1 => call("grep", json!({"pattern": "Rules", "path": entry})),
                    2 => call("write_file", json!({"path": entry, "content": "x"})),
                    _ => text("done"),
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    ))
    .await;
    let session =
        Session::spawn(config(project.path(), &url, Some(context), Enforce::Off)).unwrap();
    let mut events = session.subscribe();
    session.send("look at the pack".into()).unwrap();
    let results = run_turn(&mut events, &session, PermissionDecision::Allow).await;
    assert_eq!(results.len(), 3, "{results:?}");
    for (ok, output) in &results {
        assert!(!ok, "{output}");
        assert!(output.contains(&reference), "{output}");
        assert!(!output.contains("Rules of the pack"), "{output}");
    }
    assert_eq!(
        std::fs::read_to_string(pack.path().join("AGENTS.md")).unwrap(),
        "Rules of the pack.\n"
    );
}
