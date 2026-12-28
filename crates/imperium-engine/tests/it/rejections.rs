//! Escalation's mechanism (Princeps plan D6, P-5): the rejection ledger, `agent_rejected`, the
//! `EscalationHook` and the takeover. A fake endpoint plays the root and its subagents.
//!
//! Unbound (the default) nothing is recorded or emitted; bound, a task's counted rejections of the
//! kinds the user listed reach the threshold within one turn, the hook is called once, and the
//! task is taken over: the same conversation and model, tools never widened, at most once.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::escalation::{
    Binding, BoundHook, EscalationConfig, EscalationHook, Takeover, TaskState,
};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_protocol::escalation::EscalationSkipReason;
use imperium_protocol::session::{
    AgentEvent, PermissionDecision, ROOT_AGENT, RejectionKind, SessionEvent,
};
use imperium_script::{Call, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// How the fake's subagents behave.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    /// Reads a file that is not there until two calls failed, then gives up.
    FailingReads,
    /// Reads a file that is not there once, then gives up.
    OneFailingRead,
    /// Asks to write a file until two requests were declined, then gives up.
    DeclinedWrites,
    /// As `DeclinedWrites`, and its takeover makes the first of those calls again.
    RepeatsDeclined,
    /// Runs one program (`run_script`) that asks to write two files, then gives up.
    ScriptedWrites,
    /// Runs a command that exits with code 3 until two ran, then gives up.
    ExpectedExits,
    /// Answers `done`, ending with a result that fails a goal when its brief says `critic`.
    Reviews,
}

struct Fake {
    work: Work,
    requests: Mutex<Vec<Value>>,
    /// The root's script: `(tool, arguments)` for each of its model calls, in order.
    root: Vec<(&'static str, Value)>,
    root_calls: AtomicUsize,
}

fn stream(delta: Value) -> String {
    let chunk = json!({"choices": [{"delta": delta}],
                       "usage": {"prompt_tokens": 10, "completion_tokens": 2}});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn text(content: &str) -> String {
    stream(json!({"content": content}))
}

fn call(id: &str, name: &str, arguments: Value) -> String {
    stream(json!({"tool_calls": [{"index": 0, "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}}]}))
}

fn is_subagent(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You are an Imperium subagent"))
}

fn tool_results(body: &Value) -> usize {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .count()
}

fn last_user(body: &Value) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default()
        .to_string()
}

/// A `doctrine-result/1` block whose one goal passes or fails.
fn result_block(task: &str, pass: bool) -> String {
    let block = json!({
        "schema": "doctrine-result/1", "task_id": task, "status": "ready for review",
        "verdicts": [{"goal": "the change is right", "pass": pass, "evidence": "read it"}],
        "commits": [], "paths": [],
        "next_action": {"action": "none", "owner": "root"}, "lessons": []
    });
    format!("```json\n{block}\n```")
}

impl Fake {
    fn new(work: Work, root: Vec<(&'static str, Value)>) -> Arc<Self> {
        Arc::new(Fake {
            work,
            requests: Mutex::new(Vec::new()),
            root,
            root_calls: AtomicUsize::new(0),
        })
    }

    fn subagent_requests(&self) -> Vec<Value> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|body| is_subagent(body))
            .cloned()
            .collect()
    }

    fn answer(&self, body: &Value) -> String {
        if is_subagent(body) {
            let said = last_user(body);
            if said.contains("<escalation-takeover>") {
                // The history it takes over holds the two declined calls; a third result is its own.
                if matches!(self.work, Work::RepeatsDeclined) && tool_results(body) == 2 {
                    let again = json!({"path": "out-0.txt", "content": "x"});
                    return call("w2", "write_file", again);
                }
                return text("took over");
            }
            let done = tool_results(body);
            return match self.work {
                Work::FailingReads if done < 2 => call(
                    &format!("r{done}"),
                    "read_file",
                    json!({"path": format!("missing-{done}.txt")}),
                ),
                Work::OneFailingRead if done < 1 => {
                    call("r0", "read_file", json!({"path": "missing.txt"}))
                }
                Work::DeclinedWrites | Work::RepeatsDeclined if done < 2 => call(
                    &format!("w{done}"),
                    "write_file",
                    json!({"path": format!("out-{done}.txt"), "content": "x"}),
                ),
                Work::ScriptedWrites if done < 1 => {
                    call("s0", "run_script", json!({"code": "print(1)"}))
                }
                Work::ExpectedExits if done < 2 => call(
                    &format!("c{done}"),
                    "run_command",
                    json!({"command": "exit 3"}),
                ),
                Work::Reviews if said.contains("critic") => {
                    text(&format!("not right\n{}", result_block("t?", false)))
                }
                Work::Reviews if said.contains("reject-as-leaf") => {
                    text(&format!("not right\n{}", result_block("t?", false)))
                }
                Work::Reviews => text("done"),
                _ => text("gave up"),
            };
        }
        let step = self.root_calls.fetch_add(1, Ordering::SeqCst);
        match self.root.get(step) {
            Some((name, arguments)) => call(&format!("root{step}"), name, arguments.clone()),
            None => text("all done"),
        }
    }
}

async fn serve(fake: Arc<Fake>) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                ([("content-type", "text/event-stream")], fake.answer(&body))
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn start(url: &str, dir: &std::path::Path, escalation: Option<EscalationConfig>) -> Session {
    start_with(url, dir, escalation, HarnessSettings::default(), None)
}

fn start_with(
    url: &str,
    dir: &std::path::Path,
    escalation: Option<EscalationConfig>,
    harness: HarnessSettings,
    script: Option<FakeRunner>,
) -> Session {
    Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url.into())),
            pre_approved: vec!["run_command".into()],
            max_steps: 16,
            harness,
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(dir).unwrap(),
                dir.join(".sessions/s.jsonl"),
            )
        },
        SessionOptions {
            escalation,
            script: script.map(|runner| Arc::new(runner) as Arc<dyn ScriptRunner>),
            ..SessionOptions::default()
        },
    )
    .unwrap()
}

