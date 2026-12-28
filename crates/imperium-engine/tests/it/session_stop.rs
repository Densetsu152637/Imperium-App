//! Stopping a session: the root and every subagent halt at their next safe point (a model
//! request in flight is cancelled and sent again on resume), nothing progresses while stopped,
//! state is kept, queued messages wait, the stop survives a restart, and resuming completes
//! the work. A turn a Ratio harness runs is cancelled instead, with every call it has open.

use crate::common::until;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    AcquireFuture, Availability, LocalLease, LocalModels, LocalRequest, ToolCheck, ToolContext,
    ToolFuture, ToolProvider, ToolSpec,
};
use imperium_engine::bridge::BridgeWait;
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, compile};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_protocol::session::{
    AgentEvent, AgentStatus, PermissionDecision, SendMode, SessionEvent, SessionStatus, StopCause,
};
use imperium_tools::runtime::{
    BoxFuture, RunFuture, STOP_SENTINEL, SpawnEnd, Spawned, SpawnedChild,
};
use imperium_tools::{ProcessSpec, Remote, RunOutput, Runner, ToolError, Workspace};
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// A fake OpenAI-compatible endpoint that records every request. Root agent: `delegate`
/// spawns `sub work` and awaits it; `slow` answers after a pause. Subagent: `sub work` pauses,
/// then reads a.txt, then reports `sub done`. Anything else is answered `done`.
#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

impl Fake {
    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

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
    let pause = || tokio::time::sleep(Duration::from_millis(800));
    if is_subagent(body) {
        return match (role.as_str(), said.as_str()) {
            ("user", "sub work") => {
                pause().await;
                call("sub-read", "read_file", json!({"path": "a.txt"}))
            }
            _ => text("sub done"),
        };
    }
    match (role.as_str(), said.as_str()) {
        ("user", "delegate") => call("spawn", "spawn_agent", json!({"brief": "sub work"})),
        ("tool", said) if said.starts_with("started t1") => call("await", "await_tasks", json!({})),
        ("tool", said) if said.contains("## t1") => text("all done"),
        ("user", "serve") => call(
            "s",
            "run_command",
            json!({"command": "serve", "background": true}),
        ),
        ("user", "find") => call("g", "glob", json!({"pattern": "*"})),
        ("user", "find twice") => stream(json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "g1", "function": {"name": "glob",
                "arguments": json!({"pattern": "*"}).to_string()}},
            {"index": 1, "id": "g2", "function": {"name": "glob",
                "arguments": json!({"pattern": "*.txt"}).to_string()}}
        ]}}]})),
        ("user", "write") => call("w", "write_file", json!({"path": "b.txt", "content": "x"})),
        ("user", "slow") => {
            pause().await;
            text("done slowly")
        }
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

fn start(url: &str, dir: &std::path::Path, resume: bool) -> Session {
    Session::spawn(config(url, dir, resume)).unwrap()
}

fn config(url: &str, dir: &std::path::Path, resume: bool) -> SessionConfig {
    SessionConfig {
        model: Some(crate::common::openai_model("m", url.into())),
        resume,
        max_steps: 8,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    }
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

fn root_turn_ended(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
    )
}

/// Requests whose last message is the subagent's brief.
fn brief_requests(fake: &Fake) -> usize {
    fake.requests()
        .iter()
        .filter(|body| is_subagent(body) && last_message(body).1 == "sub work")
        .count()
}

