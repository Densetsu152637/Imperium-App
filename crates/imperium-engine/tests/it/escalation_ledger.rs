//! Escalation's ledger outlives a run: a session's journal carries each lineage's count and its
//! spent takeover into a resumed session and into a branch, and the engine records what a critic
//! found whether or not anyone repeats it. A fake endpoint plays the root and its subagents.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::escalation::{Binding, EscalationConfig};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_protocol::escalation::{CriticOutcome, EscalationReport};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, RejectionKind, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;

/// The root's model calls in order: a tool call, or `None` for the reply that ends its turn.
type Script = Vec<Option<(&'static str, Value)>>;

fn call(id: &str, name: &str, arguments: &Value) -> String {
    crate::common::sse(
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
    )
}

fn messages<'a>(body: &'a Value, role: &'a str) -> impl DoubleEndedIterator<Item = &'a str> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(move |message| message["role"] == role)
        .map(|message| message["content"].as_str().unwrap_or_default())
}

/// A subagent fails one read for each message that gives it a `JOB`, then gives up; a critic
/// refuses what it reviews.
fn subagent(body: &Value) -> String {
    let said = messages(body, "user").next_back().unwrap_or_default();
    if said.contains("<escalation-takeover>") {
        return crate::common::text_body("took over");
    }
    if said.contains("critic") {
        let result = json!({
            "schema": "doctrine-result/1", "task_id": "t2", "status": "ready for review",
            "verdicts": [{"goal": "the change is right", "pass": false, "evidence": "read it"}],
            "commits": [], "paths": [],
            "next_action": {"action": "none", "owner": "root"}, "lessons": []
        });
        return crate::common::text_body(&format!("not right\n```json\n{result}\n```"));
    }
    let jobs = messages(body, "user")
        .filter(|text| text.contains("JOB"))
        .count();
    let done = messages(body, "tool").count();
    if done < jobs {
        let path = json!({"path": format!("missing-{done}.txt")});
        call(&format!("r{done}"), "read_file", &path)
    } else {
        crate::common::text_body("gave up")
    }
}

async fn serve(root: Script) -> String {
    let (root, step) = (Arc::new(root), Arc::new(AtomicUsize::new(0)));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (root, step) = (Arc::clone(&root), Arc::clone(&step));
            async move {
                let subagents = messages(&body, "system")
                    .next()
                    .is_some_and(|system| system.starts_with("You are an Imperium subagent"));
                let reply = if subagents {
                    subagent(&body)
                } else {
                    let step = step.fetch_add(1, Ordering::SeqCst);
                    match root.get(step) {
                        Some(Some((name, arguments))) => {
                            call(&format!("root{step}"), name, arguments)
                        }
                        _ => crate::common::text_body("all done"),
                    }
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(url: &str, dir: &Path, kind: RejectionKind, threshold: u32, resume: bool) -> Session {
    Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url.into())),
            max_steps: 16,
            resume,
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(dir).unwrap(),
                dir.join(".sessions/s.jsonl"),
            )
        },
        SessionOptions {
            escalation: Some(EscalationConfig {
                binding: Binding {
                    profile: "consul".into(),
                    kinds: vec![kind],
                    threshold,
                },
                profiles: imperium_extensions::builtin_profiles(&["consul"]),
                hook: None,
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap()
}

fn delegate(brief: &str) -> Script {
    vec![
        Some(("spawn_agent", json!({"brief": brief}))),
        Some(("await_tasks", json!({}))),
        None,
    ]
}

/// Sends a message and returns the events until the root's turn ended.
async fn turn(session: &Session) -> Vec<AgentEvent> {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    crate::common::until(&mut events, ROOT_AGENT, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await
}

/// Follows up with t1 as the user does, and returns the events until it finished again.
async fn follow_up(session: &Session, text: &str) -> Vec<AgentEvent> {
    let mut events: Receiver<AgentEvent> = session.subscribe();
    let mut tries = 0;
    while let Err(error) = session.resume_agent("t1", text.into()) {
        assert!(error.contains("still starting"), "{error}");
        tries += 1;
        assert!(tries < 500, "the session did not start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    crate::common::until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TaskFinished { .. })
    })
    .await
}

/// Each counted rejection: its task, its count and its root turn.
fn rejections(seen: &[AgentEvent]) -> Vec<(&str, u32, u32)> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::AgentRejected {
                task_id,
                count,
                turn,
                ..
            } => Some((task_id.as_str(), *count, *turn)),
            _ => None,
        })
        .collect()
}

/// The tasks taken over.
fn takeovers(seen: &[AgentEvent]) -> Vec<&str> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::EscalationTakeover(takeover) => Some(takeover.task_id.as_str()),
            _ => None,
        })
        .collect()
}

fn report(seen: &[AgentEvent]) -> &str {
    seen.iter()
        .rev()
        .find_map(|event| match &event.event {
            SessionEvent::TaskFinished { report, .. } => Some(report.as_str()),
            _ => None,
        })
        .unwrap_or_default()
}

