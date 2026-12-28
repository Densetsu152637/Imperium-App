//! With `harness.task_scope` on, a plan step's tool results leave the conversation when the step
//! is done: they are stored whole beside the journal, and one summary block and stubs stand in
//! for them. Every call keeps its result, the request shrinks, and the session goes on.

use crate::common::turn;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::post;
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// How a summary request starts (the summariser's system prompt).
const SUMMARISER: &str = "You summarise one finished piece of a coding agent's work";

const PLAN: &str = r#"{"goal":"ship it","steps":[{"title":"read the files","status":"in_progress"},{"title":"report","status":"pending"}]}"#;
const PLAN_DONE: &str = r#"{"goal":"ship it","steps":[{"title":"read the files","status":"done"},{"title":"report","status":"in_progress"}]}"#;

#[derive(Default)]
struct Fake {
    /// The agent's requests, in order.
    requests: Mutex<Vec<Value>>,
    /// The summary requests, in order.
    summaries: Mutex<Vec<Value>>,
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"choices": [{"delta": {"content": content}}]}))
}

fn call(id: &str, name: &str, arguments: &str) -> String {
    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
        "id": id, "function": {"name": name, "arguments": arguments}}]}}]}))
}

fn system_of(body: &Value) -> String {
    body["messages"][0]["content"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

/// The model sets a plan, reads two files, marks the step done and finishes; a later turn just
/// answers. A summary request gets a summary.
fn reply(fake: &Fake, body: &Value) -> String {
    if system_of(body).starts_with(SUMMARISER) {
        fake.summaries.lock().unwrap().push(body.clone());
        return text("Read a.txt and b.txt: both are numbered lines of filler.");
    }
    fake.requests.lock().unwrap().push(body.clone());
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let last_user = messages
        .iter()
        .rposition(|message| message["role"] == "user")
        .unwrap_or(0);
    if messages[last_user]["content"]
        .as_str()
        .is_some_and(|content| content.contains("second turn"))
    {
        return text("again");
    }
    let results = messages[last_user..]
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    match results {
        0 => call("plan-1", "update_plan", PLAN),
        1 => call("read-a", "read_file", "{\"path\":\"a.txt\"}"),
        2 => call("read-b", "read_file", "{\"path\":\"b.txt\"}"),
        3 => call("plan-2", "update_plan", PLAN_DONE),
        _ => text("finished"),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                let reply = reply(&fake, &body);
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(url: &str, dir: &std::path::Path, task_scope: HarnessMode) -> Session {
    Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url.into(),
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            context_window: Some(100_000),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 20,
        harness: HarnessSettings {
            task_scope,
            ..HarnessSettings::default()
        },
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// Numbered lines of filler, about 10,000 characters.
fn filler(tag: &str) -> String {
    (0..250)
        .map(|n| format!("{tag}-line {n:03} of the file\n"))
        .collect()
}

/// The pairing an OpenAI-style API checks: an assistant message's calls are answered, in
/// order, by the tool messages right after it, and no tool message stands anywhere else.
fn assert_paired(body: &Value) {
    let messages = body["messages"].as_array().unwrap();
    let mut at = 0;
    while at < messages.len() {
        let message = &messages[at];
        match message["role"].as_str() {
            Some("assistant") => {
                let calls = message["tool_calls"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                for (n, call) in calls.iter().enumerate() {
                    let answer = &messages[at + 1 + n];
                    assert_eq!(answer["role"], "tool", "{body}");
                    assert_eq!(answer["tool_call_id"], call["id"], "{body}");
                    assert!(
                        answer["content"]
                            .as_str()
                            .is_some_and(|content| !content.is_empty()),
                        "{body}"
                    );
                }
                at += 1 + calls.len();
            }
            Some("tool") => panic!("a result that answers no call: {body}"),
            _ => at += 1,
        }
    }
}

/// The content of the tool message answering `id` in a request.
fn result_of(body: &Value, id: &str) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .and_then(|message| message["content"].as_str())
        .unwrap_or_else(|| panic!("no result for {id}"))
        .to_string()
}

#[tokio::test]
async fn a_finished_step_leaves_a_summary_and_the_session_goes_on() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), filler("alpha")).unwrap();
    std::fs::write(dir.path().join("b.txt"), filler("beta")).unwrap();
    let session = start(&url, dir.path(), HarnessMode::On);
    turn(&session, "make a plan, then read the files").await;

    let requests = fake.requests.lock().unwrap().clone();
    let summaries = fake.summaries.lock().unwrap().clone();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert_eq!(summaries.len(), 1);
    // The step's results were whole up to the call that closed it.
    let before = &requests[3];
    assert!(result_of(before, "read-a").contains("alpha-line 100"));
    assert!(result_of(before, "read-b").contains("beta-line 100"));
    // The next call reads a summary in place of the first result and a stub for the second.
    let after = &requests[4];
    let first = result_of(after, "read-a");
    assert!(
        first.starts_with("<scope-summary id=\"1\" title=\"read the files\" outcome=\"done\""),
        "{first}"
    );
    assert!(first.contains("labels=\"workspace_file\" untrusted=\"true\">"));
    assert!(first.contains("Read a.txt and b.txt"));
    assert!(first.contains("files touched: a.txt, b.txt\n"));
    assert!(first.ends_with("</scope-summary>"));
    assert_eq!(result_of(after, "read-b"), "[ejected: scope 1]");
    assert!(!after.to_string().contains("alpha-line 100"));
    // The plan's own results stay.
    assert!(result_of(after, "plan-2").starts_with("plan updated"));
    // Every call keeps its result, and the request is far smaller.
    assert_paired(before);
    assert_paired(after);
    let (before_chars, after_chars) = (before.to_string().len(), after.to_string().len());
    assert!(
        after_chars + 10_000 < before_chars,
        "{before_chars} -> {after_chars}"
    );

    // The summary request offered no tools and held the material.
    let summary = &summaries[0];
    assert!(
        summary
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_none_or(Vec::is_empty)),
        "{summary}"
    );
    assert!(summary.to_string().contains("alpha-line 001"));

    // The whole material is in the root agent's store, by scope id (the root agent's scopes are
    // named by a bare id, so its block and stubs say `1`).
    let stored =
        std::fs::read_to_string(dir.path().join(".sessions/s.scopes/root/1.json")).unwrap();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["id"], 1);
    assert_eq!(stored["state"], "ejected");
    let parts = stored["parts"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert!(
        parts[0]["content"]
            .as_str()
            .unwrap()
            .contains("alpha-line 249")
    );
    assert!(
        parts[1]["content"]
            .as_str()
            .unwrap()
            .contains("beta-line 249")
    );
    assert_eq!(parts[0]["label"], "workspace_file");
    assert_eq!(stored["untrusted"], true);

    // The next turn runs on the shortened conversation, and nothing is ejected twice.
    turn(&session, "now a second turn").await;
    let requests = fake.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 6);
    let last = &requests[5];
    assert_paired(last);
    assert_eq!(result_of(last, "read-b"), "[ejected: scope 1]");
    assert_eq!(
        last.to_string().matches("<scope-summary id=").count(),
        1,
        "{last}"
    );
    assert_eq!(fake.summaries.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn with_the_setting_off_nothing_leaves_and_nothing_is_stored() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), filler("alpha")).unwrap();
    std::fs::write(dir.path().join("b.txt"), filler("beta")).unwrap();
    let session = start(&url, dir.path(), HarnessMode::Off);
    turn(&session, "make a plan, then read the files").await;
    let requests = fake.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 5);
    assert!(result_of(&requests[4], "read-a").contains("alpha-line 100"));
    assert!(fake.summaries.lock().unwrap().is_empty());
    assert!(!dir.path().join(".sessions/s.scopes").exists());
}