#[tokio::test]
async fn a_stopped_session_halts_its_subagents_and_resuming_completes_the_work() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha").unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("delegate".into()).unwrap();
    until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    // Stopped while the subagent's first model call is answering: it is cancelled.
    tokio::time::sleep(Duration::from_millis(200)).await;
    session.stop();
    assert!(session.is_stopped());
    assert_eq!(session.status().0, SessionStatus::Paused);
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::WorkStopped {})
    })
    .await;
    // Let a tool call in flight finish and every agent reach its safe point.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drain(&mut events, Duration::ZERO).await;
    let requests = fake.requests().len();

    // Nothing progresses while stopped: no new requests, no reports, no turn ends.
    let quiet = drain(&mut events, Duration::from_millis(1_500)).await;
    assert_eq!(fake.requests().len(), requests);
    assert!(!quiet.iter().any(|event| matches!(
        event.event,
        SessionEvent::TaskFinished { .. }
            | SessionEvent::TurnCompleted { .. }
            | SessionEvent::ToolStarted { .. }
    )));
    // The subagent is still working, its state kept to go on from.
    let t1 = session
        .agents()
        .into_iter()
        .find(|agent| agent.agent_id == "t1")
        .unwrap();
    assert_eq!(t1.status, AgentStatus::Running);
    let saved = std::fs::read_to_string(dir.path().join(".sessions/s.agents/t1.json")).unwrap();
    assert!(saved.contains("sub work"));
    // Stopping again changes nothing.
    session.stop();

    // Resumed: the cancelled request is sent again and the work completes.
    session.resume_work();
    assert!(!session.is_stopped());
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{:?}",
        turn.last()
    );
    assert!(turn.iter().any(|event| matches!(
        &event.event,
        SessionEvent::TaskFinished { ok: true, report, .. } if report == "sub done"
    )));
    assert_eq!(brief_requests(&fake), 2, "the cancelled call is sent again");
    assert_eq!(session.status().0, SessionStatus::Idle);
}

#[tokio::test]
async fn a_stop_survives_a_restart_and_keeps_the_queue_waiting() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("slow".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    session.stop();
    let later = session
        .send_message("later".into(), SendMode::Queue, None)
        .unwrap();
    until(
        &mut events,
        "root",
        |event| matches!(event, SessionEvent::MessageQueued { id, .. } if *id == later),
    )
    .await;
    // The daemon stops while the session is stopped.
    drop(session);
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let requests = fake.requests().len();

    let resumed = start(&url, dir.path(), true);
    assert!(resumed.is_stopped());
    assert_eq!(resumed.status().0, SessionStatus::Paused);
    let mut events = resumed.subscribe();
    // A message sent to the stopped, idle session waits too.
    resumed.send("another".into()).unwrap();
    drain(&mut events, Duration::from_millis(800)).await;
    assert_eq!(fake.requests().len(), requests, "nothing ran while stopped");
    let queue: Vec<String> = resumed
        .queue(None)
        .unwrap()
        .into_iter()
        .map(|message| message.text)
        .collect();
    assert_eq!(queue, ["later", "another"]);

    // Resumed: the queue runs, in order.
    resumed.resume_work();
    let mut started = Vec::new();
    while started.len() < 2 {
        for event in until(&mut events, "root", root_turn_ended).await {
            if let SessionEvent::TurnStarted { text, .. } = event.event {
                started.push(text);
            }
        }
    }
    assert_eq!(started, ["later", "another"]);
    assert!(resumed.queue(None).unwrap().is_empty());
}

#[tokio::test]
async fn a_message_sent_right_after_stopping_an_idle_session_waits() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    // Stop and send back to back, with nothing running: the loop may see the message in the same
    // wake-up as the stop, and must still hold it for the resume.
    session.stop();
    session.send("right after".into()).unwrap();
    let quiet = drain(&mut events, Duration::from_millis(800)).await;
    assert!(
        !quiet
            .iter()
            .any(|event| matches!(event.event, SessionEvent::TurnStarted { .. })),
        "no turn starts while stopped"
    );
    assert!(fake.requests().is_empty(), "nothing ran while stopped");

    session.resume_work();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(turn.iter().any(|event| matches!(
        &event.event,
        SessionEvent::TurnStarted { text, .. } if text == "right after"
    )));
    assert_eq!(fake.requests().len(), 1);
}