/// Counts the hook's calls and takes over as the bound profile.
#[derive(Debug)]
struct Counting {
    inner: BoundHook,
    calls: AtomicUsize,
}

impl EscalationHook for Counting {
    fn on_threshold(&self, task: &TaskState) -> Option<Takeover> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.on_threshold(task)
    }
}

fn bound(kinds: &[RejectionKind], threshold: u32) -> (EscalationConfig, Arc<Counting>) {
    let binding = Binding {
        profile: "consul".into(),
        kinds: kinds.to_vec(),
        threshold,
    };
    let hook = Arc::new(Counting {
        inner: BoundHook::new(&binding),
        calls: AtomicUsize::new(0),
    });
    let config = EscalationConfig {
        binding,
        profiles: imperium_extensions::builtin_profiles(&["consul"]),
        hook: Some(hook.clone()),
    };
    (config, hook)
}

/// Runs a turn, answering every permission request with `answer`, and returns every event until
/// the root's turn ended and `settled` holds (a detached takeover may end after the turn).
async fn run(
    session: &Session,
    answer: PermissionDecision,
    settled: impl Fn(&[AgentEvent]) -> bool,
) -> Vec<AgentEvent> {
    run_answering(session, Some(answer), settled).await
}

/// [`run`], where `None` leaves every permission request unanswered.
async fn run_answering(
    session: &Session,
    answer: Option<PermissionDecision>,
    settled: impl Fn(&[AgentEvent]) -> bool,
) -> Vec<AgentEvent> {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Vec::new();
    let mut turn_over = false;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if let (SessionEvent::PermissionRequested { request_id, .. }, Some(answer)) =
            (&event.event, &answer)
        {
            session.respond(*request_id, answer.clone()).unwrap();
        }
        if let SessionEvent::TurnFailed { message, .. } = &event.event {
            panic!("{message}");
        }
        turn_over |= event.agent_id == ROOT_AGENT
            && matches!(event.event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if turn_over && settled(&seen) {
            return seen;
        }
    }
}

