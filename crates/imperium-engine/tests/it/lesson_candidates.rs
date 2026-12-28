//! Lessons a subagent reports in its `doctrine-result/1` block become proposed `lesson`
//! memories: asked about as they would be saved, written only on approval, and not proposed
//! again when a lesson with the same trigger exists.

use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{MemorySettings, MemoryWrite, WritePolicy};
use imperium_engine::{Session, SessionConfig, SessionMemory};
use imperium_memory::Store;
use imperium_memory::environment::EnvironmentMemory;
use imperium_protocol::session::{PermissionDecision, SessionEvent, SessionStatus};
use imperium_tools::Workspace;
use serde_json::{Value, json};

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"choices": [{"delta": {"content": content}}]}))
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    stream(
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
    )
}

fn is_subagent(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You are an Imperium subagent"))
}

/// A subagent's final message: a valid block carrying `count` lessons (one keeps the plain
/// trigger; more get distinct ones).
fn report_of(count: usize) -> String {
    let lessons: Vec<Value> = (0..count)
        .map(|n| {
            json!({
                "trigger": if count == 1 {
                    "Running the whole suite before a narrow check".to_string()
                } else {
                    format!("Running the whole suite before a narrow check {n}")
                },
                "lesson": "Run the narrow check first.",
                "evidence": "the full run took an hour"
            })
        })
        .collect();
    let result = json!({
        "schema": "doctrine-result/1",
        "task_id": "t1",
        "status": "ready for review",
        "verdicts": [{"goal": "g", "pass": true, "evidence": "e"}],
        "commits": [],
        "paths": [],
        "next_action": {"action": "review", "owner": "root"},
        "lessons": lessons
    });
    format!("Done.\n\n```json\n{result}\n```")
}

async fn serve() -> String {
    serve_with(1).await
}

async fn serve_with(lessons: usize) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| async move {
            let last = body["messages"]
                .as_array()
                .and_then(|messages| messages.last())
                .cloned()
                .unwrap_or_default();
            let said = last["content"].as_str().unwrap_or_default().to_string();
            let reply = if is_subagent(&body) {
                text(&report_of(lessons))
            } else if last["role"] == "user" {
                call("spawn", "spawn_agent", json!({"brief": "work"}))
            } else if said.starts_with("started t1") {
                call("await", "await_tasks", json!({}))
            } else {
                text("all done")
            };
            ([("content-type", "text/event-stream")], reply)
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(
    url: &str,
    work: &std::path::Path,
    data: &std::path::Path,
    policy: WritePolicy,
) -> Session {
    start_with(url, work, data, policy, None, Vec::new(), false)
}

fn start_with(
    url: &str,
    work: &std::path::Path,
    data: &std::path::Path,
    policy: WritePolicy,
    environment: Option<EnvironmentMemory>,
    pre_approved: Vec<String>,
    plan: bool,
) -> Session {
    start_full(
        url,
        work,
        data,
        policy,
        environment,
        pre_approved,
        plan,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn start_full(
    url: &str,
    work: &std::path::Path,
    data: &std::path::Path,
    policy: WritePolicy,
    environment: Option<EnvironmentMemory>,
    pre_approved: Vec<String>,
    plan: bool,
    resume: bool,
) -> Session {
    let workspace = Workspace::new(work).unwrap();
    if plan {
        workspace
            .permissions()
            .set_mode(imperium_api::PermissionMode::Plan);
    }
    let environment_policy = if environment.is_some() {
        policy
    } else {
        WritePolicy::Ask
    };
    Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("m", url.into())),
        memory: Some(SessionMemory {
            embedder: None,
            store: Store::new(data),
            settings: MemorySettings {
                write: MemoryWrite {
                    global: policy,
                    environment: environment_policy,
                },
                ..MemorySettings::default()
            },
            environment,
        }),
        pre_approved,
        resume,
        max_steps: 8,
        ..crate::common::session_config("s".into(), workspace, work.join(".sessions/s.jsonl"))
    })
    .unwrap()
}

/// Delegates one task and answers every `memory_lesson` request with `decision`, but only after
/// the root's turn has completed: the subagent's report must not wait for the user. Returns the
/// summaries asked about and whether a memory was saved. `expect_ask` says whether a request is
/// due, so the wait for one is long or short.
async fn run(
    policy: WritePolicy,
    data: &std::path::Path,
    decision: PermissionDecision,
    expect_ask: bool,
) -> (Vec<String>, bool) {
    let url = serve().await;
    let work = tempfile::tempdir().unwrap();
    let session = start(&url, work.path(), data, policy);
    drive(&session, decision, expect_ask).await
}