/// A stop while the agent waits for a permission answer halts the turn there: the request is
/// taken back (not denied: the model is not told the user refused), the session shows as
/// stopped rather than asking, nothing runs, and on resume the same call is asked again. The
/// pilot's stop left the request pending, so the turn never reached a safe point and the
/// session went on counting as working.
#[tokio::test]
async fn a_stop_during_a_permission_wait_withdraws_the_request_and_asks_again_on_resume() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();

    session.send("write".into()).unwrap();
    let asked = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionRequested { .. })
    })
    .await;
    let SessionEvent::PermissionRequested { request_id, .. } = asked.last().unwrap().event else {
        unreachable!()
    };
    session.stop();
    let stopped = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionWithdrawn { request_id: id, .. } if *id == request_id)
    })
    .await;
    assert!(
        !stopped
            .iter()
            .any(|event| matches!(event.event, SessionEvent::ToolFinished { .. })),
        "{stopped:?}"
    );
    assert_eq!(
        session.status(),
        (SessionStatus::Paused, Some("stopped".into()))
    );
    // A late answer to the withdrawn request runs nothing.
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    let quiet = drain(&mut events, Duration::from_millis(800)).await;
    assert!(!quiet.iter().any(|event| matches!(
        event.event,
        SessionEvent::ToolStarted { .. } | SessionEvent::PermissionRequested { .. }
    )));
    assert_eq!(fake.requests().len(), 1);
    assert!(!dir.path().join("b.txt").exists());

    // Resumed: the call is asked again, and runs once allowed.
    session.resume_work();
    let again = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionRequested { .. })
    })
    .await;
    let SessionEvent::PermissionRequested {
        request_id: again, ..
    } = again.last().unwrap().event
    else {
        unreachable!()
    };
    assert_ne!(again, request_id);
    session.respond(again, PermissionDecision::Allow).unwrap();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{turn:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "x"
    );
    assert_eq!(
        fake.requests().len(),
        2,
        "the model was not asked again meanwhile"
    );
}

/// The pilot's state at its daemon restart: stopped while a permission request waited. After the
/// restart the session is still stopped, and nothing runs or asks until it is resumed.
#[tokio::test]
async fn a_session_stopped_during_a_permission_wait_stays_stopped_across_a_restart() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    session.send("write".into()).unwrap();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionRequested { .. })
    })
    .await;
    session.stop();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::PermissionWithdrawn { .. })
    })
    .await;
    drop(session);
    drop(events);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let requests = fake.requests().len();

    let resumed = start(&url, dir.path(), true);
    assert!(resumed.is_stopped());
    assert_eq!(
        resumed.status(),
        (SessionStatus::Paused, Some("stopped".into()))
    );
    let mut events = resumed.subscribe();
    let quiet = drain(&mut events, Duration::from_millis(1_000)).await;
    assert!(!quiet.iter().any(|event| matches!(
        event.event,
        SessionEvent::TurnStarted { .. }
            | SessionEvent::PermissionRequested { .. }
            | SessionEvent::ToolStarted { .. }
    )));
    assert_eq!(
        fake.requests().len(),
        requests,
        "nothing ran after the restart"
    );
    assert!(!dir.path().join("b.txt").exists());
}

/// Adds one to its counter when dropped, so a future dropped halfway is counted.
struct CountDrop(Arc<AtomicUsize>);

impl Drop for CountDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Waits until `counter` reaches `wanted`.
async fn reaches(counter: &AtomicUsize, wanted: usize, what: &str) {
    for _ in 0..600 {
        if counter.load(Ordering::SeqCst) >= wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "{what}: {} of {wanted} within 15 s",
        counter.load(Ordering::SeqCst)
    );
}

/// A model that never answers: how many calls it was sent, and how many of them were given up.
async fn serve_hanging() -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let (sent, dropped) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (calls, ends) = (Arc::clone(&sent), Arc::clone(&dropped));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(_): axum::Json<Value>| {
            let held = CountDrop(Arc::clone(&ends));
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                let _held = held;
                std::future::pending::<String>().await
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, sent, dropped)
}

/// A root profile that asks four profiles of its own, two at a time. The settled form goes on
/// past a branch that failed, so only a cancellation keeps the last two from starting.
const BRANCHES: &str = r#"meta { name: "branches", version: "0.1.0", description: "session stop test: parallel branches" }

harness branch(question: Str) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let settled = par_map_settled(["a", "b", "c", "d"], |q: Str| branch(q), limit: 2)
  { text: "{list.len(settled)} branches ended", status: ReplyStatus.done }
}
"#;

fn branches() -> Harness {
    profile(BRANCHES)
}

/// A harness that runs `source`, a package named `branches`.
fn profile(source: &str) -> Harness {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("branches").expect("a package name"),
    );
    let main = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, source.as_bytes().to_vec());
    Harness {
        program: compile(&registry, "user:branches")
            .unwrap_or_else(|error| panic!("the profile does not compile: {error:?}")),
        source: "user".into(),
        aliases: Default::default(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap: None,
        card: Card {
            max_output: Some(4000),
            window: Some(32_768),
            prices: None,
            local: false,
            structured: ratio::host::Structured::None,
            logprobs: false,
            thinking_cap: false,
            reasoning_stream: false,
        },
        watch: None,
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    }
}

