//! `memory_edit` and `memory_forget` change saved memories in place under the same write policy
//! and plan-mode rule as `memory_remember`, and nothing they remove is erased.

use crate::common::sse;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{MemorySettings, MemoryWrite, WritePolicy};
use imperium_engine::{Session, SessionConfig, SessionMemory};
use imperium_memory::environment::EnvironmentMemory;
use imperium_memory::{Confidence, NewEntry, Scope, Store};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// A model that makes the given tool calls one per step, then answers; keeps every request.
async fn model(steps: Vec<(&'static str, Value)>, requests: Arc<Mutex<Vec<Value>>>) -> String {
    let steps = Arc::new(steps);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let steps = Arc::clone(&steps);
            let requests = Arc::clone(&requests);
            async move {
                let done = body["messages"]
                    .as_array()
                    .map_or(0, |m| m.iter().filter(|m| m["role"] == "tool").count());
                requests.lock().unwrap().push(body);
                let reply = match steps.get(done) {
                    Some((name, arguments)) => sse(json!({"choices":[{"delta":{"tool_calls":
                        [{"index":0,"id":format!("call-{done}"),
                          "function":{"name":name,"arguments":arguments.to_string()}}]}}]})),
                    None => sse(json!({"choices":[{"delta":{"content":"ok"}}]})),
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(
    url: &str,
    dir: &std::path::Path,
    environment: Option<&std::path::Path>,
    policy: WritePolicy,
) -> Session {
    start_with(url, dir, environment, policy, Vec::new())
}

fn start_with(
    url: &str,
    dir: &std::path::Path,
    environment: Option<&std::path::Path>,
    policy: WritePolicy,
    pre_approved: Vec<String>,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", url.into())),
        memory: Some(SessionMemory {
            embedder: None,
            store: Store::new(&dir.join("data")),
            settings: MemorySettings {
                write: MemoryWrite {
                    global: policy,
                    environment: policy,
                },
                ..MemorySettings::default()
            },
            environment: environment.map(|file| EnvironmentMemory::new(file.to_path_buf())),
        }),
        pre_approved,
        max_steps: 8,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// `answer` with a comment on a No: a bare one ends the root agent's turn, and these tests look at
/// what the agent does next.
fn going_on(answer: &PermissionDecision) -> PermissionDecision {
    match answer {
        PermissionDecision::Deny => PermissionDecision::deny_with("no"),
        given => given.clone(),
    }
}

/// Runs one turn, answering permission requests with `decision`.
async fn turn(session: &Session, decision: PermissionDecision) -> Vec<SessionEvent> {
    turn_answered(session, |id| {
        session.respond(id, going_on(&decision)).unwrap();
    })
    .await
}

/// Runs one turn, passing the id of each permission request to `answer`.
async fn turn_answered(session: &Session, answer: impl Fn(u64)) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send("Tidy the memory.".into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        if let SessionEvent::PermissionRequested { request_id, .. } = &event {
            answer(*request_id);
        }
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        if let SessionEvent::TurnFailed { message, .. } = &event {
            panic!("{message}");
        }
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn save(data: &std::path::Path, name: &str, body: &str) {
    Store::new(&data.join("data"))
        .save(NewEntry {
            name: name.into(),
            description: "Tool choices".into(),
            kind: "feedback".into(),
            scope: Scope::Global,
            body: body.into(),
            source: "test".into(),
        })
        .unwrap();
}

fn finished(events: &[SessionEvent], tool: &str) -> Vec<(bool, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolFinished {
                tool: Some(name),
                ok,
                output,
                ..
            } if name == tool => Some((*ok, output.clone())),
            _ => None,
        })
        .collect()
}

fn global(dir: &std::path::Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(format!("data/memory/global/{name}.md"))).unwrap_or_default()
}

#[tokio::test]
async fn memory_edit_replaces_a_unique_string_and_refuses_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), "tools", "Use pnpm.\nUse vitest.");
    let steps = vec![
        (
            "memory_edit",
            json!({"name": "tools", "old_string": "Use ", "new_string": "Run "}),
        ),
        (
            "memory_edit",
            json!({"name": "tools", "old_string": "yarn", "new_string": "bun"}),
        ),
        (
            "memory_edit",
            json!({"name": "tools", "old_string": "pnpm", "new_string": "bun"}),
        ),
    ];
    let url = model(steps, Default::default()).await;
    let session = start(&url, dir.path(), None, WritePolicy::Auto);
    let events = turn(&session, PermissionDecision::Deny).await;
    let results = finished(&events, "memory_edit");
    assert_eq!(results.len(), 3, "{results:?}");
    assert!(
        !results[0].0 && results[0].1.contains("2 times"),
        "{results:?}"
    );
    assert!(
        !results[1].0 && results[1].1.contains("not found"),
        "{results:?}"
    );
    assert!(results[2].0, "{results:?}");
    let text = global(dir.path(), "tools");
    assert!(text.contains("Use bun.\nUse vitest."), "{text}");
    assert!(text.contains("description: Tool choices"), "{text}");
    assert!(events.iter().any(|e| matches!(e,
        SessionEvent::MemorySaved { name, scope } if name == "tools" && scope == "global")));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::PermissionRequested { .. }))
    );
}

