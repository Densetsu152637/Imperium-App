//! A turn's work is on disk after every round, and the conversation files are replaced whole:
//! a daemon killed in the middle of a turn goes on from the rounds it had finished, runs nothing
//! of them again, tells a call that had started as "outcome unknown", loads the previous good
//! copy of a conversation file that was cut short, and never starts on an empty conversation
//! when no copy can be read.
//!
//! The daemon's death is a Tokio runtime ended at once: every task of the session is dropped
//! where it waits, with no chance to save anything. The model server lives on a runtime of its
//! own and outlives it.

use crate::common::until;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::routing::post;
use imperium_api::{ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec};
use imperium_engine::{Session, SessionConfig};
use imperium_protocol::session::{AgentEvent, PermissionDecision, SessionEvent, SessionStatus};
use imperium_tools::Workspace;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

/// A fake OpenAI-compatible endpoint that records every request. `work` runs the tool `mark` in
/// two rounds (`c1`, then `c2`) and then answers, the first time only after half a minute (or
/// every time, with `always_stalls`): the daemon is killed meanwhile. `risky` calls `held`
/// (`h1`); told that a call's outcome is unknown, the model makes the call again (`h2`). `ask`
/// writes a file, which asks. Other tool results are answered `after tools`, anything else
/// `done`.
#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
    stalled: AtomicBool,
    always_stalls: AtomicBool,
}

impl Fake {
    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

fn text(content: &str) -> String {
    crate::common::sse(json!({"choices": [{"delta": {"content": content}}]}))
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    crate::common::sse(
        json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
    )
}

fn last(body: &Value) -> Value {
    body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .cloned()
        .unwrap_or_default()
}

async fn answer(fake: &Fake, body: &Value) -> String {
    let last = last(body);
    let role = last["role"].as_str().unwrap_or_default();
    let said = last["content"].as_str().unwrap_or_default();
    let answers = last["tool_call_id"].as_str().unwrap_or_default();
    match (role, said, answers) {
        ("user", "work", _) => call("c1", "mark", json!({})),
        ("tool", _, "c1") => call("c2", "mark", json!({})),
        ("tool", _, "c2") => {
            let stalls = fake.always_stalls.load(Ordering::SeqCst)
                || !fake.stalled.swap(true, Ordering::SeqCst);
            if stalls {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            text("all done")
        }
        ("user", "risky", _) => call("h1", "held", json!({})),
        ("tool", said, _) if said.contains("Outcome unknown") => call("h2", "held", json!({})),
        ("user", "ask", _) => call("w", "write_file", json!({"path": "b.txt", "content": "x"})),
        ("tool", _, _) => text("after tools"),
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
                (
                    [("content-type", "text/event-stream")],
                    answer(&fake, &body).await,
                )
            }
        }),
    );
    crate::common::serve_chat(app).await
}

/// Two tools: `held` asks for approval, then runs until it is released (never, here); `mark`
/// counts its runs. Both outlive a session, so runs are counted across a restart.
#[derive(Debug, Default)]
struct Tools {
    entered: tokio::sync::Notify,
    held: AtomicUsize,
    marks: AtomicUsize,
}

impl ToolProvider for Tools {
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
            ask: name == "held",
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
                self.held.fetch_add(1, Ordering::SeqCst);
                self.entered.notify_one();
                std::future::pending::<()>().await;
            } else {
                self.marks.fetch_add(1, Ordering::SeqCst);
            }
            Ok("ran".to_string())
        })
    }
}

/// What a test keeps across its daemons: the model server (on its own runtime), the tools and
/// the session's folder.
struct World {
    _server: Runtime,
    fake: Arc<Fake>,
    url: String,
    tools: Arc<Tools>,
    dir: tempfile::TempDir,
}

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