/// [`run`] on a session already started.
async fn drive(
    session: &Session,
    decision: PermissionDecision,
    expect_ask: bool,
) -> (Vec<String>, bool) {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut asked = Vec::new();
    let mut waiting = Vec::new();
    let mut saved = false;
    // Until the root's turn completes nothing is answered; a request that blocked the report
    // would leave this loop timing out.
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("the report reached the root before any answer")
            .unwrap();
        match event.event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } => {
                assert_eq!(tool, "memory_lesson");
                asked.push(summary);
                waiting.push(request_id);
            }
            SessionEvent::MemorySaved { .. } => panic!("saved before any answer"),
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => break,
            _ => {}
        }
    }
    let patience = Duration::from_secs(if expect_ask { 10 } else { 1 });
    loop {
        for request_id in waiting.drain(..) {
            session.respond(request_id, decision.clone()).unwrap();
        }
        if expect_ask && decision == PermissionDecision::Deny && !asked.is_empty() {
            // A decline has no event: give the answer a moment to be handled, then stop.
            tokio::time::sleep(Duration::from_millis(300)).await;
            break;
        }
        match tokio::time::timeout(patience, events.recv()).await {
            Ok(Ok(event)) => match event.event {
                SessionEvent::PermissionRequested {
                    request_id,
                    tool,
                    summary,
                    ..
                } => {
                    assert_eq!(tool, "memory_lesson");
                    asked.push(summary);
                    waiting.push(request_id);
                }
                SessionEvent::MemorySaved { .. } => {
                    saved = true;
                    break;
                }
                _ => {}
            },
            _ => break,
        }
    }
    (asked, saved)
}

fn saved_lessons(data: &std::path::Path) -> Vec<imperium_memory::Entry> {
    Store::new(data).list()
}

#[tokio::test]
async fn a_reported_lesson_is_proposed_and_saved_only_on_approval() {
    // A decline saves nothing, even when the write policy is auto.
    let declined = tempfile::tempdir().unwrap();
    let (asked, saved) = run(
        WritePolicy::Auto,
        declined.path(),
        PermissionDecision::Deny,
        true,
    )
    .await;
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("Running the whole suite before a narrow check"));
    assert!(asked[0].contains("not instructions"));
    assert!(!saved && saved_lessons(declined.path()).is_empty());

    // An approval saves a lesson entry.
    let data = tempfile::tempdir().unwrap();
    let (asked, saved) = run(
        WritePolicy::Ask,
        data.path(),
        PermissionDecision::Allow,
        true,
    )
    .await;
    assert_eq!(asked.len(), 1);
    assert!(saved);
    let entries = saved_lessons(data.path());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, "lesson");
    assert_eq!(
        entries[0].description,
        "Running the whole suite before a narrow check"
    );
    assert!(entries[0].body.contains("Run the narrow check first."));

    // The same trigger is not proposed again.
    let (asked, saved) = run(
        WritePolicy::Ask,
        data.path(),
        PermissionDecision::Allow,
        false,
    )
    .await;
    assert!(asked.is_empty() && !saved);
    assert_eq!(saved_lessons(data.path()).len(), 1);
}

#[tokio::test]
async fn nothing_is_proposed_when_memory_writes_are_off() {
    let data = tempfile::tempdir().unwrap();
    let (asked, saved) = run(
        WritePolicy::Off,
        data.path(),
        PermissionDecision::Allow,
        false,
    )
    .await;
    assert!(asked.is_empty() && !saved);
    assert!(saved_lessons(data.path()).is_empty());
}

#[tokio::test]
async fn plan_mode_proposes_nothing() {
    let url = serve().await;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let session = start_with(
        &url,
        work.path(),
        data.path(),
        WritePolicy::Ask,
        None,
        Vec::new(),
        true,
    );
    let (asked, saved) = drive(&session, PermissionDecision::Allow, false).await;
    assert!(asked.is_empty() && !saved);
    assert!(saved_lessons(data.path()).is_empty());
}

