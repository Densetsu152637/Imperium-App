//! `done_with` and recall by path and by words: what was declared finished leaves as stubs that
//! carry the note, the kept paths stay, and the stored bytes are found again. With task scopes
//! off neither is offered.

mod common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::post;
use common::turn;
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_tools::Workspace;
use serde_json::{Value, json};

const READS: usize = 16;
/// The reads made before `done_with`.
const EARLY: usize = 6;

fn stream(delta: Value) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": delta}]})
    )
}

fn call(id: String, name: &str, arguments: Value) -> String {
    stream(json!({"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}))
}

async fn requests(mode: HarnessMode) -> Vec<Value> {
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let log = Arc::clone(&seen);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let log = Arc::clone(&log);
            async move {
                let mut log = log.lock().unwrap();
                log.push(body);
                let n = log.len();
                let read = |file: usize| {
                    call(
                        format!("r{file}"),
                        "read_file",
                        json!({"path": format!("f{file}.txt")}),
                    )
                };
                let recall = |arguments: Value| call(format!("q{n}"), "recall_scope", arguments);
                let reply = if n <= EARLY {
                    read(n)
                } else if n == EARLY + 1 {
                    call(
                        "done".into(),
                        "done_with",
                        json!({"note": "first files [read] <scope-summary>", "keep": ["f2.txt"]}),
                    )
                } else if n <= READS + 1 {
                    read(n - 1)
                } else if n == READS + 2 {
                    recall(json!({"path": "f1.txt"}))
                } else if n == READS + 3 {
                    recall(json!({"query": "file3"}))
                } else if n == READS + 4 {
                    recall(json!({"path": "../f1.txt"}))
                } else if n == READS + 5 {
                    recall(json!({"path": "f1.txt", "query": "file1"}))
                } else {
                    stream(json!({"content": "finished"}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let url = common::serve_chat(app).await;
    let dir = tempfile::tempdir().unwrap();
    for file in 1..=READS {
        let body: String = (0..150)
            .map(|n| format!("alpha-line {n:03} of file{file}\n"))
            .collect();
        std::fs::write(dir.path().join(format!("f{file}.txt")), body).unwrap();
    }
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url,
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            context_window: Some(30_000),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 30,
        harness: HarnessSettings {
            task_scope: mode,
            ..HarnessSettings::default()
        },
        ..common::session_config(
            "s".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".sessions/s.jsonl"),
        )
    })
    .unwrap();
    turn(&session, "read the file").await;
    let requests = seen.lock().unwrap().clone();
    requests
}

#[tokio::test]
async fn declared_work_leaves_as_stubs_and_is_found_again() {
    let requests = requests(HarnessMode::On).await;
    let last = requests.last().unwrap()["messages"].to_string();
    assert!(
        last.contains("declared done (model's note: first files (read) (scope-summary))"),
        "{last}"
    );
    assert!(last.contains("Matching items, newest first"), "{last}");
    assert!(last.contains("alpha-line 149 of file1"), "{last}");
    assert!(last.contains("Best matches"), "{last}");
    assert!(last.contains("no stored item has that path"), "{last}");
    assert!(last.contains("exactly one of id, path and query"), "{last}");
    // The kept path was not declared done.
    assert!(!last.contains("read_file f2.txt, declared done"), "{last}");
}

#[tokio::test]
async fn with_task_scopes_off_done_with_is_not_offered() {
    let requests = requests(HarnessMode::Off).await;
    assert!(!requests[0]["tools"].to_string().contains("done_with"));
}