impl World {
    fn new() -> Self {
        let server = runtime();
        let fake = Arc::new(Fake::default());
        let url = server.block_on(serve(Arc::clone(&fake)));
        World {
            _server: server,
            fake,
            url,
            tools: Arc::new(Tools::default()),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn config(&self, resume: bool) -> SessionConfig {
        SessionConfig {
            model: Some(crate::common::openai_model("m", self.url.clone())),
            resume,
            max_steps: 8,
            tools: vec![Arc::clone(&self.tools) as Arc<dyn ToolProvider>],
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(self.dir.path()).unwrap(),
                self.dir.path().join(".sessions/s.jsonl"),
            )
        }
    }

    fn start(&self, resume: bool) -> Session {
        Session::spawn(self.config(resume)).unwrap()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(".sessions").join(name)
    }

    /// Runs `work` in a daemon of its own and kills the daemon when `work` returns: the session
    /// `work` hands back is dropped only after every one of its tasks was, so nothing of it
    /// winds down in order.
    fn until_killed<T>(&self, work: impl Future<Output = (Session, T)>) -> T {
        let daemon = runtime();
        let (session, value) = daemon.block_on(work);
        daemon.shutdown_timeout(Duration::from_secs(10));
        drop(session);
        value
    }

    /// Runs `work` in a daemon that ends in order afterwards.
    fn daemon<T>(&self, work: impl Future<Output = T>) -> T {
        let daemon = runtime();
        let value = daemon.block_on(work);
        daemon.shutdown_timeout(Duration::from_secs(10));
        value
    }
}

/// Waits until `ready` holds, looking every few milliseconds.
async fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Every event of the session so far, replayed ones included.
fn history(session: &Session) -> Vec<AgentEvent> {
    session.subscribe_with_history().0
}

fn root_events(session: &Session) -> Vec<SessionEvent> {
    history(session)
        .into_iter()
        .filter(|event| event.agent_id == "root")
        .map(|event| event.event)
        .collect()
}

/// Whether the root's last turn has ended, and how.
fn last_turn_end(session: &Session) -> Option<SessionEvent> {
    let events = root_events(session);
    let started = events
        .iter()
        .rposition(|event| matches!(event, SessionEvent::TurnStarted { .. }))?;
    events[started..]
        .iter()
        .find(|event| {
            matches!(
                event,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
            )
        })
        .cloned()
}

fn notices(session: &Session) -> Vec<String> {
    root_events(session)
        .into_iter()
        .filter_map(|event| match event {
            SessionEvent::Notice { message } => Some(message),
            _ => None,
        })
        .collect()
}

/// The last permission request the root raised, if any.
fn last_request(session: &Session) -> Option<u64> {
    root_events(session)
        .into_iter()
        .rev()
        .find_map(|event| match event {
            SessionEvent::PermissionRequested { request_id, .. } => Some(request_id),
            _ => None,
        })
}

fn read_json(path: &Path) -> Vec<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// [`read_json`] for a file that may be missing or be replaced at this moment.
fn try_read_json(path: &Path) -> Option<Vec<Value>> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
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

fn result_of<'a>(messages: &'a [Value], id: &str) -> &'a str {
    messages
        .iter()
        .find(|message| message["tool_call_id"].as_str() == Some(id))
        .and_then(|message| message["content"].as_str())
        .unwrap_or_else(|| panic!("no result for {id}: {messages:#?}"))
}

fn user_texts(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect()
}

/// Starts `work` and waits until its two rounds are done and the model is asked for the third
/// time (which takes half a minute).
async fn two_rounds_done(world: &World, session: &Session) {
    let fake = Arc::clone(&world.fake);
    let before = fake.requests().len();
    session.send("work".into()).unwrap();
    wait_for("the request after the second round", || {
        fake.requests().len() >= before + 3
    })
    .await;
}

