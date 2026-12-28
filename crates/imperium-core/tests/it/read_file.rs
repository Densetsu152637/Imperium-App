//! A model-style `read_file` call goes through the agent the way the app runs it: the argument
//! spellings small models write (`file_path`, a quoted `limit`, a drive path with stray
//! separators) still read the file, and a folder is pointed to `list_dir`.

use crate::common::config::fake_daemon as daemon;
use crate::common::http::sse;
use crate::common::rpc::immediate_value as call;

use std::sync::Arc;

use imperium_core::Connection;
use serde_json::{Value, json};

fn read(id: &str, arguments: Value) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
        "function":{"name":"read_file","arguments":arguments.to_string()}}]}}]}),
    )
}

/// Makes the given `read_file` calls one after another, then reports.
async fn fake_model(calls: Vec<Value>) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let calls = calls.clone();
        async move {
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let done = messages.iter().filter(|m| m["role"] == "tool").count();
            let body = match calls.get(done) {
                Some(arguments) => read(&format!("c{done}"), arguments.clone()),
                None => sse(json!({"choices":[{"delta":{"content":"Done."}}]})),
            };
            ([("content-type", "text/event-stream")], body)
        }
    })
    .await
}

/// The file's path as a model that mangles a Windows drive path writes it, and the plain path
/// elsewhere.
fn mangled(path: &std::path::Path) -> String {
    let plain = path.canonicalize().unwrap().display().to_string();
    let plain = plain.strip_prefix(r"\\?\").unwrap_or(&plain).to_string();
    if cfg!(windows) {
        let (drive, rest) = plain.split_at(2);
        format!(r"{drive}\://{}", rest.trim_start_matches('\\'))
    } else {
        plain
    }
}

#[tokio::test]
async fn a_model_style_read_file_call_reads_the_file_through_the_agent() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let lines: String = (1..=15).map(|n| format!("line {n}\n")).collect();
    std::fs::write(project.path().join("notes.txt"), lines).unwrap();
    std::fs::create_dir(project.path().join("src")).unwrap();
    let url = fake_model(vec![
        json!({"file_path": mangled(&project.path().join("notes.txt")), "limit": "10"}),
        json!({"path": "notes.txt", "offset": 14, "limit": 0}),
        json!({"path": "src"}),
    ])
    .await;

    let state = daemon(home.path(), &url);
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        1,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    );
    let created = call(
        &mut connection,
        2,
        "session.create",
        json!({"project_dir": project.path()}),
    );
    let session = state
        .session(created["session_id"].as_str().unwrap())
        .unwrap();
    let results = crate::common::events::tool_results(&session, "read the notes").await;

    assert_eq!(results.len(), 3, "{results:?}");
    let (ok, output) = &results[0];
    assert!(*ok, "{results:?}");
    assert!(output.contains("     1\tline 1\n"), "{output}");
    assert!(output.contains("    10\tline 10\n"), "{output}");
    assert!(!output.contains("line 11"), "{output}");
    // A limit of 0 means no limit: the rest of the file from line 14.
    assert_eq!(
        results[1],
        (true, "    14\tline 14\n    15\tline 15\n".to_string())
    );
    assert!(
        !results[2].0 && results[2].1.contains("is a directory; use list_dir"),
        "{results:?}"
    );
}
