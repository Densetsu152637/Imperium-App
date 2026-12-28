//! Cancelling the running turn (`Session::cancel_turn`): the turn ends within a time limit with
//! one turn-end event that says who cancelled it, every call it asked for has a result in the
//! saved conversation, the next message starts a turn without a resume, and a cancelled turn is
//! neither held nor run again after a restart. Stopping and resuming are unchanged.

use crate::common::until;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::routing::post;
use imperium_api::{ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec};
use imperium_engine::{CANCEL_GRACE, Session, SessionConfig};
use imperium_protocol::session::{
    AgentEvent, PermissionDecision, SessionEvent, SessionStatus, StopCause,
};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// A fake OpenAI-compatible endpoint that records every request. `slow` is answered after half
/// a minute (only a cancel or a stop ends the wait in a test); `hold` calls the tool `held`;
/// `three` calls `held`, then `mark` twice, in one answer; `write` writes a file (which asks).
/// Tool results are answered `after tools`, anything else `done`.
#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

impl Fake {
    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

fn text(content: &str) -> String {
    crate::common::sse(json!({"choices": [{"delta": {"content": content}}]}))
}

fn calls(calls: &[(&str, &str, Value)]) -> String {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, (id, name, arguments))| {
            json!({"index": index, "id": id,
                "function": {"name": name, "arguments": arguments.to_string()}})
        })
        .collect();
    crate::common::sse(json!({"choices": [{"delta": {"tool_calls": calls}}]}))
}

fn last_message(body: &Value) -> (String, String) {
    let last = body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .cloned()
        .unwrap_or_default();
    (
        last["role"].as_str().unwrap_or_default().into(),
        last["content"].as_str().unwrap_or_default().into(),
    )
}

async fn answer(body: &Value) -> String {
    let (role, said) = last_message(body);
    match (role.as_str(), said.as_str()) {
        ("user", "slow") => {
            tokio::time::sleep(Duration::from_secs(30)).await;
            text("done slowly")
        }
        ("user", "hold") => calls(&[("h", "held", json!({}))]),
        ("user", "three") => calls(&[
            ("h", "held", json!({})),
            ("m1", "mark", json!({})),
            ("m2", "mark", json!({})),
        ]),
        ("user", "write") => {
            calls(&[("w", "write_file", json!({"path": "b.txt", "content": "x"}))])
        }
        ("tool", _) => text("after tools"),
        _ => text("done"),
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                ([("content-type", "text/event-stream")], answer(&body).await)
            }
        }),
    );
    crate::common::serve_chat(app).await
}

/// Two tools: `held` runs until it is released, `mark` counts its runs.
#[derive(Debug, Default)]
struct Pair {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    marks: AtomicUsize,
}

impl ToolProvider for Pair {
    fn specs(&self) -> Vec<ToolSpec> {
        ["held", "mark"]
            .map(|name| ToolSpec {
                name: name.into(),
                description: "A test tool.".into(),
                parameters: json!({"type": "object"}),
            })
            .into()
    }

    fn handles(&self, name: &str) -> bool {
        ["held", "mark"].contains(&name)
    }

    fn check(&self, name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: name.into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            if name == "held" {
                self.entered.notify_one();
                self.release.notified().await;
            } else {
                self.marks.fetch_add(1, Ordering::SeqCst);
            }
            Ok("ran".to_string())
        })
    }
}

fn config(url: &str, dir: &std::path::Path, pair: &Arc<Pair>, resume: bool) -> SessionConfig {
    SessionConfig {
        model: Some(crate::common::openai_model("m", url.into())),
        resume,
        max_steps: 8,
        tools: vec![Arc::clone(pair) as Arc<dyn ToolProvider>],
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    }
}

fn start(url: &str, dir: &std::path::Path, pair: &Arc<Pair>, resume: bool) -> Session {
    Session::spawn(config(url, dir, pair, resume)).unwrap()
}

/// Collects whatever arrives within `wait`.
async fn drain(events: &mut broadcast::Receiver<AgentEvent>, wait: Duration) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + wait;
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, events.recv()).await {
        seen.push(event);
    }
    seen
}

fn turn_started(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::TurnStarted { .. })
}