#[test]
fn a_turn_killed_after_two_rounds_goes_on_from_them_and_runs_nothing_again() {
    let world = World::new();
    world.until_killed(async {
        let session = world.start(false);
        two_rounds_done(&world, &session).await;
        (session, ())
    });
    // Killed with the third request under way: both rounds ran, and the turn was kept.
    assert_eq!(world.tools.marks.load(Ordering::SeqCst), 2);
    assert_eq!(world.fake.requests().len(), 3);
    assert!(
        world.file("s.agents/root.turn").exists(),
        "the turn is kept"
    );
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(world.file("s.agents/root.turn")).unwrap())
            .unwrap();
    assert_paired(kept["messages"].as_array().unwrap());

    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to end after the restart", || {
            last_turn_end(&session).is_some()
        })
        .await;
        let end = last_turn_end(&session).unwrap();
        assert!(
            matches!(end, SessionEvent::TurnCompleted { .. }),
            "the turn goes on and completes: {end:?}"
        );
        // The first request after the restart holds rounds one and two, and the brief once.
        let requests = world.fake.requests();
        assert_eq!(requests.len(), 4, "one request finished the turn");
        let sent = requests[3]["messages"].as_array().unwrap();
        assert_paired(sent);
        let results: Vec<&str> = sent
            .iter()
            .filter_map(|message| message["tool_call_id"].as_str())
            .collect();
        assert_eq!(results, ["c1", "c2"]);
        assert_eq!(user_texts(sent), ["work"]);
        // No call that had a recorded result was run again.
        assert_eq!(world.tools.marks.load(Ordering::SeqCst), 2);
        // The turn was not started a second time, nor reported as cut off; the user is told.
        let events = root_events(&session);
        let started = events
            .iter()
            .filter(|event| matches!(event, SessionEvent::TurnStarted { .. }))
            .count();
        assert_eq!(started, 1);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::TurnFailed { .. })),
            "{events:?}"
        );
        assert!(
            notices(&session)
                .iter()
                .any(|notice| notice.contains("goes on from its last saved round")),
            "{:?}",
            notices(&session)
        );
        assert_eq!(session.status().0, SessionStatus::Idle);
        // The turn's end saved the conversation, and its kept copy is gone.
        wait_for("the kept turn to be removed", || {
            !world.file("s.agents/root.turn").exists()
        })
        .await;
        let saved = read_json(&world.file("s.messages.json"));
        assert_paired(&saved);
        assert_eq!(saved.last().unwrap()["content"], "all done");
        // The next message is an ordinary turn.
        crate::common::turn(&session, "more").await;
        assert_eq!(world.tools.marks.load(Ordering::SeqCst), 2);
    });
}

/// A turn that keeps bringing the daemon down is taken up twice, then failed with its rounds
/// kept: it cannot kill every start.
#[test]
fn a_turn_is_taken_up_twice_at_most() {
    let world = World::new();
    world.fake.always_stalls.store(true, Ordering::SeqCst);
    world.until_killed(async {
        let session = world.start(false);
        two_rounds_done(&world, &session).await;
        (session, ())
    });
    // Twice the turn goes on (and asks the model again), and the daemon dies again.
    for restart in 1..=2 {
        let asked = world.fake.requests().len();
        world.until_killed(async {
            let session = world.start(true);
            let fake = Arc::clone(&world.fake);
            wait_for("the turn to go on", || fake.requests().len() > asked).await;
            assert!(last_turn_end(&session).is_none(), "restart {restart}");
            (session, ())
        });
    }
    let asked = world.fake.requests().len();
    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to be failed", || {
            last_turn_end(&session).is_some()
        })
        .await;
        let Some(SessionEvent::TurnFailed { message, .. }) = last_turn_end(&session) else {
            panic!("the turn is not taken up a third time");
        };
        assert!(message.contains("again"), "{message}");
        assert!(imperium_engine::cut_off_by_restart(&message));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(world.fake.requests().len(), asked, "nothing was sent");
        // Its finished rounds are the conversation now, and the next message reads them.
        let saved = read_json(&world.file("s.messages.json"));
        assert_paired(&saved);
        assert!(!result_of(&saved, "c2").is_empty());
        assert!(!world.file("s.agents/root.turn").exists());
        assert_eq!(world.tools.marks.load(Ordering::SeqCst), 2);
    });
}

