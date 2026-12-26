//! With `harness.task_scope` off or absent, the requests a session sends are the same bytes, and
//! with it on they differ only by the task-scope tools in the tool list (nothing in this
//! conversation is large enough to leave): a conversation with the setting off is exactly what it
//! was, and the tools are absent from it. Every later stage keeps the off case identical.

mod common;

use common::turn;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::post;
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// The tools only `harness.task_scope` adds.
const SCOPE_TOOLS: [&str; 3] = ["recall_scope", "begin_task", "end_task"];

const PLAN: &str = r#"{"goal":"ship it","steps":[{"title":"read the file","status":"in_progress"},{"title":"report","status":"pending"}]}"#;

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// The model sets a plan, reads the file, marks the first step done, and finishes.
fn reply(body: &Value) -> String {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let last_user = messages
        .iter()
        .rposition(|message| message["role"] == "user")
        .unwrap_or(0);
    let results = messages[last_user..]
        .iter()
        .filter(|m| m["role"] == "tool")
        .count();
    let call = |id: &str, name: &str, arguments: &str| {
        stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
            "id": id, "function": {"name": name, "arguments": arguments}}]}}]}))
    };
    match results {
        0 => call("plan-1", "update_plan", PLAN),
        1 => call("read-1", "read_file", "{\"path\":\"a.txt\"}"),
        2 => call(
            "plan-2",
            "update_plan",
            r#"{"goal":"ship it","steps":[{"title":"read the file","status":"done"},{"title":"report","status":"in_progress"}]}"#,
        ),
        _ => stream(json!({"choices": [{"delta": {"content": "finished"}}]})),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                ([("content-type", "text/event-stream")], reply(&body))
            }
        }),
    );
    common::serve_chat(app).await
}

fn start(
    url: &str,
    dir: &std::path::Path,
    window: u64,
    auto_compact_at: Option<f64>,
    harness: HarnessSettings,
) -> Session {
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
            context_window: Some(window),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 20,
        auto_compact_at,
        harness,
        ..common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// The requests one session sends for one turn, with the working folder's path made the same.
async fn requests_with(harness: HarnessSettings) -> Vec<String> {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(200)).unwrap();
    let session = start(&url, dir.path(), 100_000, None, harness);
    turn(&session, "make a plan, then read the file").await;
    // The folder can reach the prompt under another spelling than `tempdir` gave: on
    // Windows runners the temp folder is an 8.3 short name (`RUNNER~1`) that the session
    // canonicalises to the long one. Replace every spelling.
    let mut spellings = vec![dir.path().to_string_lossy().to_string()];
    if let Ok(canonical) = std::fs::canonicalize(dir.path()) {
        let canonical = canonical.to_string_lossy().to_string();
        // The verbatim `\\?\` form first, so the bare form never leaves its prefix behind.
        let bare = canonical.trim_start_matches(r"\\?\").to_string();
        spellings.push(canonical);
        spellings.push(bare);
    }
    let requests = fake.requests.lock().unwrap().clone();
    requests
        .iter()
        .map(|body| {
            let mut text = body.to_string();
            for plain in &spellings {
                let escaped = serde_json::to_string(plain).unwrap();
                text = text
                    .replace(escaped.trim_matches('"'), "<dir>")
                    .replace(plain.as_str(), "<dir>");
            }
            text
        })
        .collect()
}

#[tokio::test]
async fn the_setting_defaults_off() {
    assert_eq!(HarnessSettings::default().task_scope, HarnessMode::Off);
}

/// The names of a request's tools.
fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A request without the task-scope tools.
fn without_scope_tools(body: &str) -> Value {
    let mut value: Value = serde_json::from_str(body).unwrap();
    if let Some(tools) = value.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|tool| {
            !tool["function"]["name"]
                .as_str()
                .is_some_and(|name| SCOPE_TOOLS.contains(&name))
        });
    }
    value
}

#[tokio::test]
async fn requests_are_the_same_with_task_scope_off_default_or_on() {
    let default = requests_with(HarnessSettings::default()).await;
    let off = requests_with(HarnessSettings {
        task_scope: HarnessMode::Off,
        ..HarnessSettings::default()
    })
    .await;
    let on = requests_with(HarnessSettings {
        task_scope: HarnessMode::On,
        ..HarnessSettings::default()
    })
    .await;
    assert!(default.len() >= 4, "{default:?}");
    assert_eq!(default, off);
    // Off, the task-scope tools are absent; on, they are offered, and they are all that differs.
    assert_eq!(default.len(), on.len());
    for (plain, scoped) in default.iter().zip(&on) {
        let plain_names = tool_names(&serde_json::from_str(plain).unwrap());
        let scoped_names = tool_names(&serde_json::from_str(scoped).unwrap());
        assert!(!plain_names.is_empty());
        for name in SCOPE_TOOLS {
            assert!(!plain_names.iter().any(|tool| tool == name), "{name}");
            assert!(scoped_names.iter().any(|tool| tool == name), "{name}");
        }
        assert_eq!(scoped_names.len(), plain_names.len() + SCOPE_TOOLS.len());
        assert_eq!(without_scope_tools(plain), without_scope_tools(scoped));
    }
    // The plan call ran, so the scope bookkeeping had something to read.
    assert!(default.iter().any(|body| body.contains("plan updated")));
}
