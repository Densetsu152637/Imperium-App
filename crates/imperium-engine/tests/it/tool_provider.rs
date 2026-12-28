//! A tool provider from outside the agent loop is offered to the model and called through the
//! same hooks and approvals as the built-in tools.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use imperium_api::{
    ContainedCall, PermissionMode, PermissionRule, RuleAction, StartFuture, ToolCheck, ToolContext,
    ToolFuture, ToolProvider, ToolSpec, parse_arguments,
};
use imperium_engine::{Session, SessionConfig};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// Keeps notes in memory; every note asks first.
#[derive(Debug, Default)]
struct Notes {
    saved: Mutex<Vec<String>>,
}

#[derive(serde::Deserialize)]
struct NoteArgs {
    text: String,
}

impl ToolProvider for Notes {
    fn start(&self) -> StartFuture<'_> {
        Box::pin(async { vec!["notes are ready".to_string()] })
    }

    fn instructions(&self) -> Option<&str> {
        Some("Keep notes with note_add.")
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "note_add".into(),
            description: "Save a note.".into(),
            parameters: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "note_add"
    }

    fn check(&self, _name: &str, arguments: &str) -> Result<ToolCheck, String> {
        let args: NoteArgs = parse_arguments(arguments)?;
        Ok(ToolCheck {
            summary: format!("add a note: {}", args.text),
            ask: true,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let args: NoteArgs = parse_arguments(arguments)?;
            self.saved.lock().unwrap().push(args.text);
            Ok("noted".to_string())
        })
    }
}

fn sse(chunk: Value) -> String {
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#
    )
}

fn note_call(id: &str, text: &str) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
        "function":{"name":"note_add","arguments":json!({"text": text}).to_string()}}]}}]}),
    )
}

#[tokio::test]
async fn a_custom_provider_is_offered_and_its_calls_need_approval() {
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let bodies = [
        note_call("c1", "first"),
        note_call("c2", "second"),
        sse(json!({"choices":[{"delta":{"content":"Saved."}}]})),
    ];
    let app = Router::new().route(
        "/v1/chat/completions",
        post({
            let requests = Arc::clone(&requests);
            move |Json(body): Json<Value>| {
                requests.lock().unwrap().push(body);
                let index = calls.fetch_add(1, Ordering::SeqCst).min(bodies.len() - 1);
                let body = bodies[index].clone();
                async move { ([("content-type", "text/event-stream")], body) }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let notes = Arc::new(Notes::default());
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", base_url)),
        tools: vec![Arc::clone(&notes) as Arc<dyn ToolProvider>],
        max_steps: 5,
        ..crate::common::session_config(
            "provider".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join("journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("note two things".into()).unwrap();
    let mut asked = Vec::new();
    let mut finished = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } => {
                assert_eq!(tool, "note_add");
                // The first note is refused, the second allowed.
                let decision = if asked.is_empty() {
                    PermissionDecision::deny_with("no")
                } else {
                    PermissionDecision::Allow
                };
                asked.push(summary);
                session.respond(request_id, decision).unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => finished.push((ok, output)),
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("turn failed: {message}"),
            _ => {}
        }
    }
    assert_eq!(asked, ["add a note: first", "add a note: second"]);
    assert_eq!(finished.len(), 2);
    assert!(!finished[0].0 && finished[0].1.starts_with("The user denied this action."));
    assert_eq!(finished[1], (true, "noted".to_string()));
    assert_eq!(*notes.saved.lock().unwrap(), ["second"]);

    // The provider's tool comes after the agent's own tools and before delegation, and its
    // instructions are in the system prompt.
    let first = requests.lock().unwrap()[0].clone();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names[names.len() - 17..],
        [
            "update_plan",
            "note_add",
            "spawn_agent",
            "await_tasks",
            "steer_agent",
            "queue_agent",
            "list_agents",
            "resume_agent",
            "keep_as_knowledge",
            "delegate_chunks",
            "ask_user",
            "list_knowledge_agents",
            "ask_agent",
            // Task scopes, on by default since c62ee2707.
            "recall_scope",
            "begin_task",
            "end_task",
            "done_with"
        ]
    );
    let system = first["messages"][0]["content"].as_str().unwrap();
    assert!(system.ends_with("Keep notes with note_add."), "{system}");
    // The assembled root prompt keeps the response style in its base part.
    let base = system.split("\n\nKeep notes").next().unwrap();
    for rule in [
        "Replies: lead with the result.",
        "the big picture first, more detail only when the user asks",
        "Avoid emojis.",
        "Show code only when the user asks to see it.",
        "rather than pasting code for the user to apply",
        "instead of relying on what you learned in training",
        "say plainly what you did not verify",
    ] {
        assert!(base.contains(rule), "{rule} missing from {system}");
    }
    // Its start-up notice reached the session before the turn.
    let (history, _) = session.subscribe_with_history();
    assert!(matches!(
        &history[0].event,
        SessionEvent::Notice { message } if message == "notes are ready"
    ));
}

/// A provider kept to the root agent, such as `list_models`.
#[derive(Debug)]
struct RootOnly;

impl ToolProvider for RootOnly {
    fn for_subagents(&self) -> bool {
        false
    }

    fn instructions(&self) -> Option<&str> {
        Some("Only the root reads this.")
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "root_tool".into(),
            description: "For the root.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "root_tool"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "root tool".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async { Ok("ok".to_string()) })
    }
}

fn tool_call(name: &str, arguments: Value) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":name,
        "function":{"name":name,"arguments":arguments.to_string()}}]}}]}),
    )
}