#[test]
fn a_call_that_had_started_is_told_as_outcome_unknown_and_is_asked_about_again() {
    let world = World::new();
    let approved = world.until_killed(async {
        let session = world.start(false);
        let mut events = session.subscribe();
        session.send("risky".into()).unwrap();
        let asked = until(&mut events, "root", |event| {
            matches!(event, SessionEvent::PermissionRequested { .. })
        })
        .await;
        let SessionEvent::PermissionRequested { request_id, .. } = asked.last().unwrap().event
        else {
            unreachable!()
        };
        // Approved, the call starts, and the daemon dies while it runs.
        session
            .respond(request_id, PermissionDecision::Allow)
            .unwrap();
        world.tools.entered.notified().await;
        (session, request_id)
    });
    assert_eq!(world.tools.held.load(Ordering::SeqCst), 1);

    world.daemon(async {
        let session = world.start(true);
        // The model reads that the outcome is unknown and makes the call again: it is asked
        // about again, under a new request, and does not run on the earlier approval.
        wait_for("the call to be asked about again", || {
            last_request(&session).is_some_and(|request| request != approved)
        })
        .await;
        let again = last_request(&session).unwrap();
        assert!(again > approved);
        assert!(session.request_pending(again));
        assert!(!session.request_pending(approved));
        assert!(session.asked_before_start(approved));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            world.tools.held.load(Ordering::SeqCst),
            1,
            "the session did not run the call again"
        );
        // What the model was told of the call that had started.
        let requests = world.fake.requests();
        let sent = requests[1]["messages"].as_array().unwrap();
        assert_paired(sent);
        let told = result_of(sent, "h1");
        assert!(
            told.contains("Outcome unknown, check before repeating"),
            "{told}"
        );
        assert!(
            notices(&session)
                .iter()
                .any(|notice| notice.contains("1 call(s)")),
            "{:?}",
            notices(&session)
        );
        // An answer to the earlier request changes nothing; declining the new one ends the turn.
        session
            .respond(approved, PermissionDecision::Allow)
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(world.tools.held.load(Ordering::SeqCst), 1);
        session.respond(again, PermissionDecision::Deny).unwrap();
        wait_for("the turn to end", || last_turn_end(&session).is_some()).await;
        assert_eq!(world.tools.held.load(Ordering::SeqCst), 1);
        wait_for("the conversation to be saved", || {
            !world.file("s.agents/root.turn").exists()
        })
        .await;
        assert_paired(&read_json(&world.file("s.messages.json")));
    });
}

/// The crash between recording a call and running it: a call that waited for approval never
/// started, and is told so.
#[test]
fn a_call_that_had_not_started_is_told_as_not_run() {
    let world = World::new();
    world.until_killed(async {
        let session = world.start(false);
        let mut events = session.subscribe();
        session.send("ask".into()).unwrap();
        until(&mut events, "root", |event| {
            matches!(event, SessionEvent::PermissionRequested { .. })
        })
        .await;
        (session, ())
    });
    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to end", || last_turn_end(&session).is_some()).await;
        assert!(matches!(
            last_turn_end(&session),
            Some(SessionEvent::TurnCompleted { .. })
        ));
        let requests = world.fake.requests();
        let sent = requests[1]["messages"].as_array().unwrap();
        assert_paired(sent);
        let told = result_of(sent, "w");
        assert!(told.contains("did not run"), "{told}");
        assert!(!told.contains("Outcome unknown"), "{told}");
        assert!(!world.dir.path().join("b.txt").exists());
    });
}

