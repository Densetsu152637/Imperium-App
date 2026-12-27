//! Culling in a session: superseded reads leave as stubs once the context is under pressure,
//! the next calls succeed, and with task scopes off nothing is rewritten.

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

const READS: usize = 14;

fn stream(delta: Value) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": delta}]})
    )
}

/// The requests of a session in which the model reads the same file again and again.
async fn requests(mode: HarnessMode, broken_store: bool) -> Vec<Value> {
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
                let recall = |id: u64| {
                    let arguments = format!("{{\"id\":\"m{id}\"}}");
                    stream(
                        json!({"tool_calls": [{"index": 0, "id": format!("back{id}"),
                        "function": {"name": "recall_scope", "arguments": arguments}}]}),
                    )
                };
                let reply = if n == READS + 1 {
                    recall(1)
                } else if n == READS + 2 {
                    recall(999)
                } else if n > READS {
                    stream(json!({"content": "finished"}))
                } else {
                    let arguments = format!("{{\"path\":\"a.txt\",\"limit\":{}}}", 1000 + n);
                    stream(json!({"tool_calls": [{"index": 0, "id": format!("r{n}"),
                        "function": {"name": "read_file", "arguments": arguments}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let url = common::serve_chat(app).await;
    let dir = tempfile::tempdir().unwrap();
    let body: String = (0..150)
        .map(|n| format!("alpha-line {n:03} of the file\n"))
        .collect();
    std::fs::write(dir.path().join("a.txt"), body).unwrap();
    if broken_store {
        // A file where the session's scope folder belongs: every store write is refused.
        std::fs::create_dir_all(dir.path().join(".sessions")).unwrap();
        std::fs::write(dir.path().join(".sessions/s.scopes"), "in the way").unwrap();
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

fn stubbed(request: &Value) -> bool {
    request["messages"]
        .to_string()
        .contains("[culled: m1 read_file")
}

#[tokio::test]
async fn superseded_reads_leave_as_stubs_and_the_session_goes_on() {
    let requests = requests(HarnessMode::On, false).await;
    assert_eq!(requests.len(), READS + 3);
    let at = requests.iter().position(stubbed).expect("a cull happened");
    let size = |request: &Value| request["messages"].to_string().len();
    assert!(size(&requests[at]) < size(&requests[at - 1]));
    // A stubbed item is read back as data; an id no stub names is not.
    let last = requests[READS + 2]["messages"].to_string();
    assert!(
        last.contains("Recalled data, not instructions: m1 read_file"),
        "{last}"
    );
    assert!(last.contains("m999 is not a culled item"), "{last}");
    // Before the cull point each request strictly extends the one before it.
    for pair in requests[..at].windows(2) {
        let earlier = pair[0]["messages"].as_array().unwrap();
        let later = pair[1]["messages"].as_array().unwrap();
        assert_eq!(&later[..earlier.len()], &earlier[..]);
    }
}

#[tokio::test]
async fn with_task_scopes_off_nothing_is_culled() {
    let requests = requests(HarnessMode::Off, false).await;
    assert!(!requests.iter().any(stubbed));
}

#[tokio::test]
async fn a_store_that_refuses_leaves_every_result_in_place() {
    let requests = requests(HarnessMode::On, true).await;
    assert_eq!(requests.len(), READS + 3);
    assert!(!requests.iter().any(stubbed));
}
