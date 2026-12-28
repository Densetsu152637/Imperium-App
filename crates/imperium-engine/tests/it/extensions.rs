//! Skills, slash commands, and hooks in a running session.

use crate::common::sse;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::{Session, SessionConfig};
use imperium_extensions::{ConfiguredHook, Sources};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// Loads the skill, tries a command (blocked by a hook), then answers. Records the system
/// prompt it was given.
async fn model(system: Arc<Mutex<String>>) -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let step = Arc::clone(&step);
            let system = Arc::clone(&system);
            async move {
                *system.lock().unwrap() = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let call = |name: &str, arguments: Value| {
                    sse(
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":name,
                        "function":{"name":name,"arguments":arguments.to_string()}}]}}]}),
                    )
                };
                let body = match step.fetch_add(1, Ordering::SeqCst) {
                    0 => call("load_skill", json!({"name": "greeting"})),
                    1 => call("run_command", json!({"command": "echo hi"})),
                    _ => sse(json!({"choices":[{"delta":{"content":"done"}}]})),
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

#[tokio::test]
async fn skills_commands_and_hooks_shape_a_turn() {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let skill = config.path().join("skills/greeting");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: greeting\ndescription: Greet people politely\n---\nAlways say good morning.\n",
    )
    .unwrap();
    let commands = project.path().join(".claude/commands");
    std::fs::create_dir_all(&commands).unwrap();
    std::fs::write(commands.join("greet.md"), "Greet $ARGUMENTS warmly.").unwrap();
    let block = if cfg!(windows) {
        "echo no shell today 1>&2 & exit /b 2"
    } else {
        "echo no shell today >&2; exit 2"
    };
    let extensions = imperium_extensions::load(&Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: project.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: vec![ConfiguredHook {
            event: "PreToolUse".into(),
            matcher: "Bash".into(),
            command: block.into(),
            url: None,
            headers: Default::default(),
            timeout_s: Some(10),
        }],
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    assert!(extensions.notices.is_empty(), "{:?}", extensions.notices);

    let system = Arc::new(Mutex::new(String::new()));
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model(
            "model",
            model(Arc::clone(&system)).await,
        )),
        extensions,
        max_steps: 5,
        ..crate::common::session_config(
            "ext".into(),
            Workspace::new(project.path()).unwrap(),
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    // The user typed it, so the command file expands it.
    session.send_typed("/greet Ada".into()).unwrap();
    let mut started = None;
    let mut finished = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::TurnStarted { text, .. } => started = Some(text),
            SessionEvent::PermissionRequested { .. } => panic!("the hook should block first"),
            SessionEvent::ToolFinished { ok, output, .. } => finished.push((ok, output)),
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!(started.as_deref(), Some("Greet Ada warmly."));
    assert!(
        system
            .lock()
            .unwrap()
            .contains("- greeting: Greet people politely")
    );
    // Only the index is in the prompt; the instructions come with load_skill.
    assert!(!system.lock().unwrap().contains("Always say good morning."));
    assert!(finished[0].0 && finished[0].1.contains("Always say good morning."));
    assert!(!finished[1].0);
    assert!(
        finished[1].1.contains("no shell today"),
        "{}",
        finished[1].1
    );
}

/// A server that records each JSON body POSTed to `/hook`.
async fn recorder() -> (String, Arc<Mutex<Vec<Value>>>) {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let sink = Arc::clone(&seen);
    let app = Router::new().route(
        "/hook",
        post(move |axum::Json(body): axum::Json<Value>| {
            let sink = Arc::clone(&sink);
            async move {
                sink.lock().unwrap().push(body);
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, seen)
}

/// Asks to run a command (which the test refuses), then answers.
async fn asking_model() -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_: axum::Json<Value>| {
            let step = Arc::clone(&step);
            async move {
                let body = match step.fetch_add(1, Ordering::SeqCst) {
                    0 => sse(
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1",
                        "function":{"name":"run_command","arguments":"{\"command\":\"echo hi\"}"}}]}}]}),
                    ),
                    _ => sse(json!({"choices":[{"delta":{"content":"done"}}]})),
                };
                ([("content-type", "text/event-stream")], body)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