/// A conversation file that was cut short does not load by itself as its previous copy, which
/// is a turn older: the session says why it cannot start and that the copy is there, and
/// loads it when the user chooses that. The unreadable file is kept.
#[test]
fn a_truncated_conversation_file_loads_the_previous_good_copy() {
    let world = World::new();
    world.daemon(async {
        let session = world.start(false);
        crate::common::turn(&session, "one").await;
        crate::common::turn(&session, "two").await;
        wait_for("the second turn to be saved", || {
            try_read_json(&world.file("s.messages.json"))
                .is_some_and(|saved| user_texts(&saved).len() == 2)
        })
        .await;
    });
    let path = world.file("s.messages.json");
    let previous = world.file("s.messages.json.prev");
    assert_eq!(user_texts(&read_json(&previous)), ["one"]);
    assert!(!world.file("s.messages.json.tmp").exists());
    // Cut short, as a crash during a write in place left such a file.
    let whole = std::fs::read(&path).unwrap();
    let torn = &whole[..whole.len() / 2];
    std::fs::write(&path, torn).unwrap();
    let journal = world.file("s.jsonl");

    world.daemon(async {
        // Not started, with the reason and the choice; nothing was changed.
        let error = Session::spawn(world.config(true)).expect_err("the session does not start");
        assert!(
            error.to_string().contains("previous copy can be opened"),
            "{error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), torn);
        let fault = imperium_engine::conversation_fault(&journal)
            .unwrap()
            .expect("the conversation is at fault");
        assert!(fault.previous_copy);
        assert!(fault.reason.contains("s.messages.json"), "{fault:?}");

        // The user opens the previous copy: the session loads it, and the torn file is kept.
        imperium_engine::recover_conversation(&journal, imperium_engine::Recovery::PreviousCopy)
            .unwrap();
        assert_eq!(
            std::fs::read(world.file("s.messages.json.damaged")).unwrap(),
            torn
        );
        assert_eq!(imperium_engine::conversation_fault(&journal).unwrap(), None);
        let session = world.start(true);
        crate::common::turn(&session, "three").await;
        let requests = world.fake.requests();
        let sent = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_eq!(user_texts(sent), ["one", "three"]);
        wait_for("the third turn to be saved", || {
            try_read_json(&path).is_some_and(|saved| user_texts(&saved) == ["one", "three"])
        })
        .await;
        assert_eq!(user_texts(&read_json(&previous)), ["one"]);
    });
}

/// The other choice: start again with an empty conversation. Every file is kept under a name
/// of its own, and the journal (the transcript) is untouched.
#[test]
fn starting_again_empty_keeps_every_file() {
    let world = World::new();
    world.daemon(async {
        let session = world.start(false);
        crate::common::turn(&session, "one").await;
        crate::common::turn(&session, "two").await;
        wait_for("the second turn to be saved", || {
            world.file("s.messages.json.prev").exists()
        })
        .await;
    });
    let path = world.file("s.messages.json");
    let previous = std::fs::read(world.file("s.messages.json.prev")).unwrap();
    std::fs::write(&path, "[{").unwrap();
    let journal = world.file("s.jsonl");
    let recorded = std::fs::read(&journal).unwrap();

    world.daemon(async {
        imperium_engine::recover_conversation(&journal, imperium_engine::Recovery::Empty).unwrap();
        assert_eq!(
            std::fs::read(world.file("s.messages.json.damaged")).unwrap(),
            b"[{"
        );
        assert_eq!(
            std::fs::read(world.file("s.messages.json.prev.damaged")).unwrap(),
            previous
        );
        assert_eq!(std::fs::read(&journal).unwrap(), recorded);
        assert!(
            imperium_engine::recover_conversation(&journal, imperium_engine::Recovery::Empty)
                .is_err(),
            "a conversation that can be read is not emptied"
        );
        let session = world.start(true);
        crate::common::turn(&session, "afresh").await;
        let requests = world.fake.requests();
        let sent = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_eq!(user_texts(sent), ["afresh"]);
        // The transcript still shows the earlier turns.
        let started = root_events(&session)
            .iter()
            .filter(|event| matches!(event, SessionEvent::TurnStarted { .. }))
            .count();
        assert_eq!(started, 3);
    });
}

#[test]
fn with_no_good_copy_the_session_does_not_start_and_the_damaged_file_is_unchanged() {
    let world = World::new();
    world.daemon(async {
        let session = world.start(false);
        crate::common::turn(&session, "one").await;
        wait_for("the turn to be saved", || {
            world.file("s.messages.json").exists()
        })
        .await;
    });
    let path = world.file("s.messages.json");
    assert!(
        !world.file("s.messages.json.prev").exists(),
        "one turn leaves no previous copy"
    );
    let damaged = b"[{\"role\":\"user\",\"content\":\"on";
    std::fs::write(&path, damaged).unwrap();
    let journal = std::fs::read(world.file("s.jsonl")).unwrap();
    let before: Vec<_> = std::fs::read_dir(world.file("")).unwrap().count_names();

    world.daemon(async {
        let error = Session::spawn(world.config(true)).expect_err("the session does not start");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        let reason = error.to_string();
        assert!(
            reason.contains("cannot be read")
                && reason.contains("s.messages.json")
                && reason.contains("no earlier copy"),
            "{reason}"
        );
        let fault = imperium_engine::conversation_fault(&world.file("s.jsonl"))
            .unwrap()
            .expect("the conversation is at fault");
        assert!(!fault.previous_copy);
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    // Nothing was written: not the damaged file, not the journal, no new file beside them.
    assert_eq!(std::fs::read(&path).unwrap(), damaged);
    assert_eq!(std::fs::read(world.file("s.jsonl")).unwrap(), journal);
    let after: Vec<_> = std::fs::read_dir(world.file("")).unwrap().count_names();
    assert_eq!(after, before);
}

/// The names in a folder, sorted.
trait Names {
    fn count_names(self) -> Vec<String>;
}

impl Names for std::fs::ReadDir {
    fn count_names(self) -> Vec<String> {
        let mut names: Vec<String> = self
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

/// A conversation file as releases before this one wrote it (in place, with no copy beside it)
/// loads as it is, and is not rewritten by loading.
#[test]
fn a_conversation_file_written_by_the_current_release_loads_unchanged() {
    let world = World::new();
    let path = world.file("s.messages.json");
    std::fs::create_dir_all(world.file("")).unwrap();
    let written = concat!(
        r#"[{"role":"system","content":"You are an agent."},"#,
        r#"{"role":"user","content":"hello"},"#,
        r#"{"role":"assistant","content":"hi there"},"#,
        r#"{"role":"assistant","tool_calls":[{"id":"r","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a.txt\"}"}}]},"#,
        r#"{"role":"tool","tool_call_id":"r","content":"alpha"},"#,
        r#"{"role":"assistant","content":"it says alpha"}]"#
    );
    std::fs::write(&path, written).unwrap();

    world.daemon(async {
        let session = world.start(true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Loading wrote nothing.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
        assert!(!world.file("s.messages.json.prev").exists());
        assert!(!world.file("s.messages.json.damaged").exists());
        assert!(notices(&session).is_empty(), "{:?}", notices(&session));

        crate::common::turn(&session, "next").await;
        let requests = world.fake.requests();
        let sent = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_paired(sent);
        // Every message after the instructions is sent as it was stored, then the new one.
        let stored: Vec<Value> = serde_json::from_str(written).unwrap();
        for (sent, stored) in sent[1..].iter().zip(&stored[1..]) {
            assert_eq!(sent["role"], stored["role"]);
            assert_eq!(sent["tool_call_id"], stored["tool_call_id"]);
            assert_eq!(sent["tool_calls"][0]["id"], stored["tool_calls"][0]["id"]);
            if stored["content"].is_string() {
                assert_eq!(sent["content"], stored["content"]);
            }
        }
        assert_eq!(sent.len(), stored.len() + 1);
        assert_eq!(sent.last().unwrap()["content"], "next");
        // The first write after it keeps the old file as the previous copy, byte for byte.
        wait_for("the turn to be saved", || {
            world.file("s.messages.json.prev").exists()
        })
        .await;
        assert_eq!(
            std::fs::read_to_string(world.file("s.messages.json.prev")).unwrap(),
            written
        );
    });
}

/// Kills the daemon in the middle of `work`, after its two rounds.
fn killed_after_two_rounds(world: &World, prepare: impl FnOnce(&Session)) {
    world.until_killed(async {
        let session = world.start(false);
        prepare(&session);
        two_rounds_done(world, &session).await;
        (session, ())
    });
}

/// A turn the daemon holds to limits it keeps in memory alone (a read-only review) is not kept:
/// a restart lifts those limits, so the turn is cut off, never taken up again without them.
#[test]
fn a_turn_that_is_not_kept_is_cut_off_by_a_restart_not_continued() {
    let world = World::new();
    killed_after_two_rounds(&world, |session| session.keep_turns(false));
    assert!(
        !world.file("s.agents/root.turn").exists(),
        "nothing was kept"
    );
    let asked = world.fake.requests().len();
    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to be failed", || {
            last_turn_end(&session).is_some()
        })
        .await;
        let Some(SessionEvent::TurnFailed { message, .. }) = last_turn_end(&session) else {
            panic!("the turn is cut off, not completed");
        };
        assert!(imperium_engine::cut_off_by_restart(&message), "{message}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(world.fake.requests().len(), asked, "nothing went on");
        assert_eq!(world.tools.marks.load(Ordering::SeqCst), 2);
    });
}

/// Keeping can be turned off while a turn runs: the copy on disk goes at once.
#[test]
fn turning_the_keeping_off_removes_the_kept_turn_at_once() {
    let world = World::new();
    world.until_killed(async {
        let session = world.start(false);
        two_rounds_done(&world, &session).await;
        assert!(world.file("s.agents/root.turn").exists());
        session.keep_turns(false);
        assert!(!world.file("s.agents/root.turn").exists());
        (session, ())
    });
    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to be failed", || {
            last_turn_end(&session).is_some()
        })
        .await;
        assert!(matches!(
            last_turn_end(&session),
            Some(SessionEvent::TurnFailed { .. })
        ));
    });
}