#[tokio::test]
async fn memory_forget_moves_the_entry_aside_and_updates_the_index() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), "old-fact", "Obsolete.");
    save(dir.path(), "keeper", "Still true.");
    let url = model(
        vec![("memory_forget", json!({"name": "old-fact"}))],
        Default::default(),
    )
    .await;
    let session = start(&url, dir.path(), None, WritePolicy::Auto);
    let events = turn(&session, PermissionDecision::Deny).await;
    assert!(finished(&events, "memory_forget")[0].0);
    assert!(events.iter().any(|e| matches!(e,
        SessionEvent::Notice { message } if message.contains("Forgot global memory old-fact"))));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SessionEvent::MemorySaved { .. }))
    );
    assert!(!dir.path().join("data/memory/global/old-fact.md").exists());
    let kept: Vec<_> = std::fs::read_dir(dir.path().join("data/memory/trash"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(kept.len(), 1);
    assert!(
        std::fs::read_to_string(kept[0].path())
            .unwrap()
            .contains("Obsolete.")
    );
    let index = std::fs::read_to_string(dir.path().join("data/memory/global/INDEX.md")).unwrap();
    assert!(
        index.contains("keeper") && !index.contains("old-fact"),
        "{index}"
    );
}

#[tokio::test]
async fn ask_policy_asks_first_and_a_refusal_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), "tools", "Use pnpm.");
    let steps = vec![
        (
            "memory_edit",
            json!({"name": "tools", "old_string": "pnpm", "new_string": "bun"}),
        ),
        ("memory_forget", json!({"name": "tools"})),
    ];
    let url = model(steps, Default::default()).await;
    let session = start(&url, dir.path(), None, WritePolicy::Ask);
    let events = turn(&session, PermissionDecision::Deny).await;
    let asked: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::PermissionRequested { tool, .. } => Some(tool.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["memory_edit", "memory_forget"]);
    assert!(finished(&events, "memory_edit")[0].1.contains("declined"));
    assert!(finished(&events, "memory_forget")[0].1.contains("declined"));
    assert!(global(dir.path(), "tools").contains("Use pnpm."));
    assert!(!dir.path().join("data/memory/trash").exists());

    // Approved, they go through. The first session ends first: a journal has one holder.
    drop(session);
    let session = start(&url, dir.path(), None, WritePolicy::Ask);
    let events = turn(&session, PermissionDecision::Allow).await;
    assert!(finished(&events, "memory_edit")[0].0);
    assert!(finished(&events, "memory_forget")[0].0);
    assert!(!dir.path().join("data/memory/global/tools.md").exists());
}

#[tokio::test]
async fn off_policy_and_plan_mode_refuse() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), "tools", "Use pnpm.");
    let steps = vec![
        (
            "memory_edit",
            json!({"name": "tools", "old_string": "pnpm", "new_string": "bun"}),
        ),
        ("memory_forget", json!({"name": "tools"})),
    ];
    let url = model(steps, Default::default()).await;
    let session = start(&url, dir.path(), None, WritePolicy::Off);
    let events = turn(&session, PermissionDecision::Allow).await;
    for tool in ["memory_edit", "memory_forget"] {
        let result = &finished(&events, tool)[0];
        assert!(!result.0 && result.1.contains("turned off"), "{result:?}");
    }
    assert!(global(dir.path(), "tools").contains("Use pnpm."));

    drop(session);
    let session = start(&url, dir.path(), None, WritePolicy::Auto);
    session.set_permission_mode(imperium_api::PermissionMode::Plan);
    let events = turn(&session, PermissionDecision::Allow).await;
    for tool in ["memory_edit", "memory_forget"] {
        let result = &finished(&events, tool)[0];
        assert!(!result.0 && result.1.contains("plan mode"), "{result:?}");
    }
    assert!(global(dir.path(), "tools").contains("Use pnpm."));
}