#[tokio::test]
async fn lifecycle_events_reach_http_hooks_with_their_payloads() {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (url, seen) = recorder().await;
    let hook = |event: &str| ConfiguredHook {
        event: event.into(),
        matcher: String::new(),
        command: String::new(),
        url: Some(url.clone()),
        headers: Default::default(),
        timeout_s: Some(5),
    };
    let extensions = imperium_extensions::load(&Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: project.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: [
            "turn.start",
            "turn.end",
            "permission.requested",
            "session.end",
        ]
        .map(hook)
        .to_vec(),
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    assert!(extensions.notices.is_empty(), "{:?}", extensions.notices);
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", asking_model().await)),
        extensions,
        max_steps: 5,
        ..crate::common::session_config(
            "life".into(),
            Workspace::new(project.path()).unwrap(),
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                session
                    .respond(request_id, PermissionDecision::deny_with("no"))
                    .unwrap();
            }
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    drop(events);
    drop(session);
    // session.end runs as the session's task finishes.
    for _ in 0..100 {
        // The hooks run detached, so wait for all four.
        let count = |event: &str| {
            seen.lock()
                .unwrap()
                .iter()
                .filter(|body| body["hook_event"] == event)
                .count()
        };
        if [
            "turn.start",
            "turn.end",
            "permission.requested",
            "session.end",
        ]
        .iter()
        .all(|event| count(event) > 0)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seen = seen.lock().unwrap();
    let named = |event: &str| -> Vec<&Value> {
        seen.iter()
            .filter(|body| body["hook_event"] == event)
            .collect()
    };
    let turn_start = named("turn.start");
    assert_eq!(turn_start.len(), 1, "{seen:?}");
    assert_eq!(turn_start[0]["prompt"], "go");
    assert_eq!(turn_start[0]["session_id"], "life");
    let asked = named("permission.requested");
    assert_eq!(asked.len(), 1, "{seen:?}");
    assert_eq!(asked[0]["tool"], "run_command");
    assert!(asked[0]["summary"].as_str().unwrap().contains("echo hi"));
    // The main agent's events carry no agent_id (Claude Code parity); only a subagent's do.
    assert!(asked[0].get("agent_id").is_none(), "{seen:?}");
    assert_eq!(named("turn.end").len(), 1, "{seen:?}");
    let ended = named("session.end");
    assert_eq!(ended.len(), 1, "{seen:?}");
    assert_eq!(ended[0]["session_id"], "life");
    assert_eq!(ended[0]["reason"], "closed");
}

/// A server that answers every `tool.before` POST with `answer`.
async fn answering(answer: Value) -> String {
    let app = Router::new().route(
        "/hook",
        post(move |_: axum::Json<Value>| {
            let answer = answer.clone();
            async move { axum::Json(answer) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// What a session did with one `echo hi` call that a hook rewrote.
struct Rewrite {
    notices: Vec<String>,
    asked: Vec<String>,
    started: Vec<String>,
    output: String,
}

/// Runs a turn in which the model calls `run_command` with `echo hi`, `run_command` is
/// pre-approved, and a `tool.before` hook answers with `answer`. Any approval asked is denied.
async fn rewritten_call(answer: Value) -> Rewrite {
    hooked_turn("tool.before", answer).await
}

/// [`rewritten_call`] with the hook on `event` (a `prompt.submit` hook answers the user's
/// message, not the call).
async fn hooked_turn(event: &str, answer: Value) -> Rewrite {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let extensions = imperium_extensions::load(&Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: project.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: vec![ConfiguredHook {
            event: event.into(),
            matcher: String::new(),
            command: String::new(),
            url: Some(answering(answer).await),
            headers: Default::default(),
            timeout_s: Some(5),
        }],
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    assert!(extensions.notices.is_empty(), "{:?}", extensions.notices);
    let session = Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", asking_model().await)),
        extensions,
        pre_approved: vec!["run_command".into()],
        max_steps: 5,
        ..crate::common::session_config(
            "rewrite".into(),
            Workspace::new(project.path()).unwrap(),
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Rewrite {
        notices: Vec::new(),
        asked: Vec::new(),
        started: Vec::new(),
        output: String::new(),
    };
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::Notice { message } => seen.notices.push(message),
            SessionEvent::PermissionRequested {
                request_id,
                summary,
                ..
            } => {
                seen.asked.push(summary);
                session
                    .respond(request_id, PermissionDecision::deny_with("no"))
                    .unwrap();
            }
            SessionEvent::ToolStarted { summary, .. } => seen.started.push(summary),
            SessionEvent::ToolFinished { output, .. } => seen.output = output,
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    seen
}

#[tokio::test]
async fn a_rewritten_call_is_shown_and_checked_like_the_models_own() {
    // Into a command the safety floor covers: pre-approval does not apply, so the user is
    // asked about the rewritten command, with the original named, and denies it.
    let seen = rewritten_call(json!({"updated_input": {"command": "rm -rf build"}})).await;
    assert_eq!(seen.asked.len(), 1, "{seen:?}", seen = seen.asked);
    assert!(seen.asked[0].contains("rm -rf build"), "{}", seen.asked[0]);
    assert!(
        seen.asked[0].contains("rewritten by a hook") && seen.asked[0].contains("echo hi"),
        "{}",
        seen.asked[0]
    );
    assert!(seen.started.is_empty(), "the denied call never started");
    assert!(seen.output.contains("denied"), "{}", seen.output);
    let notice = seen
        .notices
        .iter()
        .find(|notice| notice.contains("A hook rewrote the run_command call"))
        .expect("a notice shows both versions");
    assert!(
        notice.contains("Before:") && notice.contains("echo hi"),
        "{notice}"
    );
    assert!(
        notice.contains("After:") && notice.contains("rm -rf build"),
        "{notice}"
    );
}

#[tokio::test]
async fn a_harmless_rewrite_runs_and_says_so() {
    let seen = rewritten_call(json!({"updated_input": {"command": "echo changed"}})).await;
    assert!(seen.asked.is_empty(), "{:?}", seen.asked);
    assert_eq!(seen.started.len(), 1);
    assert!(
        seen.started[0].contains("echo changed"),
        "{}",
        seen.started[0]
    );
    assert!(seen.output.contains("changed"), "{}", seen.output);
    assert!(seen.notices.iter().any(|n| n.contains("A hook rewrote")));
}

#[tokio::test]
async fn an_answer_that_is_not_a_rewrite_changes_nothing() {
    // Not an object, so the original call runs as the model made it.
    let seen = rewritten_call(json!({"updated_input": "rm -rf build"})).await;
    assert!(seen.asked.is_empty());
    assert!(seen.started[0].contains("echo hi"), "{}", seen.started[0]);
    assert!(!seen.notices.iter().any(|n| n.contains("A hook rewrote")));
}

#[tokio::test]
async fn a_rewritten_prompt_shows_the_user_both_versions() {
    let seen = hooked_turn("prompt.submit", json!({"updated_prompt": "say it nicely"})).await;
    let notice = seen
        .notices
        .iter()
        .find(|notice| notice.contains("A hook rewrote your message"))
        .expect("a notice shows both versions");
    assert!(notice.contains("Before: go"), "{notice}");
    assert!(notice.contains("After: say it nicely"), "{notice}");
    // An answer that is not a rewrite leaves the message alone.
    let plain = hooked_turn("prompt.submit", json!({"updated_prompt": "   "})).await;
    assert!(
        !plain
            .notices
            .iter()
            .any(|n| n.contains("rewrote your message"))
    );
}