/// Stopping cancels the root's harness turn and every branch it has open: the calls in flight
/// are given up, and neither the branches still to come nor a resume makes another one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_cancels_every_branch_of_the_roots_harness_turn() {
    let (url, sent, dropped) = serve_hanging().await;
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn_with(
        config(&url, dir.path(), false),
        SessionOptions {
            ratio_harness: Some(Arc::new(branches())),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    reaches(&sent, 2, "model calls in flight").await;

    session.stop();
    let ended = until(&mut events, "root", root_turn_ended).await;
    let SessionEvent::TurnFailed {
        message, stopped, ..
    } = &ended.last().unwrap().event
    else {
        panic!("the turn completed: {ended:?}");
    };
    // Stopped by the user, not failed: shown so, and the session stays paused as stopped.
    assert_eq!(*stopped, Some(StopCause::User), "{message}");
    reaches(&dropped, 2, "calls given up").await;
    drain(&mut events, Duration::from_millis(800)).await;
    assert_eq!(
        sent.load(Ordering::SeqCst),
        2,
        "no branch started after the stop"
    );

    session.resume_work();
    drain(&mut events, Duration::from_millis(500)).await;
    assert_eq!(
        sent.load(Ordering::SeqCst),
        2,
        "the cancelled turn does not go on"
    );
}

/// A loaded local model whose slots are all taken until `free` is set.
#[derive(Debug)]
struct Busy {
    url: String,
    free: tokio::sync::watch::Sender<bool>,
    queued: AtomicUsize,
    left: Arc<AtomicUsize>,
}

impl LocalModels for Busy {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        _holder: &'a str,
        _request: LocalRequest,
    ) -> AcquireFuture<'a> {
        Box::pin(async move {
            let _waiting = CountDrop(Arc::clone(&self.left));
            self.queued.fetch_add(1, Ordering::SeqCst);
            let mut free = self.free.subscribe();
            let _ = free.wait_for(|free| *free).await;
            Ok(LocalLease::new(self.url.clone(), Some(0), None, ()))
        })
    }
}

/// A native turn that waits for a local model's slot leaves the queue when the session is
/// stopped, makes no call when a slot comes free, and asks again on resume.
#[tokio::test]
async fn a_stop_takes_a_turn_out_of_the_queue_for_a_slot() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let busy = Arc::new(Busy {
        url: url.clone(),
        free: tokio::sync::watch::Sender::new(false),
        queued: AtomicUsize::new(0),
        left: Arc::default(),
    });
    let mut config = config(&url, dir.path(), false);
    if let Some(model) = &mut config.model {
        model.local = true;
    }
    config.local = Some(Arc::clone(&busy) as Arc<dyn LocalModels>);
    // The aids for small models make calls of their own; only the turn's is wanted here.
    config.harness = imperium_config::HarnessSettings {
        dereference: imperium_config::HarnessMode::Off,
        state: imperium_config::HarnessMode::Off,
        hints: imperium_config::HarnessMode::Off,
        clarify: imperium_config::HarnessMode::Off,
        ..Default::default()
    };
    let session = Session::spawn(config).unwrap();
    let mut events = session.subscribe();
    session.send("hello".into()).unwrap();
    reaches(&busy.queued, 1, "calls waiting for a slot").await;

    session.stop();
    reaches(&busy.left, 1, "calls out of the queue").await;
    busy.free.send_replace(true);
    let quiet = drain(&mut events, Duration::from_millis(500)).await;
    assert!(!quiet.iter().any(|event| root_turn_ended(&event.event)));
    assert!(
        fake.requests().is_empty(),
        "no model call while the session is stopped"
    );

    session.resume_work();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{turn:?}"
    );
    assert_eq!(fake.requests().len(), 1);
}