/// What archiving does: the session is stopped and its turn given up for good. Opened again
/// (the journal then says the stop is over), the turn is reported as cut off and nothing runs.
#[test]
fn a_turn_given_up_for_good_does_not_start_again_when_the_session_is_opened() {
    let world = World::new();
    // The model never answers after the second round, so the turn is running whenever asked.
    world.fake.always_stalls.store(true, Ordering::SeqCst);
    world.until_killed(async {
        let session = world.start(false);
        two_rounds_done(&world, &session).await;
        session.stop();
        wait_for("the stopped turn to be held", || {
            world.file("s.agents/root.held").exists()
        })
        .await;
        session.abandon_kept_turn();
        assert!(!world.file("s.agents/root.held").exists());
        assert!(!world.file("s.agents/root.turn").exists());
        // As archiving records it: the stop is over.
        session.resume_work();
        wait_for("the resume to be recorded", || {
            root_events(&session)
                .iter()
                .any(|event| matches!(event, SessionEvent::WorkResumed {}))
        })
        .await;
        (session, ())
    });
    let asked = world.fake.requests().len();
    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to be failed", || {
            last_turn_end(&session).is_some()
        })
        .await;
        let Some(SessionEvent::TurnFailed { message, .. }) = last_turn_end(&session) else {
            panic!("the turn does not go on");
        };
        assert!(imperium_engine::cut_off_by_restart(&message), "{message}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(world.fake.requests().len(), asked, "nothing was sent");
        assert!(!world.file("s.agents/root.turn").exists());
    });
}