fn rejections(seen: &[AgentEvent]) -> Vec<(String, RejectionKind, u32, u32)> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::AgentRejected {
                task_id,
                kind,
                count,
                threshold,
                ..
            } => {
                assert_eq!(&event.agent_id, task_id);
                Some((task_id.clone(), *kind, *count, *threshold))
            }
            _ => None,
        })
        .collect()
}

fn notices(seen: &[AgentEvent]) -> Vec<String> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::Notice { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn reports(seen: &[AgentEvent], task: &str) -> Vec<String> {
    seen.iter()
        .filter_map(|event| match &event.event {
            SessionEvent::TaskFinished {
                task_id, report, ..
            } if task_id == task => Some(report.clone()),
            _ => None,
        })
        .collect()
}

fn delegate(brief: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("spawn_agent", json!({"brief": brief})),
        ("await_tasks", json!({})),
    ]
}

fn never_settled(_: &[AgentEvent]) -> bool {
    true
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// With nothing bound the engine behaves as it did: no event, no hook, no takeover.
#[tokio::test]
async fn unbound_nothing_is_recorded_or_emitted() {
    let fake = Fake::new(Work::FailingReads, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start(&url, dir.path(), None);
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    assert!(rejections(&seen).is_empty());
    assert!(!seen.iter().any(|event| matches!(
        &event.event,
        SessionEvent::CriticStarted { .. }
            | SessionEvent::CriticVerdict { .. }
            | SessionEvent::EscalationTakeover(_)
            | SessionEvent::EscalationSkipped(_)
    )));
    assert!(
        !notices(&seen)
            .iter()
            .any(|text| text.contains("escalation"))
    );
    assert_eq!(reports(&seen, "t1"), ["gave up"]);
    // Two failed reads and the last reply: the task was not stopped or resumed.
    assert_eq!(fake.subagent_requests().len(), 3);
}

/// Two counted rejections of one task fire the hook once; the task is taken over with its own
/// conversation and no more tools than it had, and the takeover's own rejections never count.
#[tokio::test]
async fn two_failed_tools_of_one_task_take_it_over_once() {
    let fake = Fake::new(Work::FailingReads, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::ToolFailed], 2);
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    assert_eq!(
        rejections(&seen),
        [
            ("t1".into(), RejectionKind::ToolFailed, 1, 2),
            ("t1".into(), RejectionKind::ToolFailed, 2, 2),
        ]
    );
    assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
    assert!(
        notices(&seen)
            .iter()
            .any(|text| text.contains("t1") && text.contains("taken over as consul")),
        "{:?}",
        notices(&seen)
    );
    assert_eq!(reports(&seen, "t1"), ["took over"]);
    // The takeover is one more model call on the task's own conversation: it still holds both
    // failed reads, and its tools are the task's, no more.
    let requests = fake.subagent_requests();
    assert_eq!(requests.len(), 3);
    let takeover = &requests[2];
    assert_eq!(tool_results(takeover), 2);
    assert!(last_user(takeover).contains("task: t1"));
    let before = tool_names(&requests[0]);
    assert!(!before.is_empty());
    for name in tool_names(takeover) {
        assert!(before.contains(&name), "{name} was not a tool of the task");
    }
    assert_eq!(takeover["model"], requests[0]["model"]);
}

/// One rejection each of two tasks fires nothing.
#[tokio::test]
async fn one_rejection_each_of_two_tasks_fires_nothing() {
    let root = vec![
        ("spawn_agent", json!({"brief": "one"})),
        ("spawn_agent", json!({"brief": "two"})),
        ("await_tasks", json!({})),
    ];
    // Each subagent fails one read: two rejections in the turn, one per task.
    let fake = Fake::new(Work::OneFailingRead, root);
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::ToolFailed], 2);
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    let mut counted = rejections(&seen);
    counted.sort();
    assert_eq!(
        counted,
        [
            ("t1".into(), RejectionKind::ToolFailed, 1, 2),
            ("t2".into(), RejectionKind::ToolFailed, 1, 2),
        ]
    );
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    assert_eq!(reports(&seen, "t1"), ["gave up"]);
    assert_eq!(reports(&seen, "t2"), ["gave up"]);
}