fn turn_ended(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
    )
}

/// The root's turn-end events among `events`.
fn turn_ends(events: &[AgentEvent]) -> Vec<&SessionEvent> {
    events
        .iter()
        .filter(|event| event.agent_id == "root" && turn_ended(&event.event))
        .map(|event| &event.event)
        .collect()
}

/// Cancels the running turn as the user and waits for the answer, which must come within the
/// time limit and a margin for a loaded machine. Returns the answer and how long it took.
async fn cancel(session: &Session) -> (bool, Duration) {
    let asked = Instant::now();
    let cancelled = tokio::time::timeout(
        CANCEL_GRACE + Duration::from_secs(5),
        session.cancel_turn(StopCause::User),
    )
    .await
    .expect("a cancel is answered within its time limit")
    .unwrap();
    (cancelled, asked.elapsed())
}

/// The saved root conversation, as the JSON array a session keeps.
fn saved(dir: &std::path::Path) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join(".sessions/s.messages.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Panics unless every tool call in `messages` is followed by its result, in call order, and
/// every tool result answers a call of the assistant message before it.
fn assert_paired(messages: &[Value]) {
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        index += 1;
        match message["role"].as_str() {
            Some("assistant") => {
                let ids: Vec<&str> = message["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|call| call["id"].as_str())
                    .collect();
                for id in ids {
                    let result = messages.get(index).unwrap_or(&Value::Null);
                    assert_eq!(
                        (result["role"].as_str(), result["tool_call_id"].as_str()),
                        (Some("tool"), Some(id)),
                        "call {id} has no result where it belongs: {messages:#?}"
                    );
                    index += 1;
                }
            }
            Some("tool") => panic!("a result without its call: {message:#}; {messages:#?}"),
            _ => {}
        }
    }
}

/// The content of the result of call `id` in `messages`.
fn result_of<'a>(messages: &'a [Value], id: &str) -> &'a str {
    messages
        .iter()
        .find(|message| message["tool_call_id"].as_str() == Some(id))
        .and_then(|message| message["content"].as_str())
        .unwrap_or_else(|| panic!("no result for {id}: {messages:#?}"))
}

#[tokio::test]
async fn a_cancel_during_a_model_request_ends_the_turn_at_once_with_one_cancelled_end() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), &Arc::new(Pair::default()), false);
    let mut events = session.subscribe();

    session.send("slow".into()).unwrap();
    until(&mut events, "root", turn_started).await;
    // The request is under way, and would take half a minute.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.requests().len(), 1);

    let (cancelled, took) = cancel(&session).await;
    assert!(cancelled, "there was a turn to cancel");
    // A model request is dropped at once: the time limit is for a tool call that runs on.
    assert!(took < Duration::from_secs(2), "took {took:?}");

    let seen = drain(&mut events, Duration::from_millis(500)).await;
    let ends = turn_ends(&seen);
    assert_eq!(ends.len(), 1, "one turn-end event: {seen:?}");
    assert!(
        matches!(
            ends[0],
            SessionEvent::TurnFailed {
                stopped: Some(StopCause::User),
                message,
                ..
            } if message == "Cancelled by the user."
        ),
        "{:?}",
        ends[0]
    );
    // Not stopped, nothing sent again, and a turn the user cancelled needs no attention.
    assert!(!session.is_stopped());
    assert_eq!(session.status().0, SessionStatus::Idle);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(session.turn_message(), None);
    // The conversation was saved before the cancel was answered: the message, and no reply.
    let messages = saved(dir.path());
    assert_eq!(messages.last().unwrap()["role"], "user");
    assert_paired(&messages);
}

/// The daemon's own cancel carries its cause to the end of the turn.
#[tokio::test]
async fn a_cancel_by_the_daemon_says_so_and_leaves_the_turn_failed() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), &Arc::new(Pair::default()), false);
    let mut events = session.subscribe();

    session.send("slow".into()).unwrap();
    until(&mut events, "root", turn_started).await;
    assert!(session.cancel_turn(StopCause::Timeout).await.unwrap());
    let seen = drain(&mut events, Duration::from_millis(300)).await;
    let ends = turn_ends(&seen);
    assert_eq!(ends.len(), 1, "{seen:?}");
    assert!(
        matches!(
            ends[0],
            SessionEvent::TurnFailed {
                stopped: Some(StopCause::Timeout),
                message,
                ..
            } if message == "Cancelled at a time limit."
        ),
        "{:?}",
        ends[0]
    );
    assert_eq!(session.status().0, SessionStatus::NeedsAttention);
}

