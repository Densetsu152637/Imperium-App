//! No step cap by default, and the loop guard (`agents.max_steps`, `agents.loop_*`).

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{MemorySettings, MemoryWrite, WritePolicy};
use imperium_engine::{LoopGuardConfig, ResolvedModel, Session, SessionConfig, SessionMemory};
use imperium_memory::environment::EnvironmentMemory;
use imperium_memory::{NewEntry, Scope, Store};
use imperium_models::Endpoint;
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;

fn sse(chunk: serde_json::Value) -> String {
    format!(
        "data: {chunk}\n\ndata: {}\n\ndata: [DONE]\n\n",
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":2}}"#
    )
}

fn call_body(index: usize, arguments: &str) -> String {
    sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":format!("call-{index}"),
        "function":{"name":"read_file","arguments":arguments}}]}}]}))
}

fn text_body(text: &str) -> String {
    sse(serde_json::json!({"choices":[{"delta":{"content":text}}]}))
}

/// An endpoint whose n-th reply (from 0) is `script(n)`, run before the reply is sent.
async fn endpoint(script: impl Fn(usize) -> String + Send + Sync + 'static) -> Endpoint {
    let calls = Arc::new(AtomicUsize::new(0));
    let script = Arc::new(script);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let body = script(index);
            async move { ([("content-type", "text/event-stream")], body) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Endpoint {
        base_url,
        api_key: None,
    }
}

/// Runs one turn and returns its notices and how it ended (`Ok(steps)` or `Err(message)`).
/// Nothing in it may ask for approval.
async fn run(
    endpoint: Endpoint,
    dir: &std::path::Path,
    max_steps: u32,
    loop_guard: LoopGuardConfig,
) -> (Vec<String>, Result<u32, String>) {
    run_answering(endpoint, dir, max_steps, loop_guard, None).await
}

/// [`run`], giving `answer` to every approval request (`None`: a request fails the test).
async fn run_answering(
    endpoint: Endpoint,
    dir: &std::path::Path,
    max_steps: u32,
    loop_guard: LoopGuardConfig,
    answer: Option<PermissionDecision>,
) -> (Vec<String>, Result<u32, String>) {
    run_with_memory(endpoint, dir, max_steps, loop_guard, answer, None).await
}

/// [`run_answering`], with `memory` for the session's memory tools.
async fn run_with_memory(
    endpoint: Endpoint,
    dir: &std::path::Path,
    max_steps: u32,
    loop_guard: LoopGuardConfig,
    answer: Option<PermissionDecision>,
    memory: Option<SessionMemory>,
) -> (Vec<String>, Result<u32, String>) {
    let config = SessionConfig {
        model: Some(ResolvedModel {
            spec: "fake:model".into(),
            endpoint,
            model: "model".into(),
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
            pricing: None,
        }),
        memory,
        max_steps,
        loop_guard,
        ..common::session_config(
            "test".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".journal/test.jsonl"),
        )
    };
    let session = Session::spawn(config).unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut notices = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("the turn ends")
            .unwrap()
            .event;
        match event {
            SessionEvent::Notice { message } => notices.push(message),
            SessionEvent::TurnCompleted { steps, .. } => return (notices, Ok(steps)),
            SessionEvent::TurnFailed { message, .. } => return (notices, Err(message)),
            SessionEvent::PermissionRequested {
                request_id, tool, ..
            } => match &answer {
                Some(answer) => session.respond(request_id, answer.clone()).unwrap(),
                None => panic!("asked to run {tool}"),
            },
            _ => {}
        }
    }
}

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "hello").unwrap();
    (dir, file)
}

#[tokio::test]
async fn zero_is_no_cap_and_distinct_calls_are_not_a_loop() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| {
        if n < 70 {
            call_body(n, &format!(r#"{{"path":"missing-{n}.txt"}}"#))
        } else {
            text_body("done")
        }
    })
    .await;
    let (_, end) = run(endpoint, dir.path(), 0, LoopGuardConfig::default()).await;
    assert_eq!(end, Ok(71));
}