/// Two tools: `held` runs until it is released, `mark` counts its runs. With `stops` set, the
/// session is stopped while a call of `mark` is judged, after the turn last looked for a stop.
#[derive(Debug, Default)]
struct Pair {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    marks: AtomicUsize,
    stops: Mutex<Option<std::sync::Weak<Session>>>,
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
        if name == "mark"
            && let Some(session) = self.stops.lock().unwrap().take()
        {
            session.upgrade().unwrap().stop();
        }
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

/// A session with the tools `pair`, on a model that answers a message with a call of each of
/// `calls` at once and their results with `done`.
async fn start_with_calls(
    pair: &Arc<Pair>,
    dir: &std::path::Path,
    calls: &'static [&'static str],
) -> Arc<Session> {
    start_on(&serve_calls(calls).await, pair, dir, false)
}

fn start_on(url: &str, pair: &Arc<Pair>, dir: &std::path::Path, resume: bool) -> Arc<Session> {
    let mut config = config(url, dir, resume);
    config.tools = vec![Arc::clone(pair) as Arc<dyn ToolProvider>];
    Arc::new(Session::spawn(config).unwrap())
}

async fn serve_calls(calls: &'static [&'static str]) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| async move {
            let answer = if last_message(&body).0 == "user" {
                let calls: Vec<Value> = calls
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        json!({"index": index, "id": name,
                            "function": {"name": name, "arguments": "{}"}})
                    })
                    .collect();
                stream(json!({"choices": [{"delta": {"tool_calls": calls}}]}))
            } else {
                text("done")
            };
            ([("content-type", "text/event-stream")], answer)
        }),
    );
    crate::common::serve_chat(app).await
}

/// A stop during the first call of an answer holds the others: they run on resume.
#[tokio::test]
async fn a_stop_between_two_calls_of_an_answer_holds_the_second_until_the_resume() {
    let pair = Arc::new(Pair::default());
    let dir = tempfile::tempdir().unwrap();
    let session = start_with_calls(&pair, dir.path(), &["held", "mark"]).await;
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    pair.entered.notified().await;

    session.stop();
    pair.release.notify_one();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::ToolFinished { .. })
    })
    .await;
    let quiet = drain(&mut events, Duration::from_millis(500)).await;
    assert!(
        !quiet
            .iter()
            .any(|event| matches!(event.event, SessionEvent::ToolStarted { .. })),
        "{quiet:?}"
    );
    assert_eq!(pair.marks.load(Ordering::SeqCst), 0);

    session.resume_work();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{turn:?}"
    );
    assert_eq!(pair.marks.load(Ordering::SeqCst), 1);
}

/// A stop that lands after a call was judged, just before it would start, still keeps it from
/// running; the model reads that it did not run.
#[tokio::test]
async fn a_stop_just_before_a_call_starts_keeps_it_from_running() {
    let pair = Arc::new(Pair::default());
    let dir = tempfile::tempdir().unwrap();
    let session = start_with_calls(&pair, dir.path(), &["mark"]).await;
    *pair.stops.lock().unwrap() = Some(Arc::downgrade(&session));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let seen = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::ToolFinished { .. })
    })
    .await;
    assert!(session.is_stopped());
    assert!(matches!(
        seen.last().unwrap().event,
        SessionEvent::ToolFinished { ok: false, .. }
    ));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event.event, SessionEvent::ToolStarted { .. })),
        "{seen:?}"
    );
    session.resume_work();
    until(&mut events, "root", root_turn_ended).await;
    assert_eq!(pair.marks.load(Ordering::SeqCst), 0);
}

/// Stopped between two calls of an answer and restarted there, the turn goes on when it is
/// resumed; the call that was not reached is not run for it.
#[tokio::test]
async fn a_turn_stopped_between_two_calls_is_kept_across_a_restart() {
    let pair = Arc::new(Pair::default());
    let dir = tempfile::tempdir().unwrap();
    let url = serve_calls(&["held", "mark"]).await;
    let session = start_on(&url, &pair, dir.path(), false);
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    pair.entered.notified().await;
    session.stop();
    pair.release.notify_one();
    until(&mut events, "root", |event| {
        matches!(event, SessionEvent::ToolFinished { .. })
    })
    .await;
    drain(&mut events, Duration::from_millis(500)).await;
    drop(events);
    drop(session);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let resumed = start_on(&url, &pair, dir.path(), true);
    assert!(resumed.is_stopped());
    let mut events = resumed.subscribe();
    resumed.resume_work();
    let turn = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            turn.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{turn:?}"
    );
    assert_eq!(pair.marks.load(Ordering::SeqCst), 0);
}