/// A tool call that finishes within the time limit keeps its own result.
#[tokio::test]
async fn a_cancel_during_a_tool_call_lets_it_finish_and_keeps_its_result() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let pair = Arc::new(Pair::default());
    let session = start(&url, dir.path(), &pair, false);
    let mut events = session.subscribe();

    session.send("hold".into()).unwrap();
    pair.entered.notified().await;
    let releases = Arc::clone(&pair);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        releases.release.notify_one();
    });
    let (cancelled, took) = cancel(&session).await;
    assert!(cancelled);
    assert!(
        took < CANCEL_GRACE,
        "the call's end ends the turn: {took:?}"
    );

    let seen = drain(&mut events, Duration::from_millis(300)).await;
    let ends = turn_ends(&seen);
    assert_eq!(ends.len(), 1, "{seen:?}");
    assert!(matches!(
        ends[0],
        SessionEvent::TurnFailed {
            stopped: Some(StopCause::User),
            ..
        }
    ));
    let messages = saved(dir.path());
    assert_paired(&messages);
    assert!(result_of(&messages, "h").contains("ran"), "{messages:#?}");
    // The model is not asked about the result: the turn has ended.
    assert_eq!(fake.requests().len(), 1);
}

/// A tool call that runs on past the time limit is ended where it stands, and has a result that
/// says its outcome is unknown; the calls after it never ran and say so.
#[tokio::test]
async fn a_cancel_during_a_tool_call_that_runs_on_ends_the_turn_at_the_time_limit() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let pair = Arc::new(Pair::default());
    let session = start(&url, dir.path(), &pair, false);
    let mut events = session.subscribe();

    session.send("three".into()).unwrap();
    pair.entered.notified().await;
    let kept = dir.path().join(".sessions/s.agents/root.turn");
    assert!(kept.exists(), "the running turn is kept");
    let asked = cancel(&session);
    tokio::pin!(asked);
    // From the request on the turn is not kept: a daemon that dies before the turn has ended
    // does not take it up again.
    tokio::select! {
        _ = &mut asked => panic!("the call runs on past this"),
        () = tokio::time::sleep(Duration::from_secs(1)) => {}
    }
    assert!(
        !kept.exists(),
        "the kept turn goes when the cancel is asked"
    );
    let (cancelled, took) = asked.await;
    assert!(cancelled);
    assert!(took >= CANCEL_GRACE, "the call had its time: {took:?}");

    let seen = drain(&mut events, Duration::from_millis(300)).await;
    let ends = turn_ends(&seen);
    assert_eq!(ends.len(), 1, "one turn-end event: {seen:?}");
    assert!(matches!(
        ends[0],
        SessionEvent::TurnFailed {
            stopped: Some(StopCause::User),
            ..
        }
    ));
    // Every call the answer asked for is told as finished, so no client shows one running.
    for id in ["h", "m1", "m2"] {
        assert!(
            seen.iter().any(|event| matches!(
                &event.event,
                SessionEvent::ToolFinished { call_id, ok: false, .. } if call_id == id
            )),
            "{id} is told as finished: {seen:?}"
        );
    }
    let messages = saved(dir.path());
    assert_paired(&messages);
    let unknown = result_of(&messages, "h");
    assert!(
        unknown.contains("Outcome unknown, check before repeating"),
        "{unknown}"
    );
    for id in ["m1", "m2"] {
        assert!(result_of(&messages, id).contains("was not run"));
    }
    assert_eq!(pair.marks.load(Ordering::SeqCst), 0, "no later call ran");

    // The next message starts a turn without a resume, on a conversation the model accepts:
    // every call has its result and every result its call.
    session.send("next".into()).unwrap();
    let turn = until(&mut events, "root", turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{turn:?}"
    );
    let requests = fake.requests();
    let sent = requests.last().unwrap()["messages"].as_array().unwrap();
    assert_paired(sent);
    assert_eq!(last_message(requests.last().unwrap()).1, "next");
    assert_eq!(pair.marks.load(Ordering::SeqCst), 0, "nothing is run again");
    assert_paired(&saved(dir.path()));
}