#[tokio::test]
async fn environment_memory_is_edited_and_forgotten_keeping_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("env/Memory.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "# Notes\n\nhand written\n\n## db\n_Staging database (project)_\n\nReset every Monday.\n\n\
         ## ci\n_CI notes (project)_\n\nRuns on Linux.\n",
    )
    .unwrap();
    let steps = || {
        vec![
            (
                "memory_edit",
                json!({"name": "db", "old_string": "Monday", "new_string": "Sunday"}),
            ),
            (
                "memory_forget",
                json!({"name": "ci", "scope": "environment"}),
            ),
        ]
    };
    let asked = |events: &[SessionEvent]| {
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::PermissionRequested { .. }))
            .count()
    };
    // Both memories are confirmed (no field), so even `auto` asks before changing them, and a
    // No leaves the file as it was.
    let before = std::fs::read_to_string(&file).unwrap();
    let url = model(steps(), Default::default()).await;
    let session = start(&url, dir.path(), Some(&file), WritePolicy::Auto);
    let events = turn(&session, PermissionDecision::Deny).await;
    assert_eq!(asked(&events), 2);
    for tool in ["memory_edit", "memory_forget"] {
        let result = &finished(&events, tool)[0];
        assert!(!result.0 && result.1.contains("declined"), "{result:?}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    drop(session);

    let requests = Arc::new(Mutex::new(Vec::new()));
    let url = model(steps(), Arc::clone(&requests)).await;
    let session = start(&url, dir.path(), Some(&file), WritePolicy::Auto);
    let events = turn(&session, PermissionDecision::Allow).await;
    assert_eq!(asked(&events), 2);
    assert!(finished(&events, "memory_edit")[0].0);
    assert!(finished(&events, "memory_forget")[0].0);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("hand written"), "{text}");
    assert!(text.contains("_Staging database (project)_"), "{text}");
    assert!(text.contains("Reset every Sunday."), "{text}");
    assert!(!text.contains("## ci"), "{text}");
    let archive = std::fs::read_to_string(dir.path().join("env/Memory.archive.md")).unwrap();
    assert!(
        archive.contains("## ci") && archive.contains("Runs on Linux."),
        "{archive}"
    );

    // The root is offered both tools.
    let first = requests.lock().unwrap()[0].clone();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    for tool in ["memory_edit", "memory_forget"] {
        assert!(names.contains(&tool), "{names:?}");
    }
}

/// How a write came to be allowed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Allowed {
    /// `memory.write = ask`, and the user said yes.
    Asked,
    /// The user said "for this session" to the first request.
    ForSession,
    /// `ask`, and the program that started the session said yes.
    ByProgram,
    /// `ask`, and the session was started with the tools pre-approved.
    PreApproved,
    /// `memory.write = auto`: asked only to change an entry the user confirmed.
    Auto,
}