/// A review in branches that ask again when an answer fails, as a profile's reviewers do.
const REVIEW: &str = r#"meta { name: "branches", version: "0.1.0", description: "session stop test: a review that retries" }

harness branch(question: Str) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

harness reviewer(question: Str) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  if let Ok { value } = result(|| branch(question)) {
    return value
  }
  branch(question)
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let settled = par_map_settled(["a", "b", "c"], |q: Str| reviewer(q), limit: 3)
  { text: "{list.len(settled)} branches ended", status: ReplyStatus.done }
}
"#;

/// Stopping a session whose review waits for a local model's slot takes the waiting call out of
/// the queue, and neither the calls behind it nor a reviewer's second try joins the queue or is
/// sent once the model is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_a_review_that_waits_for_a_local_model_with_its_retries() {
    let (url, sent, _) = serve_hanging().await;
    let dir = tempfile::tempdir().unwrap();
    let busy = Arc::new(Busy {
        url: url.clone(),
        free: tokio::sync::watch::Sender::new(false),
        queued: AtomicUsize::new(0),
        left: Arc::default(),
    });
    let mut config = config(&url, dir.path(), false);
    if let Some(model) = &mut config.model {
        model.local = true;
    }
    config.local = Some(Arc::clone(&busy) as Arc<dyn LocalModels>);
    let session = Session::spawn_with(
        config,
        SessionOptions {
            ratio_harness: Some(Arc::new(profile(REVIEW))),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    reaches(&busy.queued, 1, "calls waiting for a slot").await;

    session.stop();
    let ended = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            ended.last().unwrap().event,
            SessionEvent::TurnFailed {
                stopped: Some(StopCause::User),
                ..
            }
        ),
        "{ended:?}"
    );
    let queued = busy.queued.load(Ordering::SeqCst);
    reaches(&busy.left, queued, "calls out of the queue").await;
    busy.free.send_replace(true);
    drain(&mut events, Duration::from_millis(800)).await;
    assert_eq!(
        busy.queued.load(Ordering::SeqCst),
        queued,
        "no retry joined the queue after the stop"
    );
    assert_eq!(sent.load(Ordering::SeqCst), 0, "nothing was sent");
}

/// A subagent stopped with its session is let go, with all it holds, once the session is over:
/// nobody can resume it any more.
#[tokio::test]
async fn a_stopped_subagent_is_let_go_when_its_session_is_over() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let pair = Arc::new(Pair::default());
    let session = start_on(&url, &pair, dir.path(), false);
    let mut events = session.subscribe();
    session.send("delegate".into()).unwrap();
    until(&mut events, "t1", |event| {
        matches!(event, SessionEvent::TurnStarted { .. })
    })
    .await;
    session.stop();
    // Every agent reaches its safe point.
    drain(&mut events, Duration::from_millis(500)).await;
    drop(events);
    drop(session);
    for _ in 0..400 {
        if Arc::strong_count(&pair) == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("something still holds the session's tools");
}

/// A runtime that is asked what it has before a command starts, and answers when it is released.
#[derive(Debug, Default)]
struct SlowRuntime {
    asked: tokio::sync::Notify,
    release: tokio::sync::Notify,
    started: AtomicUsize,
    ended: Arc<AtomicUsize>,
}

/// A command that ends only when it is killed.
struct Endless(Arc<AtomicUsize>);

impl SpawnedChild for Endless {
    fn wait(&mut self) -> BoxFuture<'_, SpawnEnd> {
        Box::pin(std::future::pending())
    }

    fn kill(&mut self) -> BoxFuture<'_, ()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
}

impl Runner for SlowRuntime {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        let probe = spec
            .args
            .last()
            .is_some_and(|script| script.starts_with("for t in rg"));
        Box::pin(async move {
            if probe {
                self.asked.notify_one();
                self.release.notified().await;
            }
            Ok(RunOutput {
                code: Some(0),
                ..RunOutput::default()
            })
        })
    }

    fn spawn(&self, _spec: &ProcessSpec) -> Result<Spawned, ToolError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        Ok(Spawned {
            stdout: None,
            stderr: None,
            child: Box::new(Endless(Arc::clone(&self.ended))),
        })
    }
}

