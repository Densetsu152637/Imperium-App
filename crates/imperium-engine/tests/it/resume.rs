//! A session continues after a restart: clients see its earlier transcript, the model sees the
//! earlier conversation, and a turn the restart cut off is reported as failed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use imperium_engine::{Session, SessionConfig};
use imperium_protocol::session::{AgentEvent, SessionEvent, SessionStatus};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// Answers every call and records how many messages it was sent.
async fn model(seen: Arc<Mutex<Vec<usize>>>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                seen.lock()
                    .unwrap()
                    .push(body["messages"].as_array().map_or(0, Vec::len));
                let chunk = json!({"choices":[{"delta":{"content":"noted"}}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(url: &str, dir: &std::path::Path, resume: bool) -> Session {
    start_with(url, dir, resume, Default::default())
}

fn start_with(
    url: &str,
    dir: &std::path::Path,
    resume: bool,
    extensions: imperium_extensions::Extensions,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(crate::common::openai_model("model", url.into())),
        extensions,
        resume,
        max_steps: 3,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

async fn finish_turn(session: &Session, text: &str) {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        if matches!(event, SessionEvent::TurnCompleted { .. }) {
            return;
        }
    }
}

#[tokio::test]
async fn sessions_continue_after_a_restart() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = model(Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();

    let first = start(&url, dir.path(), false);
    finish_turn(&first, "remember the number 7").await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let resumed = start(&url, dir.path(), true);
    let (history, _) = resumed.subscribe_with_history();
    assert!(history.iter().any(|event| matches!(&event.event,
        SessionEvent::TurnStarted { text, .. } if text == "remember the number 7")));
    finish_turn(&resumed, "what was the number?").await;
    // First call: system + user. After resuming: system + user + reply + new user.
    assert_eq!(*seen.lock().unwrap(), [2, 4]);

    // A journal ending mid-turn is closed off when the session resumes.
    drop(resumed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let journal = dir.path().join(".sessions/s.jsonl");
    let cut =
        r#"{"at_ms":0,"agent_id":"root","event":{"type":"turn_started","text":"interrupted"}}"#;
    let mut text = std::fs::read_to_string(&journal).unwrap();
    text.push_str(cut);
    text.push('\n');
    std::fs::write(&journal, text).unwrap();
    let after_crash = start(&url, dir.path(), true);
    // The session reports the cut-off turn as soon as its task starts.
    let mut closed_off = false;
    for _ in 0..50 {
        let (history, _) = after_crash.subscribe_with_history();
        closed_off = history.iter().rev().take(3).any(|event| {
            matches!(&event.event,
            SessionEvent::TurnFailed { message, .. } if message.contains("stopped during this turn"))
        });
        if closed_off {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(closed_off);
}

/// The first call gets `first`; every later one is answered. Records each request's messages.
async fn scripted(first: First, seen: Arc<Mutex<Vec<Value>>>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let call = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(body["messages"].clone());
                    seen.len()
                };
                if call == 1 {
                    match first {
                        First::Hangs => tokio::time::sleep(Duration::from_secs(60)).await,
                        First::Refused => {
                            return (StatusCode::BAD_REQUEST, [("content-type", "text/plain")], {
                                "refused".to_string()
                            });
                        }
                    }
                }
                let chunk = json!({"choices":[{"delta":{"content":"noted"}}]});
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

#[derive(Clone, Copy)]
enum First {
    Hangs,
    Refused,
}

/// The events up to and including the first one `wanted` picks.
async fn until(
    events: &mut broadcast::Receiver<AgentEvent>,
    wanted: impl Fn(&SessionEvent) -> bool,
) -> Vec<SessionEvent> {
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        let done = wanted(&event);
        seen.push(event);
        if done {
            return seen;
        }
    }
}

async fn called(seen: &Arc<Mutex<Vec<Value>>>) {
    for _ in 0..500 {
        if !seen.lock().unwrap().is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the model was not called");
}

#[tokio::test]
async fn a_stopped_turn_goes_on_after_a_restart() {
    stopped_turn_restart(Some(Duration::from_millis(300))).await;
}

/// The resume arrives before the session has finished starting.
#[tokio::test]
async fn a_stopped_turn_resumed_as_the_session_starts_goes_on() {
    stopped_turn_restart(None).await;
}

async fn stopped_turn_restart(idle: Option<Duration>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = scripted(First::Hangs, Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();

    let first = start(&url, dir.path(), false);
    let mut events = first.subscribe();
    first.send("count the sheep".into()).unwrap();
    called(&seen).await;
    first.stop();
    until(&mut events, |event| {
        matches!(event, SessionEvent::Notice { message } if message.contains("sent again on resume"))
    })
    .await;
    drop(first);
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let resumed = start(&url, dir.path(), true);
    let mut events = resumed.subscribe();
    if let Some(idle) = idle {
        tokio::time::sleep(idle).await;
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "nothing is sent while stopped"
        );
    }
    resumed.resume_work();
    until(&mut events, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;

    let (history, _) = resumed.subscribe_with_history();
    let count = |wanted: fn(&SessionEvent) -> bool| {
        history.iter().filter(|event| wanted(&event.event)).count()
    };
    assert_eq!(
        count(|event| matches!(event, SessionEvent::TurnStarted { .. })),
        1
    );
    assert_eq!(
        count(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
        1
    );
    assert_eq!(
        count(|event| matches!(event, SessionEvent::TurnFailed { .. })),
        0
    );
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let last = |call: &Value| {
        call.as_array()
            .and_then(|messages| messages.last())
            .cloned()
    };
    assert_eq!(
        last(&requests[0]),
        last(&requests[1]),
        "the same message is sent again"
    );
}

#[tokio::test]
async fn a_resumed_session_with_a_queued_message_does_not_ask_for_attention() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = scripted(First::Refused, Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();

    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    session.send("fail".into()).unwrap();
    until(&mut events, |event| {
        matches!(event, SessionEvent::TurnFailed { .. })
    })
    .await;
    session.stop();
    session.send("again".into()).unwrap();
    until(&mut events, |event| {
        matches!(event, SessionEvent::MessageQueued { .. })
    })
    .await;
    session.resume_work();
    let before = until(&mut events, |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    assert!(
        !before.iter().any(|event| matches!(
            event,
            SessionEvent::StatusChanged {
                status: SessionStatus::NeedsAttention,
                ..
            }
        )),
        "{before:?}"
    );
}

/// Whether a file of this name is anywhere under `dir`.
fn holds_file(dir: &std::path::Path, name: &str) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry.file_name() == name || (entry.path().is_dir() && holds_file(&entry.path(), name))
        })
}

/// A stop that arrives after a message is taken and before its turn starts is recorded ahead of
/// the turn; the turn is still a stopped one after a restart.
#[tokio::test]
async fn a_turn_stopped_before_it_started_goes_on_after_a_restart() {
    let called = Arc::new(Mutex::new(false));
    let hook = Router::new().route(
        "/hook",
        post({
            let called = Arc::clone(&called);
            move |_: axum::Json<Value>| {
                let called = Arc::clone(&called);
                async move {
                    *called.lock().unwrap() = true;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    axum::Json(json!({}))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, hook).await });
    let config = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let extensions = imperium_extensions::load(&imperium_extensions::Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: dir.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: vec![imperium_extensions::ConfiguredHook {
            event: "prompt.submit".into(),
            matcher: String::new(),
            command: String::new(),
            url: Some(hook_url),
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
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = model(Arc::clone(&seen)).await;

    let first = start_with(&url, dir.path(), false, extensions);
    first.send("count the sheep".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !*called.lock().unwrap() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        first.stop();
        while !holds_file(dir.path(), "root.held") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stopped turn is kept within 10 s");
    let (history, _) = first.subscribe_with_history();
    let position =
        |wanted: fn(&SessionEvent) -> bool| history.iter().position(|event| wanted(&event.event));
    assert!(
        position(|event| matches!(event, SessionEvent::WorkStopped {}))
            < position(|event| matches!(event, SessionEvent::TurnStarted { .. })),
        "the stop came before the turn started"
    );
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let resumed = start(&url, dir.path(), true);
    let mut events = resumed.subscribe();
    resumed.resume_work();
    until(&mut events, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;
    let (history, _) = resumed.subscribe_with_history();
    assert!(
        !history
            .iter()
            .any(|event| matches!(event.event, SessionEvent::TurnFailed { .. }))
    );
    assert_eq!(seen.lock().unwrap().len(), 1, "the turn was sent once");
}

/// Reads a file and writes two in its first answer, which waits at the first write for approval,
/// and ends the turn in its second. Records each request's messages.
async fn asks_to_write(seen: Arc<Mutex<Vec<Value>>>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let seen = Arc::clone(&seen);
            async move {
                let first = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(body["messages"].clone());
                    seen.len() == 1
                };
                let call = |index: usize, name: &str, arguments: Value| {
                    json!({"index": index, "id": format!("call-{index}"), "type": "function",
                           "function": {"name": name, "arguments": arguments.to_string()}})
                };
                let delta = if first {
                    json!({"tool_calls": [
                        call(0, "read_file", json!({"path": "sheep.txt"})),
                        call(1, "write_file", json!({"path": "one.txt", "content": "1"})),
                        call(2, "write_file", json!({"path": "two.txt", "content": "2"})),
                    ]})
                } else {
                    json!({"content": "noted"})
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn asked(event: &SessionEvent) -> Option<u64> {
    match event {
        SessionEvent::PermissionRequested { request_id, .. } => Some(*request_id),
        _ => None,
    }
}

/// A session stopped while its turn waits for approval of a write, once the turn is kept; with the
/// request it had asked.
async fn stopped_at_an_approval(url: &str, dir: &std::path::Path) -> (Session, u64) {
    std::fs::write(dir.join("sheep.txt"), "seven sheep").unwrap();
    let session = start(url, dir, false);
    let mut events = session.subscribe();
    session.send("count the sheep".into()).unwrap();
    let request = until(&mut events, |event| asked(event).is_some())
        .await
        .last()
        .and_then(asked)
        .unwrap();
    session.stop();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !holds_file(dir, "root.held") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the stopped turn is kept within 10 s");
    (session, request)
}

/// A turn stopped while a call waits for approval is kept, but not the request: the model is told
/// that the calls did not finish, and nothing runs on an answer to the old request.
#[tokio::test]
async fn a_turn_stopped_at_an_approval_goes_on_after_a_restart_without_the_request() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = asks_to_write(Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();
    let (first, old_request) = stopped_at_an_approval(&url, dir.path()).await;
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let resumed = start(&url, dir.path(), true);
    let mut events = resumed.subscribe();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "nothing is sent while stopped"
    );
    assert!(!resumed.request_pending(old_request), "the request is gone");
    resumed
        .respond(
            old_request,
            imperium_protocol::session::PermissionDecision::Allow,
        )
        .unwrap();
    resumed.resume_work();
    let after = until(&mut events, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;
    assert!(
        !after.iter().any(|event| asked(event).is_some()
            || matches!(
                event,
                SessionEvent::TurnFailed { .. } | SessionEvent::ToolStarted { .. }
            )),
        "{after:?}"
    );

    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let results: Vec<(&str, &str)> = requests[1]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| {
            (
                message["tool_call_id"].as_str().unwrap(),
                message["content"].as_str().unwrap(),
            )
        })
        .collect();
    let [read, waited, unreached] = results.as_slice() else {
        panic!("a result for each call: {results:?}");
    };
    assert!(read.1.contains("seven sheep"), "{read:?}");
    assert_eq!(waited.0, "call-1");
    assert!(waited.1.contains("was not approved"), "{waited:?}");
    assert_eq!(unreached.0, "call-2");
    assert!(unreached.1.contains("did not run"), "{unreached:?}");
    for file in ["one.txt", "two.txt"] {
        assert!(!dir.path().join(file).exists(), "{file} was written");
    }
    assert!(!holds_file(dir.path(), "root.held"));
}

/// Without a restart the call itself goes on: it is asked again, and the kept copy is dropped.
#[tokio::test]
async fn a_turn_stopped_at_an_approval_asks_again_on_resume() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = asks_to_write(Arc::clone(&seen)).await;
    let dir = tempfile::tempdir().unwrap();
    let (session, old_request) = stopped_at_an_approval(&url, dir.path()).await;

    let mut events = session.subscribe();
    session.resume_work();
    let request = until(&mut events, |event| asked(event).is_some())
        .await
        .last()
        .and_then(asked)
        .unwrap();
    assert_ne!(request, old_request);
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "the model is not called again"
    );
    assert!(!holds_file(dir.path(), "root.held"));
}

/// Where a stop catches the turn.
#[derive(Clone, Copy, Debug)]
enum StopAt {
    ModelCall,
    Approval,
}

/// Puts a session under a limit, or under none.
type Restrict = fn(&Session);

/// Runs a turn on a session `restrict` was applied to and stops it at `at`. Returns the session's
/// folder, its model's address and the requests it was sent, once the engine has decided whether to
/// keep the turn and the daemon is gone.
async fn stop_restricted(
    at: StopAt,
    restrict: Restrict,
) -> (tempfile::TempDir, String, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = match at {
        StopAt::ModelCall => scripted(First::Hangs, Arc::clone(&seen)).await,
        StopAt::Approval => asks_to_write(Arc::clone(&seen)).await,
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sheep.txt"), "seven sheep").unwrap();
    let session = start(&url, dir.path(), false);
    restrict(&session);
    let mut events = session.subscribe();
    session.send("count the sheep".into()).unwrap();
    match at {
        StopAt::ModelCall => called(&seen).await,
        StopAt::Approval => {
            until(&mut events, |event| asked(event).is_some()).await;
        }
    }
    session.stop();
    until(&mut events, |event| match at {
        StopAt::ModelCall => {
            matches!(event, SessionEvent::Notice { message } if message.contains("sent again on resume"))
        }
        StopAt::Approval => matches!(event, SessionEvent::PermissionWithdrawn { .. }),
    })
    .await;
    // The turn is kept, or not, right after that event.
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(session);
    tokio::time::sleep(Duration::from_millis(200)).await;
    (dir, url, seen)
}

/// A cap that holds for one turn does not survive a restart, so its turn does not either: it is
/// reported as lost, and a resume does not send it again without the cap.
#[tokio::test]
async fn a_stopped_turn_under_a_cap_of_its_own_is_not_kept() {
    for at in [StopAt::ModelCall, StopAt::Approval] {
        let (dir, url, seen) =
            stop_restricted(at, |session| session.workspace().permissions().cap()).await;
        assert!(!holds_file(dir.path(), "root.held"), "{at:?}");

        let resumed = start(&url, dir.path(), true);
        resumed.resume_work();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let (history, _) = resumed.subscribe_with_history();
        assert!(
            history.iter().any(|event| matches!(&event.event,
                SessionEvent::TurnFailed { message, .. } if message.contains("could not be kept"))),
            "{at:?}"
        );
        assert_eq!(seen.lock().unwrap().len(), 1, "{at:?}: nothing is sent");
    }
}

/// An ordinary turn is kept, and so is one of a session capped for its whole life, whose cap comes
/// back with it.
#[tokio::test]
async fn a_stopped_turn_under_no_cap_or_a_lifelong_one_is_kept() {
    let restrictions: [(&str, Restrict); 2] = [
        ("no cap", |_| {}),
        ("a lifelong cap", |session| {
            session.workspace().permissions().cap_for_life();
        }),
    ];
    for at in [StopAt::ModelCall, StopAt::Approval] {
        for (name, restrict) in restrictions {
            let (dir, _, _) = stop_restricted(at, restrict).await;
            assert!(holds_file(dir.path(), "root.held"), "{at:?}, {name}");
        }
    }
}