#[tokio::test]
async fn after_a_cancel_the_next_message_starts_a_turn_without_a_resume() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), &Arc::new(Pair::default()), false);
    let mut events = session.subscribe();

    // A message that waits behind the turn runs as soon as the turn is cancelled.
    session.send("slow".into()).unwrap();
    until(&mut events, "root", turn_started).await;
    session.send("queued".into()).unwrap();
    assert!(cancel(&session).await.0);
    let turn = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;
    assert!(turn.iter().any(|event| matches!(
        &event.event,
        SessionEvent::TurnStarted { text, .. } if text == "queued"
    )));
    assert!(
        !turn
            .iter()
            .any(|event| matches!(event.event, SessionEvent::WorkResumed {})),
        "no resume was needed"
    );
    // So does one sent afterwards.
    session.send("later".into()).unwrap();
    let turn = until(&mut events, "root", turn_ended).await;
    assert!(matches!(
        turn.last().unwrap().event,
        SessionEvent::TurnCompleted { .. }
    ));
    assert_eq!(session.status().0, SessionStatus::Idle);
    // The cancelled message stays in the conversation the later turns read.
    let sent = fake.requests().last().unwrap()["messages"].clone();
    let texts: Vec<&str> = sent
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect();
    assert_eq!(texts, ["slow", "queued", "later"]);
}

/// A cancel while a call waits for approval takes the request back; the call never runs, also
/// when the answer comes late.
#[tokio::test]
async fn a_cancel_during_a_permission_wait_takes_the_request_back_and_runs_nothing() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), &Arc::new(Pair::default()), false);
    let mut events = session.subscribe();

    session.send("write".into()).unwrap();
    let asked = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionRequested { .. })
    })
    .await;
    let SessionEvent::PermissionRequested { request_id, .. } = asked.last().unwrap().event else {
        unreachable!()
    };
    let (cancelled, took) = cancel(&session).await;
    assert!(cancelled);
    assert!(took < Duration::from_secs(2), "took {took:?}");
    let seen = drain(&mut events, Duration::from_millis(300)).await;
    assert!(
        seen.iter().any(|event| matches!(
            event.event,
            SessionEvent::PermissionWithdrawn { request_id: id, .. } if id == request_id
        )),
        "{seen:?}"
    );
    assert_eq!(turn_ends(&seen).len(), 1, "{seen:?}");
    assert!(!session.request_pending(request_id));
    assert!(!session.is_asking());

    // A late answer runs nothing.
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    let quiet = drain(&mut events, Duration::from_millis(500)).await;
    assert!(
        !quiet
            .iter()
            .any(|event| matches!(event.event, SessionEvent::ToolStarted { .. })),
        "{quiet:?}"
    );
    assert!(!dir.path().join("b.txt").exists());
    let messages = saved(dir.path());
    assert_paired(&messages);
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn a_cancelled_turn_is_not_held_and_is_not_run_again_after_a_restart() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let pair = Arc::new(Pair::default());
    let session = start(&url, dir.path(), &pair, false);
    let mut events = session.subscribe();

    // Stopped first, so the turn is one a restart would keep and go on with.
    session.send("slow".into()).unwrap();
    until(&mut events, "root", turn_started).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    session.stop();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::WorkStopped {})
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        dir.path().join(".sessions/s.agents/root.held").exists(),
        "the stopped turn is kept"
    );

    // Cancelled while stopped: the turn ends, is kept no longer, and the session stays stopped.
    assert!(cancel(&session).await.0);
    let seen = drain(&mut events, Duration::from_millis(300)).await;
    assert_eq!(turn_ends(&seen).len(), 1, "{seen:?}");
    assert!(session.is_stopped());
    assert!(!dir.path().join(".sessions/s.agents/root.held").exists());
    let requests = fake.requests().len();

    // The daemon restarts.
    drop(session);
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let resumed = start(&url, dir.path(), &pair, true);
    let mut events = resumed.subscribe();
    assert!(resumed.is_stopped());
    resumed.resume_work();
    let quiet = drain(&mut events, Duration::from_millis(800)).await;
    assert!(
        !quiet
            .iter()
            .any(|event| turn_started(&event.event) || turn_ended(&event.event)),
        "the cancelled turn neither goes on nor is reported as cut off: {quiet:?}"
    );
    assert_eq!(fake.requests().len(), requests, "nothing was sent again");
    assert_eq!(resumed.status().0, SessionStatus::Idle);
    // Nothing is left to cancel.
    assert!(!resumed.cancel_turn(StopCause::User).await.unwrap());
}