/// A background command that had passed every check when the stop came, and starts after it, is
/// ended at once; the model reads that.
#[tokio::test]
async fn a_background_command_that_starts_after_the_stop_is_ended_at_once() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(SlowRuntime::default());
    let mut config = config(&url, dir.path(), false);
    config.workspace = Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        Arc::clone(&runtime) as Arc<dyn Runner>,
    )
    .unwrap();
    config.pre_approved = vec!["run_command".into()];
    let session = Session::spawn(config).unwrap();
    let mut events = session.subscribe();
    session.send("serve".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), runtime.asked.notified())
        .await
        .expect("the command is about to start");

    session.stop();
    runtime.release.notify_one();
    let seen = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::ToolFinished { .. })
    })
    .await;
    let SessionEvent::ToolFinished { ok, output, .. } = &seen.last().unwrap().event else {
        unreachable!()
    };
    assert!(
        !ok && output.contains("the session was stopped"),
        "{output}"
    );
    assert_eq!(runtime.started.load(Ordering::SeqCst), 1);
    assert_eq!(session.workspace().processes().running(), 0);
    reaches(&runtime.ended, 1, "commands ended").await;
    assert!(session.is_stopped());
}

/// A runtime whose foreground commands never end by themselves; it records their scripts and the
/// calls that stop them.
#[derive(Debug, Default)]
struct HeldRuntime {
    entered: tokio::sync::Notify,
    held: Mutex<Vec<String>>,
    stops: Mutex<Vec<String>>,
    stopped: AtomicUsize,
}

impl Runner for HeldRuntime {
    fn run<'a>(
        &'a self,
        spec: &'a ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            let script = spec.args.last().cloned().unwrap_or_default();
            if script.contains("imperium-pid-") {
                self.held.lock().unwrap().push(script);
                self.entered.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(RunOutput {
                code: Some(0),
                ..RunOutput::default()
            })
        })
    }

    fn run_blocking(&self, spec: &ProcessSpec, _timeout: Duration) -> Result<RunOutput, ToolError> {
        let script = spec.args.last().cloned().unwrap_or_default();
        self.stops.lock().unwrap().push(script);
        self.stopped.fetch_add(1, Ordering::SeqCst);
        Ok(RunOutput {
            code: Some(0),
            stdout: format!("{STOP_SENTINEL}\n").into_bytes(),
            stderr: Vec::new(),
        })
    }
}

/// A stop gives up a bridged call in flight; its foreground command is ended in the remote
/// runtime as well, as a local one is.
#[tokio::test]
async fn a_stop_ends_a_bridged_foreground_command_in_the_runtime() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(HeldRuntime::default());
    let mut config = config(&url, dir.path(), false);
    config.workspace = Workspace::remote(
        Remote::Docker {
            container: "web".into(),
        },
        &["/app".into()],
        Arc::clone(&runtime) as Arc<dyn Runner>,
    )
    .unwrap();
    config.pre_approved = vec!["run_command".into()];
    let session = Session::spawn(config).unwrap();
    let id = session
        .start_tool("run_command", json!({"command": "serve"}).to_string(), true)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), runtime.entered.notified())
        .await
        .expect("the command runs");

    session.stop();
    let result = session.tool_result(&id, Duration::from_secs(15)).await;
    assert!(
        matches!(&result, BridgeWait::Done(result) if !result.ok
            && result.output.contains("the session was stopped")),
        "the call was not given up"
    );
    reaches(&runtime.stopped, 1, "stop calls").await;
    let held = runtime.held.lock().unwrap().clone();
    let stops = runtime.stops.lock().unwrap().clone();
    assert_eq!((held.len(), stops.len()), (1, 1), "{stops:?}");
    let file = held[0].split('"').nth(1).unwrap();
    assert!(file.contains("imperium-pid-"), "{}", held[0]);
    assert!(stops[0].contains(file), "{} has not {file}", stops[0]);
}