/// Stopped while a tool ran, then the daemon went down: the turn never reached its hold, so no
/// held copy exists. The rounds it had kept are not thrown away: the session comes back stopped
/// with them, the running call is told as unknown, and the turn goes on at the resume.
#[test]
fn a_turn_stopped_during_a_tool_call_keeps_its_rounds_across_a_restart() {
    let world = World::new();
    world.until_killed(async {
        let session = world.start(false);
        let mut events = session.subscribe();
        session.send("risky".into()).unwrap();
        let asked = until(&mut events, "root", |event| {
            matches!(event, SessionEvent::PermissionRequested { .. })
        })
        .await;
        let SessionEvent::PermissionRequested { request_id, .. } = asked.last().unwrap().event
        else {
            unreachable!()
        };
        session
            .respond(request_id, PermissionDecision::Allow)
            .unwrap();
        world.tools.entered.notified().await;
        session.stop();
        until(&mut events, "root", |event| {
            matches!(event, SessionEvent::WorkStopped {})
        })
        .await;
        (session, ())
    });
    assert!(!world.file("s.agents/root.held").exists(), "never held");
    assert!(world.file("s.agents/root.turn").exists());

    world.daemon(async {
        let session = world.start(true);
        assert!(session.is_stopped());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            last_turn_end(&session).is_none(),
            "the turn is held, not failed: {:?}",
            last_turn_end(&session)
        );
        assert_eq!(world.fake.requests().len(), 1, "nothing runs while stopped");
        // Resumed, it goes on from its rounds, with the call told as unknown.
        session.resume_work();
        let fake = Arc::clone(&world.fake);
        wait_for("the turn to go on", || fake.requests().len() >= 2).await;
        let requests = world.fake.requests();
        let sent = requests[1]["messages"].as_array().unwrap();
        assert_paired(sent);
        assert!(
            result_of(sent, "h1").contains("Outcome unknown, check before repeating"),
            "{sent:#?}"
        );
        assert_eq!(world.tools.held.load(Ordering::SeqCst), 1);
    });
}