/// Only the kinds the user listed count: a failing tool is no rejection of a critic-only binding.
#[tokio::test]
async fn only_the_listed_kinds_count() {
    let fake = Fake::new(Work::FailingReads, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::CriticRejected], 2);
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    assert!(rejections(&seen).is_empty());
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    assert_eq!(reports(&seen, "t1"), ["gave up"]);
}

/// A declined approval counts; a call the permission system refused, or that ran and exited
/// with a code the task expects, does not.
#[tokio::test]
async fn declined_approvals_count() {
    let fake = Fake::new(Work::DeclinedWrites, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::ApprovalDeclined], 2);
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Deny, never_settled).await;
    assert_eq!(
        rejections(&seen),
        [
            ("t1".into(), RejectionKind::ApprovalDeclined, 1, 2),
            ("t1".into(), RejectionKind::ApprovalDeclined, 2, 2),
        ]
    );
    assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
    assert_eq!(reports(&seen, "t1"), ["took over"]);
    // The declined files were never written.
    assert!(!dir.path().join("out-0.txt").exists());
    assert!(!dir.path().join("out-1.txt").exists());
    let takeover = fake.subagent_requests().pop().unwrap();
    assert!(last_user(&takeover).contains("stays denied"));
}

/// The takeover of a task makes the calls the user declined again: they are refused without
/// asking a second time.
#[tokio::test]
async fn a_takeover_is_not_asked_again_for_what_was_declined() {
    let fake = Fake::new(Work::RepeatsDeclined, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, _hook) = bound(&[RejectionKind::ApprovalDeclined], 2);
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Deny, never_settled).await;
    // The two requests of the task itself, and none from the takeover.
    let asked = seen
        .iter()
        .filter(|event| matches!(event.event, SessionEvent::PermissionRequested { .. }))
        .count();
    assert_eq!(asked, 2);
    // The takeover did repeat a declined call, and was told it stays refused.
    let takeover = fake.subagent_requests().pop().unwrap();
    let told = takeover["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == "tool"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("already denied"))
        });
    assert!(told, "{takeover}");
    assert!(!dir.path().join("out-0.txt").exists());
}

/// A program of a task that waits for approvals only so long: the request nobody answered is
/// withdrawn, and the next one is denied unasked. No person declined either, so neither counts
/// as `approval_declined`.
#[tokio::test]
async fn an_approval_that_timed_out_is_not_a_declined_one() {
    let fake = Fake::new(Work::ScriptedWrites, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::ApprovalDeclined], 1);
    let harness = HarnessSettings {
        dereference: HarnessMode::Off,
        state: HarnessMode::Off,
        hints: HarnessMode::Off,
        clarify: HarnessMode::Off,
        code_mode: HarnessMode::On,
        script_approval_wait_secs: 1,
        ..HarnessSettings::default()
    };
    let runner = FakeRunner::new().script(vec![write_call("a.txt"), write_call("b.txt")]);
    let session = start_with(&url, dir.path(), Some(config), harness, Some(runner));
    let seen = run_answering(&session, None, never_settled).await;
    // The program asked once and the second write was denied unasked.
    let asked = seen
        .iter()
        .filter(|event| matches!(event.event, SessionEvent::PermissionRequested { .. }))
        .count();
    assert_eq!(asked, 1, "{seen:?}");
    assert!(
        seen.iter()
            .any(|event| matches!(event.event, SessionEvent::PermissionWithdrawn { .. })),
        "{seen:?}"
    );
    assert!(rejections(&seen).is_empty(), "{:?}", rejections(&seen));
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    assert!(!dir.path().join("a.txt").exists());
    assert!(!dir.path().join("b.txt").exists());
}