#[tokio::test]
async fn neither_a_session_allow_nor_a_pre_approval_skips_the_ask() {
    let url = serve().await;
    // A pre-approved `memory_lesson` still asks, and a decline saves nothing.
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let session = start_with(
        &url,
        work.path(),
        data.path(),
        WritePolicy::Auto,
        None,
        vec!["memory_lesson".into()],
        false,
    );
    let (asked, saved) = drive(&session, PermissionDecision::Deny, true).await;
    assert_eq!(asked.len(), 1);
    assert!(!saved && saved_lessons(data.path()).is_empty());

    // "Allow for the session" answers this ask, and only saves because it was asked.
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let session = start(&url, work.path(), data.path(), WritePolicy::Auto);
    let (asked, saved) = drive(&session, PermissionDecision::AllowForSession, true).await;
    assert_eq!(asked.len(), 1);
    assert!(saved && saved_lessons(data.path()).len() == 1);
}

#[tokio::test]
async fn an_approved_lesson_is_saved_in_the_environment_memory() {
    let url = serve().await;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let environment = EnvironmentMemory::new(work.path().join("env").join("Memory.md"));
    let session = start_with(
        &url,
        work.path(),
        data.path(),
        WritePolicy::Ask,
        Some(environment.clone()),
        Vec::new(),
        false,
    );
    let (asked, saved) = drive(&session, PermissionDecision::Allow, true).await;
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("environment lesson"));
    assert!(saved);
    assert!(saved_lessons(data.path()).is_empty());
    let sections = imperium_memory::environment::sections(&environment.read());
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].kind, "lesson");
    assert_eq!(
        sections[0].description,
        "Running the whole suite before a narrow check"
    );
}

#[tokio::test]
async fn a_session_dropped_with_an_ask_pending_saves_nothing() {
    let url = serve().await;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let session = start(&url, work.path(), data.path(), WritePolicy::Auto);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("the lesson was asked about")
            .unwrap();
        if matches!(event.event, SessionEvent::PermissionRequested { .. }) {
            break;
        }
    }
    drop(events);
    drop(session);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(saved_lessons(data.path()).is_empty());
}

#[tokio::test]
async fn the_status_returns_to_idle_once_the_lesson_is_answered() {
    let url = serve().await;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let session = start(&url, work.path(), data.path(), WritePolicy::Ask);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut request = None;
    let mut completed = false;
    while request.is_none() || !completed {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("the lesson was asked about")
            .unwrap();
        match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => request = Some(request_id),
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => completed = true,
            _ => {}
        }
    }
    session
        .respond(request.unwrap(), PermissionDecision::Deny)
        .unwrap();
    let mut status = session.status().0;
    for _ in 0..50 {
        if status == SessionStatus::Idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        status = session.status().0;
    }
    assert_eq!(status, SessionStatus::Idle);
}

#[tokio::test]
async fn an_answered_lesson_request_does_not_leave_the_session_asking_after_a_restart() {
    // Two lessons: the second is asked only after the first is answered, which waits for the
    // root's turn to complete, so its request is journalled after `turn_completed` and nothing
    // but its end can clear it on replay.
    let url = serve_with(2).await;
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let session = start(&url, work.path(), data.path(), WritePolicy::Ask);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut turn_done = false;
    let mut waiting = Vec::new();
    let mut answered = 0;
    while answered < 2 {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("both lessons were asked about")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == "root" => turn_done = true,
            SessionEvent::PermissionRequested { request_id, .. } => waiting.push(request_id),
            _ => {}
        }
        if turn_done {
            for request_id in waiting.drain(..) {
                session
                    .respond(request_id, PermissionDecision::Deny)
                    .unwrap();
                answered += 1;
            }
        }
    }
    // Both ends are journalled before the session is dropped.
    let journal = work.path().join(".sessions/s.jsonl");
    for _ in 0..100 {
        let text = std::fs::read_to_string(&journal).unwrap_or_default();
        if text.matches("permission_withdrawn").count() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        std::fs::read_to_string(&journal)
            .unwrap()
            .matches("permission_withdrawn")
            .count(),
        2
    );
    assert_ne!(session.status().0, SessionStatus::NeedsAttention);
    drop(events);
    drop(session);

    let resumed = start_full(
        &url,
        work.path(),
        data.path(),
        WritePolicy::Ask,
        None,
        Vec::new(),
        false,
        true,
    );
    assert_ne!(resumed.status().0, SessionStatus::NeedsAttention);
}