/// A folder of `files` files whose search takes 50 ms an entry while `slow` is set, and the
/// count of entries searches have visited.
fn slow_tree(files: usize) -> (tempfile::TempDir, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..files {
        std::fs::write(dir.path().join(format!("{index}.txt")), "x\n").unwrap();
    }
    let visited = Arc::new(AtomicUsize::new(0));
    let slow = Arc::new(AtomicBool::new(true));
    let (count, pause) = (Arc::clone(&visited), Arc::clone(&slow));
    imperium_tools::pace_searches_of(dir.path(), move || {
        count.fetch_add(1, Ordering::SeqCst);
        if pause.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    (dir, visited, slow)
}

/// The walks have ended: no entry is visited any more.
async fn assert_no_walk(visited: &AtomicUsize) {
    tokio::time::sleep(Duration::from_millis(400)).await;
    let seen = visited.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(visited.load(Ordering::SeqCst), seen, "a search went on");
}

/// Stop ends a running file search within a second; the turn is stopped, not failed, and goes
/// on when resumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_a_running_file_search() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    // Twenty seconds of walking, were it not stopped.
    let (dir, visited, _slow) = slow_tree(400);
    let session = start(&url, dir.path(), false);
    let mut events = session.subscribe();
    session.send("find".into()).unwrap();
    reaches(&visited, 3, "entries walked").await;

    let requests = fake.requests().len();
    let began = std::time::Instant::now();
    session.stop();
    let seen = until(&mut events, "root", |event| {
        matches!(event, SessionEvent::ToolFinished { .. })
    })
    .await;
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    let SessionEvent::ToolFinished { ok, output, .. } = &seen.last().unwrap().event else {
        unreachable!();
    };
    assert!(
        !ok && output.contains("the session was stopped"),
        "{output}"
    );
    assert_no_walk(&visited).await;
    let after = drain(&mut events, Duration::from_millis(300)).await;
    assert!(
        !after.iter().any(|event| root_turn_ended(&event.event)),
        "the turn waits, neither failed nor completed: {after:?}"
    );
    assert!(session.is_stopped());
    assert_eq!(
        fake.requests().len(),
        requests,
        "no model call while stopped"
    );

    session.resume_work();
    let ended = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            ended.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{ended:?}"
    );
}

/// The same for searches of one step that run at the same time: they are dropped with their
/// walks, and run again after the resume.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_file_searches_running_at_the_same_time() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake)).await;
    let (dir, visited, slow) = slow_tree(400);
    let mut config = config(&url, dir.path(), false);
    config.harness.parallel_reads = 4;
    let session = Session::spawn(config).unwrap();
    let mut events = session.subscribe();
    session.send("find twice".into()).unwrap();
    reaches(&visited, 6, "entries walked").await;

    session.stop();
    assert_no_walk(&visited).await;
    let after = drain(&mut events, Duration::from_millis(300)).await;
    assert!(
        !after.iter().any(|event| root_turn_ended(&event.event)),
        "{after:?}"
    );

    slow.store(false, Ordering::SeqCst);
    session.resume_work();
    let ended = until(&mut events, "root", root_turn_ended).await;
    assert!(
        matches!(
            ended.last().unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ),
        "{ended:?}"
    );
}

/// A stop the daemon makes says why and is not the user's: the turn is shown as failed. The
/// cause is kept although the session is resumed before the harness has wound down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_harness_turn_carries_the_cause_of_the_stop() {
    for (cause, resume) in [(StopCause::Timeout, false), (StopCause::User, true)] {
        let (url, sent, _dropped) = serve_hanging().await;
        let dir = tempfile::tempdir().unwrap();
        let session = Session::spawn_with(
            config(&url, dir.path(), false),
            SessionOptions {
                ratio_harness: Some(Arc::new(branches())),
                ..SessionOptions::default()
            },
        )
        .unwrap();
        let mut events = session.subscribe();
        session.send("go".into()).unwrap();
        reaches(&sent, 2, "model calls in flight").await;

        session.stop_for(cause);
        if resume {
            session.resume_work();
        }
        let ended = until(&mut events, "root", root_turn_ended).await;
        let SessionEvent::TurnFailed {
            message, stopped, ..
        } = &ended.last().unwrap().event
        else {
            panic!("the turn completed: {ended:?}");
        };
        assert_eq!(*stopped, Some(cause), "{message}");
        assert!(message.starts_with("Stopped"), "{message}");
    }
}