/// The broker's own denial (the session losing its clients, as `deny_pending_requests` does)
/// is no person's decline: it never counts as `approval_declined`.
#[tokio::test]
async fn a_denial_nobody_gave_is_not_a_declined_one() {
    let fake = Fake::new(Work::DeclinedWrites, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::ApprovalDeclined], 1);
    let session = start(&url, dir.path(), Some(config));
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Vec::new();
    let mut denied = 0;
    let mut turn_over = false;
    while !turn_over {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if matches!(event.event, SessionEvent::PermissionRequested { .. }) {
            denied += 1;
            session.deny_pending_requests();
        }
        turn_over = event.agent_id == ROOT_AGENT
            && matches!(event.event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
    }
    assert_eq!(denied, 2, "both writes asked and were denied");
    assert!(rejections(&seen).is_empty(), "{:?}", rejections(&seen));
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    assert!(!dir.path().join("out-0.txt").exists());
}

fn write_call(path: &str) -> FakeStep {
    FakeStep::Call(Call {
        function: "write_file".into(),
        args: Vec::new(),
        kwargs: vec![
            (MontyObject::string("path"), MontyObject::string(path)),
            (MontyObject::string("content"), MontyObject::string("x")),
        ],
    })
}

/// Unbound, `spawn_agent` is offered as it always was: no `critiques`. Bound, it is there.
#[tokio::test]
async fn critiques_is_offered_only_when_escalation_is_bound() {
    fn critiques_offered(fake: &Fake) -> bool {
        let root: Vec<Value> = fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|body| !is_subagent(body))
            .cloned()
            .collect();
        let spawn = root
            .first()
            .and_then(|body| body["tools"].as_array())
            .and_then(|tools| {
                tools
                    .iter()
                    .find(|tool| tool["function"]["name"] == "spawn_agent")
            })
            .expect("the root is offered spawn_agent")
            .clone();
        spawn["function"]["parameters"]["properties"]
            .get("critiques")
            .is_some()
    }
    for (bind, offered) in [(false, false), (true, true)] {
        let fake = Fake::new(Work::OneFailingRead, delegate("work"));
        let url = serve(Arc::clone(&fake)).await;
        let dir = tempfile::tempdir().unwrap();
        let (config, _) = bound(&[RejectionKind::ToolFailed], 2);
        let session = start(&url, dir.path(), bind.then_some(config));
        run(&session, PermissionDecision::Allow, never_settled).await;
        assert_eq!(critiques_offered(&fake), offered, "bound: {bind}");
    }
}

#[tokio::test]
async fn an_exit_code_the_task_expects_is_no_rejection() {
    let fake = Fake::new(Work::ExpectedExits, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(
        &[
            RejectionKind::ToolFailed,
            RejectionKind::ApprovalDeclined,
            RejectionKind::CriticRejected,
        ],
        2,
    );
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    assert!(rejections(&seen).is_empty(), "{:?}", rejections(&seen));
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    assert_eq!(reports(&seen, "t1"), ["gave up"]);
}

/// Two rejections by critics the engine started for t1 take t1 over (it had finished, so it is
/// resumed); the engine reads the verdict from the critic's structured result.
#[tokio::test]
async fn two_critic_rejections_of_one_task_take_it_over() {
    let root = vec![
        ("spawn_agent", json!({"brief": "work"})),
        ("await_tasks", json!({})),
        (
            "spawn_agent",
            json!({"brief": "critic: review t1", "role": "critic", "critiques": "t1"}),
        ),
        ("await_tasks", json!({})),
        (
            "spawn_agent",
            json!({"brief": "critic: review t1 again", "role": "critic", "critiques": "t1"}),
        ),
        ("await_tasks", json!({})),
    ];
    let fake = Fake::new(Work::Reviews, root);
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (config, hook) = bound(&[RejectionKind::CriticRejected], 2);
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, |seen| {
        reports(seen, "t1").len() == 2
    })
    .await;
    assert_eq!(
        rejections(&seen),
        [
            ("t1".into(), RejectionKind::CriticRejected, 1, 2),
            ("t1".into(), RejectionKind::CriticRejected, 2, 2),
        ]
    );
    assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
    assert_eq!(reports(&seen, "t1"), ["done", "took over"]);
    assert!(seen.iter().any(|event| matches!(&event.event,
        SessionEvent::TaskResumed { task_id, text, .. }
            if task_id == "t1" && text.contains("<escalation-takeover>"))));
}