/// A task rejected once before a restart and once after it, in the same root turn, reaches the
/// threshold. After another restart its one takeover is still spent.
#[tokio::test]
async fn a_restart_keeps_the_count_and_the_spent_takeover() {
    let url = serve(delegate("JOB one")).await;
    let dir = tempfile::tempdir().unwrap();
    let kind = RejectionKind::ToolFailed;

    let first = start(&url, dir.path(), kind, 2, false);
    let seen = turn(&first).await;
    assert_eq!(rejections(&seen), [("t1", 1, 1)]);
    assert!(takeovers(&seen).is_empty());
    drop(first);

    let second = start(&url, dir.path(), kind, 2, true);
    let seen = follow_up(&second, "JOB more").await;
    assert_eq!(rejections(&seen), [("t1", 2, 1)]);
    assert_eq!(takeovers(&seen), ["t1"]);
    assert_eq!(report(&seen), "took over");
    drop(second);

    let third = start(&url, dir.path(), kind, 2, true);
    let seen = follow_up(&third, "JOB again").await;
    assert!(rejections(&seen).is_empty(), "{:?}", rejections(&seen));
    assert!(takeovers(&seen).is_empty());
    assert_eq!(report(&seen), "gave up");
    drop(third);

    let journal = imperium_engine::journal_events(&dir.path().join(".sessions/s.jsonl"));
    let whole = EscalationReport::from_events(true, None, &journal);
    assert_eq!(whole.tasks.len(), 1);
    assert_eq!(whole.tasks[0].task_ids, ["t1"]);
    assert_eq!(whole.tasks[0].counts.tool_failed, 2);
    assert_eq!(whole.takeovers.len(), 1);
}

/// A branch has only a copy of the journal. A task its root spawns with the brief that was taken
/// over counts nothing and is not taken over again; one with another brief is.
#[tokio::test]
async fn a_branch_keeps_a_brief_taken_over_and_judges_another_afresh() {
    let kind = RejectionKind::ToolFailed;
    let source = tempfile::tempdir().unwrap();
    let url = serve(delegate("JOB one")).await;
    let session = start(&url, source.path(), kind, 1, false);
    let seen = turn(&session).await;
    assert_eq!(takeovers(&seen), ["t1"]);
    drop(session);

    let branch = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(branch.path().join(".sessions")).unwrap();
    std::fs::copy(
        source.path().join(".sessions/s.jsonl"),
        branch.path().join(".sessions/s.jsonl"),
    )
    .unwrap();
    let url = serve(vec![
        Some(("spawn_agent", json!({"brief": "JOB one"}))),
        Some(("await_tasks", json!({}))),
        Some(("spawn_agent", json!({"brief": "JOB other"}))),
        Some(("await_tasks", json!({}))),
        None,
    ])
    .await;
    let session = start(&url, branch.path(), kind, 1, true);
    let seen = turn(&session).await;
    assert_eq!(rejections(&seen), [("t3", 1, 2)]);
    assert_eq!(takeovers(&seen), ["t3"]);
}

/// A task that goes on in the next root turn starts its count again there.
#[tokio::test]
async fn a_task_that_spans_two_turns_is_counted_in_each() {
    let mut root = delegate("JOB one");
    root.extend([
        Some((
            "resume_agent",
            json!({"agent_id": "t1", "text": "JOB more"}),
        )),
        Some(("await_tasks", json!({}))),
        None,
    ]);
    let url = serve(root).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), RejectionKind::ToolFailed, 2, false);
    let first = turn(&session).await;
    let second = turn(&session).await;
    assert_eq!(rejections(&first), [("t1", 1, 1)]);
    assert_eq!(rejections(&second), [("t1", 1, 2)]);
    assert!(takeovers(&second).is_empty());
}

/// The root says only "all done" about a critic that refused the work, and critic rejections do
/// not even count under this binding: the engine records the verdict all the same.
#[tokio::test]
async fn a_critics_verdict_is_recorded_though_the_dispatcher_does_not_tell() {
    let url = serve(vec![
        Some(("spawn_agent", json!({"brief": "work"}))),
        Some(("await_tasks", json!({}))),
        Some((
            "spawn_agent",
            json!({"brief": "critic: review t1", "role": "critic", "critiques": "t1"}),
        )),
        Some(("await_tasks", json!({}))),
        None,
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), RejectionKind::ToolFailed, 2, false);
    let seen = turn(&session).await;
    assert!(rejections(&seen).is_empty());
    assert!(seen.iter().any(|event| matches!(&event.event,
        SessionEvent::CriticStarted { task_id, critiques }
            if task_id == "t2" && critiques == "t1")));
    let verdicts: Vec<_> = seen
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::CriticVerdict {
                task_id,
                critiques,
                outcome,
                ..
            } => Some((task_id.as_str(), critiques.as_str(), *outcome)),
            _ => None,
        })
        .collect();
    assert_eq!(verdicts, [("t2", "t1", CriticOutcome::Rejected)]);
}