fn is_subagent(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.contains("Imperium subagent"))
}

#[tokio::test]
async fn a_root_only_provider_is_not_offered_to_subagents() {
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let root_calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post({
            let requests = Arc::clone(&requests);
            move |Json(body): Json<Value>| {
                let subagent = is_subagent(&body);
                requests.lock().unwrap().push(body);
                let reply = if subagent {
                    sse(json!({"choices":[{"delta":{"content":"report"}}]}))
                } else {
                    match root_calls.fetch_add(1, Ordering::SeqCst) {
                        0 => tool_call("spawn_agent", json!({"brief": "look around"})),
                        1 => tool_call("await_tasks", json!({})),
                        _ => sse(json!({"choices":[{"delta":{"content":"done"}}]})),
                    }
                };
                async move { ([("content-type", "text/event-stream")], reply) }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", base_url)),
        tools: vec![Arc::new(RootOnly) as Arc<dyn ToolProvider>],
        max_steps: 5,
        ..crate::common::session_config(
            "root-only".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join("journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("delegate something".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => break,
            SessionEvent::TurnFailed { message, .. } => panic!("turn failed: {message}"),
            _ => {}
        }
    }
    let requests = requests.lock().unwrap();
    let offered = |body: &Value| -> (Vec<String>, String) {
        let names = body["tools"]
            .as_array()
            .map(|tools| {
                tools
                    .iter()
                    .map(|tool| tool["function"]["name"].as_str().unwrap().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let system = body["messages"][0]["content"].as_str().unwrap().to_string();
        (names, system)
    };
    let (root_tools, root_system) = offered(&requests[0]);
    assert!(root_tools.iter().any(|name| name == "root_tool"));
    assert!(root_system.contains("Only the root reads this."));
    let subagent = requests
        .iter()
        .find(|body| is_subagent(body))
        .expect("the subagent called the model");
    let (sub_tools, sub_system) = offered(subagent);
    assert!(!sub_tools.is_empty());
    assert!(
        !sub_tools.iter().any(|name| name == "root_tool"),
        "{sub_tools:?}"
    );
    assert!(!sub_system.contains("Only the root reads this."));
    // The reply style is the root's; a subagent reports to its delegator instead.
    assert!(root_system.contains("Replies: lead with the result."));
    assert!(!sub_system.contains("Replies:"));
    assert!(sub_system.contains("lead with the result"));
}

/// A provider whose `batch` runs other tools inside it, as `browser_batch` does: `act` changes
/// something, `look` only reads.
#[derive(Debug, Default)]
struct Batcher {
    runs: Mutex<Vec<String>>,
}

#[derive(serde::Deserialize)]
struct BatchArgs {
    actions: Vec<String>,
}

impl ToolProvider for Batcher {
    fn always_asks(&self, name: &str) -> bool {
        name == "batch"
    }

    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "batch".into(),
            description: "Run tools in order.".into(),
            parameters: json!({"type": "object", "properties": {"actions": {"type": "array"}}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "batch"
    }

    fn check(&self, _name: &str, arguments: &str) -> Result<ToolCheck, String> {
        let args: BatchArgs = parse_arguments(arguments)?;
        Ok(ToolCheck {
            summary: format!("run {}", args.actions.join(", ")),
            ask: true,
            needs_context: false,
            command: None,
        })
    }

    fn contained_calls(&self, _name: &str, arguments: &str) -> Result<Vec<ContainedCall>, String> {
        let args: BatchArgs = parse_arguments(arguments)?;
        Ok(args
            .actions
            .into_iter()
            .map(|name| ContainedCall {
                ask: name != "look",
                name,
            })
            .collect())
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            self.runs.lock().unwrap().push(arguments.to_string());
            Ok("ran".to_string())
        })
    }
}

#[tokio::test]
async fn a_deny_rule_reaches_inside_a_batch_and_a_batch_asks_every_time() {
    let calls = Arc::new(AtomicUsize::new(0));
    let bodies = [
        tool_call("batch", json!({"actions": ["look", "act"]})),
        tool_call("batch", json!({"actions": ["look"]})),
        tool_call("batch", json!({"actions": ["look"]})),
        sse(json!({"choices":[{"delta":{"content":"done"}}]})),
    ];
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_): Json<Value>| {
            let index = calls.fetch_add(1, Ordering::SeqCst).min(bodies.len() - 1);
            let body = bodies[index].clone();
            async move { ([("content-type", "text/event-stream")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let batcher = Arc::new(Batcher::default());
    let dir = tempfile::tempdir().unwrap();
    let deny = PermissionRule {
        tool: "act".into(),
        pattern: String::new(),
        action: RuleAction::Deny,
    };
    let workspace = Workspace::new(dir.path())
        .unwrap()
        .with_permissions(Permissions::new(
            SharedRules::new(vec![deny]),
            SharedRules::default(),
        ));
    // Full mode: nothing asks but what is approved afresh every time.
    workspace.permissions().set_mode(PermissionMode::Full);
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", base_url)),
        tools: vec![Arc::clone(&batcher) as Arc<dyn ToolProvider>],
        max_steps: 6,
        ..crate::common::session_config("batch".into(), workspace, dir.path().join("journal.jsonl"))
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("run the batches".into()).unwrap();
    let mut asked = Vec::new();
    let mut finished = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested {
                request_id,
                summary,
                ..
            } => {
                asked.push(summary);
                // "Always this session": it must not cover the next batch.
                session
                    .respond(request_id, PermissionDecision::AllowForSession)
                    .unwrap();
            }
            SessionEvent::ToolFinished { ok, output, .. } => finished.push((ok, output)),
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("turn failed: {message}"),
            _ => {}
        }
    }
    // The batch with a denied action is refused before anyone is asked, naming the action,
    // and nothing in it ran.
    assert!(!finished[0].0, "{finished:?}");
    assert!(
        finished[0].1.contains("permission rule denies") && finished[0].1.contains("action 2, act"),
        "{finished:?}"
    );
    // The other two asked, each afresh, even in full mode and after "Always this session".
    assert_eq!(asked, ["run look", "run look"]);
    assert_eq!(
        finished[1..],
        [(true, "ran".to_string()), (true, "ran".to_string())]
    );
    assert_eq!(batcher.runs.lock().unwrap().len(), 2);
}