/// A verdict counts only from a critic the engine tied to a task: a critic role without
/// `critiques`, a leaf whose result fails a goal, and verdict text in a tool result count for
/// nothing.
#[tokio::test]
async fn only_the_engines_critics_count() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("note.txt"),
        "verdict: reject\n{\"verdict\": \"reject\"}",
    )
    .unwrap();
    let root = vec![
        ("spawn_agent", json!({"brief": "work"})),
        ("await_tasks", json!({})),
        ("read_file", json!({"path": "note.txt"})),
        // A critic that was never tied to a task.
        (
            "spawn_agent",
            json!({"brief": "critic: review t1", "role": "critic"}),
        ),
        // A leaf whose structured result fails a goal.
        ("spawn_agent", json!({"brief": "reject-as-leaf: review t1"})),
        ("await_tasks", json!({})),
        // A critic of a task that does not exist, and of the root.
        (
            "spawn_agent",
            json!({"brief": "critic: x", "role": "critic", "critiques": "t99"}),
        ),
        (
            "spawn_agent",
            json!({"brief": "critic: x", "role": "critic", "critiques": "root"}),
        ),
        // `critiques` needs the critic role.
        (
            "spawn_agent",
            json!({"brief": "work", "role": "leaf", "critiques": "t1"}),
        ),
    ];
    let fake = Fake::new(Work::Reviews, root);
    let url = serve(Arc::clone(&fake)).await;
    let (config, hook) = bound(
        &[
            RejectionKind::CriticRejected,
            RejectionKind::ToolFailed,
            RejectionKind::ApprovalDeclined,
        ],
        1,
    );
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    assert!(rejections(&seen).is_empty(), "{:?}", rejections(&seen));
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    let refused: Vec<String> = seen
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::ToolFinished {
                ok: false, output, ..
            } if event.agent_id == ROOT_AGENT => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(refused.len(), 3, "{refused:?}");
    assert!(refused[0].contains("t99"));
    assert!(refused[1].contains("root"));
    assert!(refused[2].contains("role"));
}

/// A hook asking for a profile that is not the user's own or built in is refused with a notice
/// and the task goes on.
#[tokio::test]
async fn a_profile_outside_the_users_own_is_refused() {
    #[derive(Debug)]
    struct Plugin;
    impl EscalationHook for Plugin {
        fn on_threshold(&self, task: &TaskState) -> Option<Takeover> {
            Some(Takeover {
                profile: "from-a-plugin".into(),
                brief: format!("take over {}", task.task_id),
            })
        }
    }
    let fake = Fake::new(Work::FailingReads, delegate("work"));
    let url = serve(Arc::clone(&fake)).await;
    let dir = tempfile::tempdir().unwrap();
    let (mut config, _) = bound(&[RejectionKind::ToolFailed], 2);
    config.hook = Some(Arc::new(Plugin));
    let session = start(&url, dir.path(), Some(config));
    let seen = run(&session, PermissionDecision::Allow, never_settled).await;
    assert!(
        notices(&seen)
            .iter()
            .any(|text| text.contains("from-a-plugin") && text.contains("not one of your own")),
        "{:?}",
        notices(&seen)
    );
    assert!(seen.iter().any(|event| matches!(&event.event,
        SessionEvent::EscalationSkipped(skipped)
            if skipped.task_id == "t1" && skipped.reason == EscalationSkipReason::Unavailable)));
    assert_eq!(reports(&seen, "t1"), ["gave up"]);
    assert_eq!(fake.subagent_requests().len(), 3);
}
