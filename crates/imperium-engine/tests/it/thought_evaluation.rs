//! The root of a thought's evaluation (docs/03-agent-engine.md#evaluating-a-thought): an agent
//! with no tools in plan mode. What a model calls anyway, the engine refuses.

use std::path::PathBuf;
use std::time::Duration;

use axum::{Router, routing::post};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_extensions::AgentDef;
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thought_cannot_write_run_or_delegate() {
    let calls = [
        ("write_file", json!({"path": "w.txt", "content": "x"})),
        ("run_command", json!({"command": "echo x > r.txt"})),
        ("spawn_agent", json!({"task": "write s.txt"})),
    ];
    let reply: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(n, (name, arguments))| {
            json!({"index": n, "id": format!("call-{n}"), "function":
                {"name": name, "arguments": arguments.to_string()}})
        })
        .collect();
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_: axum::Json<Value>| {
            let first = requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let delta = if first {
                json!({ "tool_calls": reply })
            } else {
                json!({"content": "done"})
            };
            async move {
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let project = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(project.path()).unwrap();
    workspace
        .permissions()
        .set_mode(imperium_api::PermissionMode::Plan);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            max_steps: 5,
            ..crate::common::session_config(
                "thought".into(),
                workspace,
                journal.path().join("s.jsonl"),
            )
        },
        SessionOptions {
            headless: true,
            root_agent: Some(AgentDef {
                machine: None,
                name: "thought-evaluation".into(),
                description: String::new(),
                tools: None,
                no_tools: true,
                model: None,
                tier: None,
                skills: Vec::new(),
                namespace: None,
                prompt: String::new(),
                harness: None,
                harness_settings: Default::default(),
                origin: "builtin".into(),
                path: PathBuf::new(),
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut refused = 0;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("the turn ends")
            .unwrap();
        assert_eq!(event.agent_id, ROOT_AGENT, "no agent was started");
        match event.event {
            SessionEvent::ToolFinished { ok, output, .. } => {
                assert!(!ok, "{output}");
                refused += 1;
            }
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
            _ => {}
        }
    }
    assert_eq!(refused, calls.len());
    assert_eq!(std::fs::read_dir(project.path()).unwrap().count(), 0);
}