/// A turn that a stop holds across a restart can be cancelled before the resume: it ends there.
#[tokio::test]
async fn a_turn_held_across_a_restart_can_be_cancelled_instead_of_resumed() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let pair = Arc::new(Pair::default());
    let session = start(&url, dir.path(), &pair, false);
    let mut events = session.subscribe();

    session.send("slow".into()).unwrap();
    until(&mut events, "root", turn_started).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    session.stop();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::WorkStopped {})
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(session);
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let requests = fake.requests().len();

    let resumed = start(&url, dir.path(), &pair, true);
    let mut events = resumed.subscribe();
    assert!(resumed.is_stopped());
    assert!(resumed.cancel_turn(StopCause::User).await.unwrap());
    let seen = drain(&mut events, Duration::from_millis(300)).await;
    let ends = turn_ends(&seen);
    assert_eq!(ends.len(), 1, "{seen:?}");
    assert!(matches!(
        ends[0],
        SessionEvent::TurnFailed {
            stopped: Some(StopCause::User),
            ..
        }
    ));
    assert!(!dir.path().join(".sessions/s.agents/root.held").exists());
    assert_eq!(resumed.turn_message(), None);

    // Resumed: the cancelled turn does not go on.
    resumed.resume_work();
    let quiet = drain(&mut events, Duration::from_millis(800)).await;
    assert!(
        !quiet.iter().any(|event| turn_ended(&event.event)),
        "{quiet:?}"
    );
    assert_eq!(fake.requests().len(), requests);
    // Its message is in the saved conversation, with no reply.
    let messages = saved(dir.path());
    assert_eq!(messages.last().unwrap()["content"], "slow");
}

/// Stop holds the turn and resume completes it, exactly as before; a cancel with no turn running
/// changes nothing.
#[tokio::test]
async fn stop_and_resume_behave_as_before() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let pair = Arc::new(Pair::default());
    let session = start(&url, dir.path(), &pair, false);
    let mut events = session.subscribe();

    // Idle: there is no turn to cancel, and no turn is told of.
    assert!(!session.cancel_turn(StopCause::User).await.unwrap());
    let idle = drain(&mut events, Duration::from_millis(200)).await;
    assert!(
        !idle
            .iter()
            .any(|event| turn_started(&event.event) || turn_ended(&event.event)),
        "{idle:?}"
    );

    // A stop during a tool call lets the call finish and holds the turn: it does not end.
    session.send("hold".into()).unwrap();
    pair.entered.notified().await;
    session.stop();
    pair.release.notify_one();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::ToolFinished { .. })
    })
    .await;
    let held = drain(&mut events, Duration::from_millis(600)).await;
    assert!(
        turn_ends(&held).is_empty(),
        "a stopped turn is held: {held:?}"
    );
    assert!(session.is_stopped());
    assert_eq!(
        session.status(),
        (SessionStatus::Paused, Some("stopped".into()))
    );
    assert_eq!(fake.requests().len(), 1, "nothing is sent while stopped");

    // Resumed, the same turn goes on to its end.
    session.resume_work();
    let turn = until(&mut events, "root", turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{turn:?}"
    );
    assert_eq!(fake.requests().len(), 2);
    assert!(!session.is_stopped());
    assert_paired(&saved(dir.path()));
    assert!(result_of(&saved(dir.path()), "h").contains("ran"));
}
