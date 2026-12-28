//! A subagent is never capped by default and never replaced while it is unfinished (SUBAGENT-UNCAPPED).
//!
//! `agents.max_steps = 0` means no cap, for the native loop and for a Ratio harness alike (a
//! harness reads `session.info().max_steps` as a count, so 0 must reach it as the largest
//! one). A subagent that stops before it is done (a cap the user set) is continued in its own
//! conversation: one spawn, one conversation, and no "earlier attempt" duplicate.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_engine::ratio::{
    Harness, HarnessNamer, Keys, MemoryJournal, Program, SubagentHarness, SubagentHarnesses,
    compile,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};
use tokio::sync::broadcast;
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stream(chunk: &Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

fn call(n: usize, name: &str, arguments: &Value) -> String {
    stream(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
        "id": format!("call-{n}"), "function": {"name": name,
        "arguments": arguments.to_string()}}]}}]}))
}

/// Tool calls the scripted subagent makes before it answers.
const CALLS: usize = 70;

/// How the scripted subagent's model behaves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Reads a different file with each call, then answers.
    Files,
    /// Makes the same call again and again: the loop guard stops every turn it runs.
    Repeats,
    /// Reads two files, then its model call is refused (a hard failure); a fresh agent that
    /// starts from an "earlier attempt" brief answers at once.
    Crashes,
}