/// Runs `steps` in a turn of a new session whose writes are `allowed` that way.
async fn write(
    dir: &std::path::Path,
    environment: &std::path::Path,
    allowed: Allowed,
    steps: Vec<(&'static str, Value)>,
) -> Vec<SessionEvent> {
    let calls = steps.len();
    // Every edit made here is of an entry the user confirmed.
    let edits = steps
        .iter()
        .filter(|(tool, _)| *tool == "memory_edit")
        .count();
    let url = model(steps, Default::default()).await;
    let policy = if allowed == Allowed::Auto {
        WritePolicy::Auto
    } else {
        WritePolicy::Ask
    };
    let pre_approved = if allowed == Allowed::PreApproved {
        vec!["memory_remember".into(), "memory_edit".into()]
    } else {
        Vec::new()
    };
    let session = start_with(&url, dir, Some(environment), policy, pre_approved);
    let events = turn_answered(&session, |id| {
        let answered = match allowed {
            Allowed::ByProgram => session.respond_for_program(id, PermissionDecision::Allow),
            Allowed::ForSession => session.respond(id, PermissionDecision::AllowForSession),
            _ => session.respond(id, PermissionDecision::Allow),
        };
        answered.unwrap();
    })
    .await;
    // A memory tool has no session allowance: each write is asked about, so each is read.
    let asked = events
        .iter()
        .filter(|e| matches!(e, SessionEvent::PermissionRequested { .. }))
        .count();
    let expected = match allowed {
        Allowed::PreApproved => 0,
        Allowed::Auto => edits,
        _ => calls,
    };
    assert_eq!(asked, expected, "{allowed:?}");
    events
}

fn remember(name: &str, scope: &str, body: &str) -> (&'static str, Value) {
    (
        "memory_remember",
        json!({"name": name, "description": "d", "type": "project", "scope": scope, "body": body}),
    )
}

#[tokio::test]
async fn a_write_is_confirmed_only_when_the_user_read_and_approved_it() {
    for (allowed, expected) in [
        (Allowed::Asked, Confidence::Confirmed),
        (Allowed::ForSession, Confidence::Confirmed),
        (Allowed::ByProgram, Confidence::Inferred),
        (Allowed::PreApproved, Confidence::Inferred),
        (Allowed::Auto, Confidence::Inferred),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("env/Memory.md");
        let store = Store::new(&dir.path().join("data"));
        let environment = EnvironmentMemory::new(file.clone());
        let section = || imperium_memory::environment::entries(&environment.read()).remove(0);

        let steps = vec![
            remember("tools", "global", "Use pnpm."),
            remember("db", "environment", "Reset on Monday."),
        ];
        write(dir.path(), &file, allowed, steps).await;
        assert_eq!(
            store.get("tools").unwrap().confidence,
            expected,
            "{allowed:?}"
        );
        assert_eq!(section().confidence, expected, "{allowed:?}");

        // An edit of confirmed entries.
        let confirmed = NewEntry {
            name: "tools".into(),
            description: "d".into(),
            kind: "project".into(),
            scope: Scope::Global,
            body: "Use pnpm.".into(),
            source: "test".into(),
        };
        store.save_as(confirmed, Confidence::Confirmed).unwrap();
        environment
            .remember_as(
                "db",
                "d",
                "project",
                "Reset on Monday.",
                Confidence::Confirmed,
            )
            .unwrap();
        let steps = vec![
            (
                "memory_edit",
                json!({"name": "tools", "old_string": "pnpm", "new_string": "bun"}),
            ),
            (
                "memory_edit",
                json!({"name": "db", "old_string": "Monday", "new_string": "Sunday"}),
            ),
        ];
        write(dir.path(), &file, allowed, steps).await;
        // `auto` asks before it changes a confirmed entry, so that yes is the user's own.
        let expected = if allowed == Allowed::Auto {
            Confidence::Confirmed
        } else {
            expected
        };
        let tools = store.get("tools").unwrap();
        assert_eq!(
            (tools.body.as_str(), tools.confidence),
            ("Use bun.", expected),
            "{allowed:?}"
        );
        let db = section();
        assert_eq!(
            (db.body.as_str(), db.confidence),
            ("Reset on Sunday.", expected),
            "{allowed:?}"
        );
    }
}

#[tokio::test]
async fn a_body_the_request_did_not_show_whole_stays_inferred() {
    for (chars, expected) in [
        (2_000, Confidence::Confirmed),
        (2_001, Confidence::Inferred),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("env/Memory.md");
        let body = "x".repeat(chars);
        let steps = vec![remember("long", "global", &body)];
        let events = write(dir.path(), &file, Allowed::Asked, steps).await;
        let cut = events.iter().any(|e| {
            matches!(e,
            SessionEvent::PermissionRequested { summary, .. } if summary.contains("truncated"))
        });
        assert_eq!(cut, expected == Confidence::Inferred, "{chars}");
        let saved = Store::new(&dir.path().join("data")).get("long").unwrap();
        assert_eq!((saved.body, saved.confidence), (body, expected), "{chars}");
    }
}