#[tokio::test]
async fn a_positive_cap_still_stops_the_turn() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| call_body(n, &format!(r#"{{"path":"missing-{n}.txt"}}"#))).await;
    let (_, end) = run(endpoint, dir.path(), 4, LoopGuardConfig::default()).await;
    let message = end.unwrap_err();
    assert!(message.contains("stopped after 4 model calls"), "{message}");
}

#[tokio::test]
async fn a_repeated_call_is_nudged_then_stops_the_turn() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| call_body(n, r#"{"path":"a.txt"}"#)).await;
    let (notices, end) = run(endpoint, dir.path(), 0, LoopGuardConfig::default()).await;
    let message = end.unwrap_err();
    assert!(message.starts_with("stopped: loop detected ("), "{message}");
    assert!(message.contains("read_file"), "{message}");
    let nudges: Vec<_> = notices
        .iter()
        .filter(|notice| notice.starts_with("loop guard:"))
        .collect();
    assert_eq!(nudges.len(), 1, "{notices:?}");
}

#[tokio::test]
async fn the_same_call_with_new_results_is_progress() {
    let (dir, file) = workspace();
    let endpoint = endpoint(move |n| {
        // The file changes between the calls, as a log being polled does.
        std::fs::write(&file, format!("state {n}")).unwrap();
        if n < 12 {
            call_body(n, r#"{"path":"a.txt"}"#)
        } else {
            text_body("done")
        }
    })
    .await;
    let (notices, end) = run(endpoint, dir.path(), 0, LoopGuardConfig::default()).await;
    assert_eq!(end, Ok(13), "{notices:?}");
    assert!(
        notices
            .iter()
            .all(|notice| !notice.starts_with("loop guard"))
    );
}

#[tokio::test]
async fn detection_can_be_switched_off() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| {
        if n < 20 {
            call_body(n, r#"{"path":"a.txt"}"#)
        } else {
            text_body("done")
        }
    })
    .await;
    let (notices, end) = run(endpoint, dir.path(), 0, LoopGuardConfig::off()).await;
    assert_eq!(end, Ok(21), "{notices:?}");
}

/// A persistent agent's turn whose writes are all turned down, each a different call. The No
/// carries a comment: a bare one ends the turn at once.
#[tokio::test]
async fn different_denied_calls_are_nudged_then_end_the_turn_blocked_on_approval() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| {
        sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index":0,"id":format!("call-{n}"),
            "function":{"name":"write_file",
                "arguments":format!(r#"{{"path":"out-{n}.txt","content":"x"}}"#)}}]}}]}))
    })
    .await;
    let (notices, end) = run_answering(
        endpoint,
        dir.path(),
        0,
        LoopGuardConfig::default(),
        Some(PermissionDecision::deny_with("no")),
    )
    .await;
    let message = end.unwrap_err();
    assert!(
        message.starts_with("stopped: blocked on approval"),
        "{message}"
    );
    assert!(
        notices
            .iter()
            .any(|notice| notice.starts_with("loop guard: blocked on approval")),
        "{notices:?}"
    );
}

/// A bare No is the user's own end to the turn: it completes there, and is no loop.
#[tokio::test]
async fn a_bare_no_ends_the_turn_before_the_loop_guard_has_a_say() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| {
        sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index":0,"id":format!("call-{n}"),
            "function":{"name":"write_file",
                "arguments":format!(r#"{{"path":"out-{n}.txt","content":"x"}}"#)}}]}}]}))
    })
    .await;
    let (notices, end) = run_answering(
        endpoint,
        dir.path(),
        0,
        LoopGuardConfig::default(),
        Some(PermissionDecision::Deny),
    )
    .await;
    assert_eq!(end, Ok(1), "{notices:?}");
    assert!(
        notices
            .iter()
            .any(|notice| notice.starts_with("You declined a call")),
        "{notices:?}"
    );
    assert!(
        notices
            .iter()
            .all(|notice| !notice.starts_with("loop guard")),
        "{notices:?}"
    );
}

/// Memory writes that are declined, or turned off by policy, are refused calls too.
#[tokio::test]
async fn different_refused_memory_writes_end_the_turn_blocked_on_approval() {
    use WritePolicy::{Ask, Off};
    for (tool, scope, policy) in [
        ("memory_remember", "global", Ask),
        ("memory_remember", "environment", Ask),
        ("memory_forget", "global", Ask),
        ("memory_remember", "global", Off),
        ("memory_remember", "environment", Off),
        ("memory_forget", "global", Off),
    ] {
        let (dir, _) = workspace();
        let data = tempfile::tempdir().unwrap();
        let store = Store::new(data.path());
        // Something to forget: a change to a memory that does not exist is never asked about.
        for n in 0..20 {
            store
                .save(NewEntry {
                    name: format!("note-{n}"),
                    description: "a note".into(),
                    kind: "feedback".into(),
                    scope: Scope::Global,
                    body: "text".into(),
                    source: "test".into(),
                })
                .unwrap();
        }
        let memory = SessionMemory {
            embedder: None,
            store,
            settings: MemorySettings {
                write: MemoryWrite {
                    global: policy,
                    environment: policy,
                },
                ..MemorySettings::default()
            },
            environment: Some(EnvironmentMemory::new(data.path().join("Memory.md"))),
        };
        let endpoint = endpoint(move |n| {
            if n >= 20 {
                return text_body("done");
            }
            let arguments = serde_json::json!({
                "name": format!("note-{n}"), "description": "a note", "type": "project", "on_duplicate": "new",
                "scope": scope, "body": "text"});
            sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[{
                "index":0,"id":format!("call-{n}"),
                "function":{"name":tool,"arguments":arguments.to_string()}}]}}]}))
        })
        .await;
        let (notices, end) = run_with_memory(
            endpoint,
            dir.path(),
            0,
            LoopGuardConfig::default(),
            Some(PermissionDecision::deny_with("no")),
            Some(memory),
        )
        .await;
        let case = format!("{tool} {scope} {policy:?}: {end:?} {notices:?}");
        assert!(
            matches!(&end, Err(message) if message.starts_with("stopped: blocked on approval")),
            "{case}"
        );
    }
}

#[tokio::test]
async fn edit_test_rounds_with_failing_tests_are_never_a_loop() {
    let (dir, _) = workspace();
    let endpoint = endpoint(|n| {
        if n >= 20 {
            return text_body("done");
        }
        let (name, arguments) = if n % 2 == 0 {
            (
                "write_file",
                format!(r#"{{"path":"a.txt","content":"edit {n}"}}"#),
            )
        } else {
            // The failing test.
            ("read_file", r#"{"path":"missing-test.txt"}"#.to_string())
        };
        sse(serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index":0,"id":format!("call-{n}"),
            "function":{"name":name,"arguments":arguments}}]}}]}))
    })
    .await;
    let (notices, end) = run_answering(
        endpoint,
        dir.path(),
        0,
        LoopGuardConfig::default(),
        Some(PermissionDecision::Allow),
    )
    .await;
    assert_eq!(end, Ok(21), "{notices:?}");
    assert!(
        notices
            .iter()
            .all(|notice| !notice.starts_with("loop guard")),
        "{notices:?}"
    );
}