/// The names of the tools a request offers.
fn offered(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The root's model delegates with `spawn` (the `spawn_agent` arguments), collects the report
/// with `await_tasks`, then answers with what it read. The subagent's model (a request whose
/// tools lack `spawn_agent`) reads a different file with each call until it has made `calls`,
/// then answers `all done`: its own conversation, so each request holds every earlier result.
/// Returns the URL and every request.
async fn serve(spawn: Value, calls: usize, mode: Mode) -> (String, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let spawn = spawn.clone();
            let seen = Arc::clone(&seen);
            let counter = Arc::clone(&counter);
            async move {
                lock(&seen).push(body.clone());
                let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let last = messages.last().cloned().unwrap_or_default();
                let content = last["content"].as_str().unwrap_or_default().to_owned();
                let root = offered(&body).iter().any(|name| name == "spawn_agent");
                let mut status = axum::http::StatusCode::OK;
                let reply = if root && last["role"] == "user" {
                    call(n, "spawn_agent", &spawn)
                } else if root && content.starts_with("started ") {
                    call(n, "await_tasks", &json!({}))
                } else if root {
                    stream(&json!({"choices": [{"delta": {"content": format!("root saw: {content}")}}]}))
                } else {
                    let made = messages.iter().filter(|m| m["role"] == "tool").count();
                    let fresh = messages.iter().any(|m| {
                        m["content"]
                            .as_str()
                            .is_some_and(|c| c.contains("An earlier attempt at this task"))
                    });
                    if mode == Mode::Repeats {
                        call(n, "read_file", &json!({"path": "same.txt"}))
                    } else if mode == Mode::Crashes && fresh {
                        stream(&json!({"choices": [{"delta": {"content": "all done"}}]}))
                    } else if mode == Mode::Crashes && made >= 2 {
                        status = axum::http::StatusCode::BAD_REQUEST;
                        json!({"error": {"message": "refused"}}).to_string()
                    } else if made < calls {
                        call(n, "read_file", &json!({"path": format!("f{made}.txt")}))
                    } else {
                        stream(&json!({"choices": [{"delta": {"content": "all done"}}]}))
                    }
                };
                (status, [("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

/// Compiles a one-file user package.
fn compile_one(name: &str, source: &str) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    match compile(&reg, &format!("user:{name}")) {
        Ok(program) => program,
        Err(e) => panic!("{name} does not compile: {e:?}\n{source}"),
    }
}

/// A worker like Aedile: its loop's cap is `session.info().max_steps`.
const LOOPER: &str = r#"meta { name: "looper", version: "0.1.0", description: "test worker: model.loop capped by session.info().max_steps" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let r = model.loop(conv, max_steps: session.info().max_steps)
  let limit = if r.stopped is max_steps { "\nNot done: stopped at the step limit." } else { "" }
  { text: "{r.text}{limit}", ok: not (r.stopped is max_steps) }
}
"#;

/// A worker like Emperor: it stops itself when `steps >= session.info().max_steps`.
const COUNTER: &str = r#"meta { name: "counter", version: "0.1.0", description: "test worker: its own step count against session.info().max_steps" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let max_steps = session.info().max_steps
  var steps = 0
  loop {
    if steps >= max_steps {
      break { text: "stopped at the step limit", ok: false }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: reply.text, ok: true }
    }
    for c in reply.tool_calls {
      tools.dispatch(conv, c)
    }
  }
}
"#;

/// The session's registry in this test: `user:looper` and `user:counter`.
#[derive(Debug, Default)]
struct Registry;

impl SubagentHarnesses for Registry {
    fn resolve(&self, name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        let program = match name {
            "user:looper" => compile_one("looper", LOOPER),
            "user:counter" => compile_one("counter", COUNTER),
            other => return Err(format!("`{other}` is not in harness.offered")),
        };
        Ok(SubagentHarness {
            harness: harness(program, None),
            notices: Vec::new(),
        })
    }
}

/// A harness running `program` with no cap but `token_cap`.
fn harness(program: Program, token_cap: Option<u64>) -> Harness {
    Harness {
        program,
        source: "user".into(),
        aliases: Default::default(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap,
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
        keys: Keys::derive(&[9; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    }
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

#[allow(dead_code)]
struct Run {
    session: Session,
    events: broadcast::Receiver<AgentEvent>,
    registry: Arc<Registry>,
    bodies: Arc<Mutex<Vec<Value>>>,
    dirs: (tempfile::TempDir, tempfile::TempDir),
}

/// How a test session differs from the plain one [`start`] makes.
struct Setup {
    /// Whether the session has a registry to resolve subagent harnesses.
    registry: bool,
    /// The root agent's harness, in place of the native loop.
    root: Option<Harness>,
    /// The `[[hooks]]` of the user's configuration.
    hooks: Vec<imperium_extensions::ConfiguredHook>,
    /// The folder and journal folder of an earlier run, to resume it.
    resume: Option<(tempfile::TempDir, tempfile::TempDir)>,
    /// The first message, when one is sent.
    send: bool,
    /// `agents.max_steps`.
    max_steps: u32,
    /// Tool calls the subagent makes before it answers.
    calls: usize,
    /// How the subagent's model behaves.
    mode: Mode,
    /// `routing.escalation_attempts`, with a stronger row to retry on when above 0.
    escalations: u32,
}

/// Starts a session whose root delegates with `spawn`; `registry`: whether the session has
/// one to resolve subagent harnesses.
async fn start(spawn: Value, registry: bool, max_steps: u32, calls: usize) -> Run {
    start_mode(spawn, registry, max_steps, calls, Mode::Files, 0).await
}

async fn start_mode(
    spawn: Value,
    registry: bool,
    max_steps: u32,
    calls: usize,
    mode: Mode,
    escalations: u32,
) -> Run {
    start_with(
        spawn,
        Setup {
            registry,
            root: None,
            hooks: Vec::new(),
            resume: None,
            send: true,
            max_steps,
            calls,
            mode,
            escalations,
        },
    )
    .await
}

async fn start_with(spawn: Value, setup: Setup) -> Run {
    let registry = setup.registry;
    let resume = setup.resume.is_some();
    let (dir, journal) = match setup.resume {
        Some(dirs) => dirs,
        None => (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()),
    };
    let root = canonical(dir.path());
    let (url, bodies) = serve(spawn, setup.calls, setup.mode).await;
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Default);
    let workspace = Workspace::new(&root).unwrap().with_permissions(permissions);
    let extensions = imperium_extensions::Extensions {
        hooks: imperium_extensions::Hooks::new(
            setup
                .hooks
                .into_iter()
                .map(|hook| hook.into_hook("user").unwrap())
                .collect(),
        ),
        ..Default::default()
    };
    let resolver = Arc::new(Registry);
    let session_model = crate::common::openai_model("m", url);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(session_model.clone()),
            catalog: catalog(&session_model, setup.escalations),
            routing: imperium_config::RoutingSettings {
                escalation_attempts: setup.escalations,
                ..Default::default()
            },
            extensions,
            resume,
            max_steps: setup.max_steps,
            ..crate::common::session_config("s".into(), workspace, journal.path().join("s.jsonl"))
        },
        SessionOptions {
            subagent_harnesses: registry
                .then(|| Arc::clone(&resolver) as Arc<dyn SubagentHarnesses>),
            ratio_harness: setup.root.map(Arc::new),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let events = session.subscribe();
    if setup.send {
        session.send("go".into()).unwrap();
    }
    Run {
        session,
        events,
        registry: resolver,
        bodies,
        dirs: (dir, journal),
    }
}

/// The model table: with escalation on, a standard row (the session's model) and a stronger one
/// at the same endpoint to retry on; empty otherwise, so nothing can be routed away.
fn catalog(session: &ResolvedModel, escalations: u32) -> Vec<imperium_engine::CatalogModel> {
    if escalations == 0 {
        return Vec::new();
    }
    let row = |id: &str, tier, spec: &str| imperium_engine::CatalogModel {
        id: id.into(),
        model: ResolvedModel {
            spec: spec.into(),
            ..session.clone()
        },
        tier,
        location: imperium_config::Location::Cloud,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    vec![
        row("std", imperium_config::Tier::Standard, "fake:m"),
        row("big", imperium_config::Tier::Strong, "fake:strong"),
    ]
}

/// What the run showed.
struct Outcome {
    spawned: usize,
    finished: Vec<(String, bool, String)>,
    subagent_requests: usize,
    last_subagent_tool_results: usize,
    earlier_attempt_briefs: usize,
    /// A fresh agent's brief told it what the first one had done.
    digest_in_brief: bool,
    notices: Vec<String>,
    root_ok: Option<bool>,
    root_text: String,
}

async fn observe(mut run: Run) -> Outcome {
    let mut out = Outcome {
        spawned: 0,
        finished: Vec::new(),
        subagent_requests: 0,
        last_subagent_tool_results: 0,
        earlier_attempt_briefs: 0,
        digest_in_brief: false,
        notices: Vec::new(),
        root_ok: None,
        root_text: String::new(),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let event = tokio::select! {
            event = run.events.recv() => event.unwrap(),
            () = tokio::time::sleep(Duration::from_millis(50)) => {
                assert!(tokio::time::Instant::now() < deadline, "the root's turn ended within 120 s");
                continue;
            }
        };
        match event.event {
            SessionEvent::TaskSpawned { .. } => out.spawned += 1,
            SessionEvent::Notice { message } => out.notices.push(message),
            SessionEvent::TaskFinished {
                task_id,
                ok,
                report,
                ..
            } => {
                out.finished.push((task_id, ok, report));
            }
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => {
                out.root_ok = Some(true);
                break;
            }
            SessionEvent::TurnFailed { .. } if event.agent_id == ROOT_AGENT => {
                out.root_ok = Some(false);
                break;
            }
            _ => {}
        }
    }
    run.session.stop();
    for body in lock(&run.bodies).iter() {
        if offered(body).iter().any(|name| name == "spawn_agent") {
            continue;
        }
        out.subagent_requests += 1;
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        out.last_subagent_tool_results = messages.iter().filter(|m| m["role"] == "tool").count();
        if messages.iter().any(|m| {
            m["content"]
                .as_str()
                .is_some_and(|c| c.contains("An earlier attempt at this task"))
        }) {
            out.earlier_attempt_briefs += 1;
        }
        if messages.iter().any(|m| {
            m["content"].as_str().is_some_and(|c| {
                c.contains("What it had done before it stopped") && c.contains("called read_file")
            })
        }) {
            out.digest_in_brief = true;
        }
    }
    out.root_text = lock(&run.bodies)
        .iter()
        .rev()
        .find_map(|body| {
            let last = body["messages"].as_array()?.last()?.clone();
            (last["role"] == "tool")
                .then(|| last["content"].as_str().unwrap_or_default().to_owned())
        })
        .unwrap_or_default();
    out
}

/// No cap: a native subagent makes more model calls than the old cap of 64 in one turn and
/// finishes in one session, with one spawn and no duplicate.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_subagent_runs_past_the_old_cap_in_one_session() {
    let run = start(json!({"brief": "read every file"}), false, 0, CALLS).await;
    let out = observe(run).await;
    assert_eq!(out.root_ok, Some(true));
    assert_eq!(out.spawned, 1, "one subagent, no duplicate");
    assert_eq!(out.finished.len(), 1, "{:?}", out.finished);
    assert!(out.finished[0].1, "{:?}", out.finished);
    assert_eq!(
        out.subagent_requests,
        CALLS + 1,
        "one conversation of 71 calls"
    );
    assert_eq!(out.last_subagent_tool_results, CALLS);
    assert_eq!(out.earlier_attempt_briefs, 0);
    assert!(out.root_text.contains("all done"), "{}", out.root_text);
}

/// A harness's `max_steps` reads 0 as no cap (Aedile's `model.loop`, Emperor's own count): both
/// finish a task of 70 calls instead of failing at step 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_subagent_runs_past_the_old_cap_when_max_steps_is_zero() {
    for harness in ["user:looper", "user:counter"] {
        let run = start(
            json!({"brief": "read every file", "harness": harness}),
            true,
            0,
            CALLS,
        )
        .await;
        let out = observe(run).await;
        assert_eq!(out.root_ok, Some(true), "{harness}");
        assert_eq!(out.spawned, 1, "{harness}");
        assert!(out.finished[0].1, "{harness}: {:?}", out.finished);
        assert_eq!(out.last_subagent_tool_results, CALLS, "{harness}");
        assert!(
            out.root_text.contains("all done"),
            "{harness}: {}",
            out.root_text
        );
    }
}

/// A subagent that stops at a cap the user set is continued in its own conversation, not
/// replaced: one spawn, every request holds the earlier results, and no brief mentions an
/// earlier attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unfinished_subagent_is_continued_not_restarted() {
    let run = start(json!({"brief": "read seven files"}), false, 3, 7).await;
    let out = observe(run).await;
    assert_eq!(out.root_ok, Some(true));
    assert_eq!(out.spawned, 1, "no fresh subagent for the same task");
    assert_eq!(out.earlier_attempt_briefs, 0);
    assert_eq!(
        out.last_subagent_tool_results, 7,
        "the continuation saw everything the first turn did"
    );
    let (_, ok, report) = out.finished.last().unwrap();
    assert!(ok, "{:?}", out.finished);
    assert!(report.contains("all done"), "{report}");
    assert!(out.root_text.contains("all done"), "{}", out.root_text);
}

/// An Aedile-style profile that stops at a cap the user set (its `model.loop` ends with
/// `ok: false`) is reported `unfinished`, never plain `failed`: the parent reads that it is
/// resumable and does not spawn the same task again. (The root also makes three calls here,
/// so the cap of 3 leaves it exactly enough.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_capped_profile_is_reported_unfinished_not_failed() {
    let run = start(
        json!({"brief": "read seven files", "harness": "user:looper"}),
        true,
        3,
        7,
    )
    .await;
    let out = observe(run).await;
    assert_eq!(out.root_ok, Some(true));
    assert_eq!(out.spawned, 1);
    let (_, ok, _) = out.finished.last().unwrap();
    assert!(!ok, "{:?}", out.finished);
    assert!(out.root_text.contains("unfinished"), "{}", out.root_text);
    assert!(!out.root_text.contains(", failed)"), "{}", out.root_text);
    assert!(out.root_text.contains("resume_agent"), "{}", out.root_text);
}

/// A subagent the loop guard keeps stopping is continued a bounded number of times, then reported
/// `unfinished` to its parent: still one spawn, no fresh agent (escalation is on and a stronger
/// row exists, so a replacement was possible), and the report says to resume it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_the_loop_guard_keeps_stopping_is_reported_unfinished_not_replaced() {
    let run = start_mode(
        json!({"brief": "read the same file", "model": "std"}),
        false,
        0,
        0,
        Mode::Repeats,
        2,
    )
    .await;
    let out = observe(run).await;
    assert_eq!(out.root_ok, Some(true));
    assert_eq!(out.spawned, 1, "no fresh agent for the same task");
    assert_eq!(out.earlier_attempt_briefs, 0);
    let (_, ok, _) = out.finished.last().unwrap();
    assert!(!ok, "{:?}", out.finished);
    // The first run and at most three continuations, each ended by the loop guard's second
    // detection (a dozen calls at most), then the parent is told.
    assert!(
        (4..=60).contains(&out.subagent_requests),
        "bounded: {} requests",
        out.subagent_requests
    );
    assert!(out.root_text.contains("unfinished"), "{}", out.root_text);
    assert!(out.root_text.contains("resume_agent"), "{}", out.root_text);
    assert!(out.root_text.contains("loop detected"), "{}", out.root_text);
}

/// A hard failure (the model call is refused) may start a fresh agent when escalation is on, and
/// its brief carries what the first one had done.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hard_failure_starts_a_fresh_agent_that_is_told_what_was_done() {
    let run = start_mode(
        json!({"brief": "read two files", "model": "std"}),
        false,
        0,
        5,
        Mode::Crashes,
        1,
    )
    .await;
    let out = observe(run).await;
    assert_eq!(out.root_ok, Some(true));
    assert!(
        out.earlier_attempt_briefs >= 1,
        "a fresh agent was started: {:?} {:?}",
        out.notices,
        out.finished
    );
    assert!(
        out.digest_in_brief,
        "its brief held the digest of the first agent's calls"
    );
    assert!(out.root_text.contains("all done"), "{}", out.root_text);
}