/// The journal cannot be flushed to the disk: a call that changes something is not run, since
/// after a power cut nothing would show that it had started.
#[test]
fn a_call_with_effects_does_not_run_when_its_start_cannot_be_put_on_disk() {
    let world = World::new();
    // The model answers the third request at once.
    world.fake.stalled.store(true, Ordering::SeqCst);
    world.daemon(async {
        let session = world.start(false);
        // Let the session start before the fault: the hook needs nothing else.
        session.inject_journal_fault();
        session.send("work".into()).unwrap();
        wait_for("the turn to end", || last_turn_end(&session).is_some()).await;
        assert_eq!(
            world.tools.marks.load(Ordering::SeqCst),
            0,
            "no call ran without its record"
        );
        let requests = world.fake.requests();
        let sent = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_paired(sent);
        assert!(result_of(sent, "c1").contains("did not run"), "{sent:#?}");
        assert!(
            notices(&session)
                .iter()
                .any(|notice| notice.contains("journal could not be written")),
            "{:?}",
            notices(&session)
        );
    });
}

/// The saved conversation cannot be parsed, but the turn that was running is kept with the
/// whole conversation: the session starts from that, and nothing is refused.
#[test]
fn a_kept_turn_stands_in_for_a_conversation_file_that_cannot_be_read() {
    let world = World::new();
    world.daemon(async {
        let session = world.start(false);
        crate::common::turn(&session, "one").await;
        wait_for("the turn to be saved", || {
            world.file("s.messages.json").exists()
        })
        .await;
    });
    world.until_killed(async {
        let session = world.start(true);
        two_rounds_done(&world, &session).await;
        (session, ())
    });
    std::fs::write(world.file("s.messages.json"), "[{\"role\":\"us").unwrap();

    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to end", || last_turn_end(&session).is_some()).await;
        assert!(matches!(
            last_turn_end(&session),
            Some(SessionEvent::TurnCompleted { .. })
        ));
        let requests = world.fake.requests();
        let sent = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_eq!(user_texts(sent), ["one", "work"]);
        assert!(
            notices(&session)
                .iter()
                .any(|notice| notice.contains("kept on disk with the whole conversation")),
            "{:?}",
            notices(&session)
        );
        // The unreadable file was kept, not written over.
        assert_eq!(
            std::fs::read_to_string(world.file("s.messages.json.damaged")).unwrap(),
            "[{\"role\":\"us"
        );
    });
}

/// A kept turn that is older than the saved conversation is the trace of turns that ended
/// since (another version of the daemon ran them): it is left out and removed, not gone on
/// with over the newer conversation.
#[test]
fn a_kept_turn_older_than_the_saved_conversation_is_not_taken_up() {
    let world = World::new();
    killed_after_two_rounds(&world, |_| {});
    assert!(world.file("s.agents/root.turn").exists());
    // Later, a conversation was saved that knows nothing of the kept turn.
    std::thread::sleep(Duration::from_millis(1_200));
    std::fs::write(
        world.file("s.messages.json"),
        r#"[{"role":"user","content":"newer"},{"role":"assistant","content":"ok"}]"#,
    )
    .unwrap();
    let asked = world.fake.requests().len();

    world.daemon(async {
        let session = world.start(true);
        wait_for("the turn to be failed", || {
            last_turn_end(&session).is_some()
        })
        .await;
        assert!(matches!(
            last_turn_end(&session),
            Some(SessionEvent::TurnFailed { .. })
        ));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            world.fake.requests().len(),
            asked,
            "the old turn did not go on"
        );
        assert!(!world.file("s.agents/root.turn").exists());
        crate::common::turn(&session, "next").await;
        let requests = world.fake.requests();
        let sent = requests.last().unwrap()["messages"].as_array().unwrap();
        assert_eq!(user_texts(sent), ["newer", "next"]);
    });
}
