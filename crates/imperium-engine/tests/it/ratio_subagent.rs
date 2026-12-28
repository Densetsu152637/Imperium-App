//! RatioHost stage 6: a subagent's task handed to a Ratio harness instead of the native loop.
//! The session's native root delegates with `spawn_agent` (its `harness`, or an agent file's),
//! the harness's `@task` entry runs with the brief, and its `Report` comes back to the root
//! through `await_tasks`. A running harness subagent can be cancelled, and a harness the
//! session's registry refuses starts nothing.
//!
//! The packages here are scripted (no model call, or one that never answers), so the path is
//! the one a worker such as Aedile takes once Ratio's `model.loop` is pinned.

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
use imperium_engine::{Session, SessionConfig, SessionOptions};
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

/// The marker of a brief whose subagent's model call is never answered.
const HANG: &str = "HANG";

/// The root's model: it delegates with `spawn` (the `spawn_agent` arguments), collects the
/// report with `await_tasks`, then answers with what `await_tasks` gave it. A subagent's
/// request for a brief marked [`HANG`] is never answered. Returns the URL and every request.
async fn serve(spawn: Value) -> (String, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let spawn = spawn.clone();
            let seen = Arc::clone(&seen);
            let calls = Arc::clone(&calls);
            async move {
                lock(&seen).push(body.clone());
                let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let last = body["messages"]
                    .as_array()
                    .and_then(|m| m.last())
                    .cloned()
                    .unwrap_or_default();
                let content = last["content"].as_str().unwrap_or_default().to_owned();
                let reply = if last["role"] == "user" && content.contains(HANG) {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    String::new()
                } else if last["role"] == "user" {
                    call(n, "spawn_agent", &spawn)
                } else if content.starts_with("started ") {
                    call(n, "await_tasks", &json!({}))
                } else {
                    stream(&json!({"choices": [{"delta": {"content": format!("root saw: {content}")}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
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

/// A worker whose `@task` entry reports the brief, the agent file it runs as and whether its
/// frame holds `write_file`, without a model call.
const WORKER: &str = r#"meta { name: "worker", version: "0.1.0", description: "RatioHost test worker: reports its task" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let profile = if let p = task.profile { p.name } else { "none" }
  let write = if tools.has("write_file") { "may write" } else { "may not write" }
  { text: "worker report for [{task.brief}] as {profile}; it {write}", ok: true }
}
"#;

/// A worker whose one model call is never answered.
const WAITER: &str = r#"meta { name: "waiter", version: "0.1.0", description: "RatioHost test worker: waits on its model" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let reply = model.chat(conv)
  { text: reply.text, ok: true }
}
"#;

/// A worker whose `@task` entry reports its frame's token cap and whether anyone attends it,
/// without a model call.
const LIMITS: &str = r#"meta { name: "limits", version: "0.1.0", description: "RatioHost test worker: reports its frame's cap" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let tokens = if let t = meta.limits().budget.tokens { "{t}" } else { "none" }
  let attended = if meta.frame().attended { "attended" } else { "unattended" }
  { text: "tokens {tokens}; {attended}", ok: true }
}
"#;

/// A session harness whose turn starts subagents from a child frame that is unattended and
/// capped at 400 tokens with a width of 2 (narrower than the session in its budget, attendance
/// and width only): it
/// starts `user:limits`, collects its report, starts it again and collects that, and replies
/// with what each `await_tasks` gave it.
const BOSS: &str = r#"meta { name: "boss", version: "0.1.0", description: "RatioHost test root: delegates from a narrowed frame" }

fn said(r: Result<Untrusted<ToolResult>>) -> Untrusted<Str> {
  match r {
    Ok { value } => value.text,
    Err { error } => "err: {text.show(error)}",
  }
}

harness framed() -> Untrusted<Str>
  with { attended: false, budget: { tokens: 400 }, limits: { width: 2 } }
{
  let a = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "report your limits", "harness": "user:limits"}"""))))
  let first = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  let b = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "report again", "harness": "user:limits"}"""))))
  let second = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  "{a} / first: {first} | {b} / second: {second}"
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  { text: framed(), status: ReplyStatus.done }
}
"#;

/// The session's registry in this test: `user:worker` and `user:waiter`, offered to models;
/// an agent file's `harness` names them too. Anything else is refused, and every request is
/// recorded.
#[derive(Debug, Default)]
struct Registry {
    asked: Mutex<Vec<(String, String)>>,
}

impl SubagentHarnesses for Registry {
    fn resolve(&self, name: &str, by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        let who = match by {
            HarnessNamer::Model => "model".to_owned(),
            HarnessNamer::AgentFile { origin, .. } => origin.to_owned(),
        };
        lock(&self.asked).push((name.to_owned(), who));
        let program = match name {
            "user:worker" => compile_one("worker", WORKER),
            "user:waiter" => compile_one("waiter", WAITER),
            "user:limits" => compile_one("limits", LIMITS),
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

/// An agent file (the user's own) that runs `harness` with only `read_file`.
fn reader(harness: &str) -> imperium_extensions::AgentDef {
    imperium_extensions::AgentDef {
        name: "reader".into(),
        description: "reads".into(),
        tools: Some(vec!["read_file".into()]),
        no_tools: false,
        model: None,
        tier: None,
        skills: Vec::new(),
        namespace: None,
        prompt: String::new(),
        harness: Some(format!("ratio:{harness}")),
        harness_settings: Default::default(),
        machine: None,
        origin: "user".into(),
        path: PathBuf::from("reader.md"),
    }
}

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
}

/// Starts a session whose root delegates with `spawn`; `registry`: whether the session has
/// one to resolve subagent harnesses.
async fn start(spawn: Value, registry: bool) -> Run {
    start_with(
        spawn,
        Setup {
            registry,
            root: None,
            hooks: Vec::new(),
            resume: None,
            send: true,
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
    let (url, bodies) = serve(spawn).await;
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Default);
    let workspace = Workspace::new(&root).unwrap().with_permissions(permissions);
    let mut extensions = imperium_extensions::Extensions::default();
    extensions.agents.push(reader("user:worker"));
    extensions.hooks = imperium_extensions::Hooks::new(
        setup
            .hooks
            .into_iter()
            .map(|hook| hook.into_hook("user").unwrap())
            .collect(),
    );
    let resolver = Arc::new(Registry::default());
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            extensions,
            resume,
            max_steps: 8,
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

/// What a run showed: each subagent's `TaskFinished` (its id, ok and report), the root's
/// `spawn_agent` result, how the root's turn ended, and each try to cancel the subagent.
#[derive(Debug, Default)]
struct Seen {
    finished: Vec<(String, bool, String)>,
    spawned: Option<String>,
    root_ok: Option<bool>,
    cancels: Vec<Result<(), String>>,
}

/// Follows the run until the root's turn ends. With `cancel`, the subagent it spawns is
/// cancelled once its harness turn waits on its model call.
async fn until_root_ends(run: &mut Run, cancel: bool) -> Seen {
    let mut seen = Seen::default();
    let mut target: Option<String> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let event = tokio::select! {
            event = run.events.recv() => event.unwrap(),
            () = tokio::time::sleep(Duration::from_millis(50)) => {
                assert!(tokio::time::Instant::now() < deadline, "the root's turn ended within 60 s");
                // Once its turn waits on its model, so the cancellation reaches the evaluation.
                let waiting = lock(&run.bodies).iter().any(|body| {
                    body["messages"].as_array().and_then(|m| m.last()).is_some_and(|m| {
                        m["role"] == "user" && m["content"].as_str().is_some_and(|c| c.contains(HANG))
                    })
                });
                if let Some(id) = target.clone().filter(|_| waiting) {
                    let result = run.session.cancel_agent(&id);
                    if result.is_ok() {
                        target = None;
                    }
                    seen.cancels.push(result);
                }
                continue;
            }
        };
        match event.event {
            SessionEvent::TaskSpawned { task_id, .. } if cancel => target = Some(task_id),
            SessionEvent::TaskFinished {
                task_id,
                ok,
                report,
                ..
            } => seen.finished.push((task_id, ok, report)),
            SessionEvent::ToolFinished { tool, output, .. }
                if event.agent_id == ROOT_AGENT && tool.as_deref() == Some("spawn_agent") =>
            {
                seen.spawned = Some(output);
            }
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => {
                seen.root_ok = Some(true);
                return seen;
            }
            SessionEvent::TurnFailed { .. } if event.agent_id == ROOT_AGENT => {
                seen.root_ok = Some(false);
                return seen;
            }
            _ => {}
        }
    }
}

/// The root's last request: what its model read after `await_tasks`.
fn last_root_text(bodies: &Mutex<Vec<Value>>) -> String {
    lock(bodies)
        .iter()
        .rev()
        .find_map(|body| {
            let last = body["messages"].as_array()?.last()?.clone();
            (last["role"] == "tool")
                .then(|| last["content"].as_str().unwrap_or_default().to_owned())
        })
        .unwrap_or_default()
}

/// The model names a harness: the subagent runs the package's `@task` entry with its brief,
/// inside the root's authority, and its report reaches the root through `await_tasks`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_runs_the_harness_the_model_names_and_reports_to_its_parent() {
    let mut run = start(
        json!({"brief": "count the files", "harness": "user:worker"}),
        true,
    )
    .await;
    let seen = until_root_ends(&mut run, false).await;
    run.session.stop();
    assert_eq!(seen.root_ok, Some(true));
    assert!(
        seen.spawned
            .as_deref()
            .is_some_and(|s| s.contains("it runs the Ratio harness user:worker")),
        "{seen:?}"
    );
    let (_, ok, report) = &seen.finished[0];
    assert!(ok, "{seen:?}");
    assert_eq!(
        report,
        "worker report for [count the files] as none; it may write"
    );
    assert!(
        last_root_text(&run.bodies).contains("worker report for [count the files]"),
        "the report reaches the parent"
    );
    assert_eq!(
        *lock(&run.registry.asked),
        vec![("user:worker".to_owned(), "model".to_owned())]
    );
    // The subagent's summary names the harness it runs.
    let agents = run.session.agents();
    let sub = agents.iter().find(|a| a.agent_id != ROOT_AGENT).unwrap();
    assert_eq!(sub.harness.as_deref(), Some("user:worker"));
}

/// An agent file names the harness: the subagent runs it as that file (`TaskInput.profile`),
/// with only the tools the file lists, so its frame holds no `write_file` its parent has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_files_harness_runs_as_that_agent_with_its_narrower_tools() {
    let mut run = start(json!({"brief": "read it", "agent": "reader"}), true).await;
    let seen = until_root_ends(&mut run, false).await;
    run.session.stop();
    let (_, ok, report) = &seen.finished[0];
    assert!(ok, "{seen:?}");
    assert_eq!(
        report,
        "worker report for [read it] as reader; it may not write"
    );
    assert_eq!(
        *lock(&run.registry.asked),
        vec![("user:worker".to_owned(), "user".to_owned())]
    );
}

/// A harness the registry refuses (unknown, not offered or untrusted) starts nothing: the
/// root's `spawn_agent` fails with the reason and no subagent runs. So does a harness given
/// with `single_call`, or beside an agent file that names its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_harness_starts_no_subagent() {
    for (spawn, why) in [
        (
            json!({"brief": "x", "harness": "user:elsewhere"}),
            "not in harness.offered",
        ),
        (
            json!({"brief": "x", "harness": "user:worker", "single_call": true}),
            "single_call",
        ),
        (
            json!({"brief": "x", "harness": "user:worker", "agent": "reader"}),
            "its file names the harness",
        ),
    ] {
        let mut run = start(spawn, true).await;
        let seen = until_root_ends(&mut run, false).await;
        run.session.stop();
        assert!(seen.finished.is_empty(), "{seen:?}");
        let refused = seen.spawned.unwrap_or_default();
        assert!(refused.contains(why), "{refused}");
    }
}

/// A session without a registry runs no harness for a subagent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_without_a_registry_refuses_a_subagent_harness() {
    let mut run = start(json!({"brief": "x", "harness": "user:worker"}), false).await;
    let seen = until_root_ends(&mut run, false).await;
    run.session.stop();
    assert!(seen.finished.is_empty(), "{seen:?}");
    let refused = seen.spawned.unwrap_or_default();
    assert!(refused.contains("runs no Ratio harness"), "{refused}");
}

/// Cancelling a running harness subagent reaches its evaluation: its model call (never
/// answered) is abandoned, it takes no further turn, and it reports as cancelled to its parent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_harness_subagent_stops_and_reports_it() {
    let mut run = start(
        json!({"brief": format!("{HANG}: wait"), "harness": "user:waiter"}),
        true,
    )
    .await;
    let seen = until_root_ends(&mut run, true).await;
    run.session.stop();
    assert!(seen.cancels.last().is_some_and(Result::is_ok), "{seen:?}");
    let (_, ok, report) = &seen.finished[0];
    assert!(!ok, "{seen:?}");
    assert!(
        report.contains("Cancelled while the harness user:waiter ran"),
        "{report}"
    );
    assert!(last_root_text(&run.bodies).contains("Cancelled"));
}

/// A harness root delegates from a frame narrowed only in its budget, attendance and width:
/// the subagent's cap is its share of what that frame has left (400 / width 2) and it is
/// unattended as the frame is, not the session's attended frame or its larger cap. The second
/// subagent, started after the first reported, gets the same share: the first spent none of
/// what it held, and that was given back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_frames_subagent_gets_that_frames_cap_and_attendance() {
    let mut run = start_with(
        json!({}),
        Setup {
            registry: true,
            root: Some(harness(compile_one("boss", BOSS), Some(10_000))),
            hooks: Vec::new(),
            resume: None,
            send: true,
        },
    )
    .await;
    let seen = until_root_ends(&mut run, false).await;
    run.session.stop();
    assert_eq!(seen.root_ok, Some(true), "{seen:?}");
    assert_eq!(seen.finished.len(), 2, "{seen:?}");
    for (_, ok, report) in &seen.finished {
        assert!(ok, "{seen:?}");
        assert_eq!(report, "tokens 200; unattended", "{seen:?}");
    }
}

/// An `agent.spawn` hook that answers only once `release` is notified; `hit` is notified when
/// it is called.
async fn held_hook() -> (
    imperium_extensions::ConfiguredHook,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
) {
    let hit = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (h, r) = (Arc::clone(&hit), Arc::clone(&release));
    let app = Router::new().route(
        "/hook",
        post(move |_: axum::Json<Value>| {
            let (hit, release) = (Arc::clone(&h), Arc::clone(&r));
            async move {
                hit.notify_one();
                release.notified().await;
                axum::Json(json!({}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let hook = imperium_extensions::ConfiguredHook {
        event: "agent.spawn".into(),
        matcher: String::new(),
        command: String::new(),
        url: Some(url),
        headers: Default::default(),
        timeout_s: Some(30),
    };
    (hook, hit, release)
}

/// The id of the run's one subagent.
fn subagent(run: &Run) -> String {
    run.session
        .agents()
        .into_iter()
        .find(|a| a.agent_id != ROOT_AGENT)
        .expect("a subagent")
        .agent_id
}

/// A harness subagent cancelled before its first turn (its `agent.spawn` hook still runs)
/// never runs that turn: it reports as cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_subagent_cancelled_before_its_first_turn_never_runs_it() {
    let (hook, hit, release) = held_hook().await;
    let mut run = start_with(
        json!({"brief": "count the files", "harness": "user:worker"}),
        Setup {
            registry: true,
            root: None,
            hooks: vec![hook],
            resume: None,
            send: true,
        },
    )
    .await;
    tokio::time::timeout(Duration::from_secs(30), hit.notified())
        .await
        .expect("the agent.spawn hook is called");
    let id = subagent(&run);
    assert_eq!(run.session.cancel_agent(&id), Ok(()));
    release.notify_one();
    let seen = until_root_ends(&mut run, false).await;
    let (_, ok, report) = &seen.finished[0];
    assert!(!ok, "{seen:?}");
    run.session.stop();
    assert_eq!(report, "Cancelled before the harness user:worker ran.");
}

/// A harness subagent cannot be kept as a knowledge agent: a knowledge agent's questions run
/// the native loop, which never runs its conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_subagent_is_not_kept_as_knowledge() {
    let mut run = start(
        json!({"brief": "count the files", "harness": "user:worker"}),
        true,
    )
    .await;
    let seen = until_root_ends(&mut run, false).await;
    assert!(seen.finished[0].1, "{seen:?}");
    let id = subagent(&run);
    let refused = run
        .session
        .agent_knowledge(&id, Some("the files"), false)
        .unwrap_err();
    run.session.stop();
    assert!(
        refused.contains("cannot be kept as a knowledge agent"),
        "{refused}"
    );
}

/// After a restart a harness subagent is not resumed: its harness is not kept, and it is
/// never resumed on the native loop instead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_subagent_is_not_resumed_after_a_restart() {
    let mut run = start(
        json!({"brief": "count the files", "harness": "user:worker"}),
        true,
    )
    .await;
    let seen = until_root_ends(&mut run, false).await;
    assert!(seen.finished[0].1, "{seen:?}");
    let id = subagent(&run);
    run.session.stop();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let Run { dirs, session, .. } = run;
    drop(session);
    let resumed = start_with(
        json!({}),
        Setup {
            registry: true,
            root: None,
            hooks: Vec::new(),
            resume: Some(dirs),
            send: false,
        },
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let refused = loop {
        let refused = resumed
            .session
            .resume_agent(&id, "once more".into())
            .unwrap_err();
        if !refused.contains("still starting") {
            break refused;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the session started"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    resumed.session.stop();
    assert_eq!(
        refused,
        format!(
            "{id} ran the Ratio harness user:worker, which is not kept across a restart, so it \
             cannot be resumed; start a new subagent instead"
        )
    );
}

/// A capped harness root that starts `user:limits` with a budget of its own from a frame
/// capped at 100k tokens (turn 0), then resumes it with `resume_agent` in its next turn, after
/// the frame that started it has closed.
const RESUMER: &str = r#"meta { name: "resumer", version: "0.1.0", description: "RatioHost test root: resumes its subagent in a later turn" }

fn said(r: Result<Untrusted<ToolResult>>) -> Untrusted<Str> {
  match r {
    Ok { value } => value.text,
    Err { error } => "err: {text.show(error)}",
  }
}

harness framed(first: Bool) -> Untrusted<Str>
  with { budget: { tokens: 100k }, limits: { width: 2 } }
{
  let started = if first {
    said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "report your limits", "harness": "user:limits", "budget": {"tokens": 30000}}"""))))
  } else {
    said(result(|| tools.call_tool("resume_agent", json.parse(r"""{"agent_id": "t1", "text": "report again"}"""))))
  }
  let report = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  "{started} / {report}"
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  { text: framed(turn.index == 0), status: ReplyStatus.done }
}
"#;

/// A harness root's subagent outlives the turn (and frame) that started it: the root's next
/// turn resumes it with `resume_agent`, charged to that turn's frame, and the user resumes it
/// after that, charged to no frame. Each run is capped at what is left of the budget it was
/// given (30k tokens, within the frame's 100k), and attended as the session is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_roots_subagent_is_resumed_after_the_frame_that_started_it_closed() {
    let mut run = start_with(
        json!({}),
        Setup {
            registry: true,
            root: Some(harness(compile_one("resumer", RESUMER), Some(1_000_000))),
            hooks: Vec::new(),
            resume: None,
            send: true,
        },
    )
    .await;
    let first = until_root_ends(&mut run, false).await;
    assert_eq!(first.root_ok, Some(true), "{first:?}");
    run.session.send("again".into()).unwrap();
    let second = until_root_ends(&mut run, false).await;
    assert_eq!(second.root_ok, Some(true), "{second:?}");
    let id = subagent(&run);
    run.session.resume_agent(&id, "once more".into()).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let third = loop {
        let event = tokio::time::timeout_at(deadline, run.events.recv())
            .await
            .expect("the user's resumed run reports within 30 s")
            .unwrap();
        if let SessionEvent::TaskFinished { ok, report, .. } = event.event {
            break (ok, report);
        }
    };
    run.session.stop();
    assert_eq!(
        first.finished.len() + second.finished.len(),
        2,
        "{first:?} {second:?}"
    );
    for (ok, report) in first
        .finished
        .iter()
        .chain(&second.finished)
        .map(|(_, ok, report)| (*ok, report.clone()))
        .chain([third])
    {
        assert!(ok, "{report}");
        assert_eq!(report, "tokens 30000; attended");
    }
}

/// A capped harness root whose frame (width 1: a child's turn would hold all it has left)
/// starts a subagent, which is cancelled before its first turn, then calls its model.
const CANCELLER: &str = r#"meta { name: "canceller", version: "0.1.0", description: "RatioHost test root: calls its model after its subagent was cancelled" }

fn said(r: Result<Untrusted<ToolResult>>) -> Untrusted<Str> {
  match r {
    Ok { value } => value.text,
    Err { error } => "err: {text.show(error)}",
  }
}

harness framed() -> Untrusted<Str>
  with { context: fork, budget: { tokens: 100k }, limits: { width: 1 } }
{
  let started = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "count the files", "harness": "user:worker"}"""))))
  let report = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  let reply = model.chat(context.current())
  "{started} / {report} / the model answered: {reply.text}"
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  context.append_turn(context.main(), turn)
  { text: framed(), status: ReplyStatus.done }
}
"#;

/// A subagent cancelled before its first turn leaves nothing held on the frame that started
/// it: the frame's own model call afterwards is admitted and the root's turn completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_cancelled_before_its_first_turn_leaves_its_frame_budget_free() {
    let (hook, hit, release) = held_hook().await;
    let mut run = start_with(
        json!({}),
        Setup {
            registry: true,
            root: Some(harness(
                compile_one("canceller", CANCELLER),
                Some(1_000_000),
            )),
            hooks: vec![hook],
            resume: None,
            send: true,
        },
    )
    .await;
    tokio::time::timeout(Duration::from_secs(30), hit.notified())
        .await
        .expect("the agent.spawn hook is called");
    let id = subagent(&run);
    assert_eq!(run.session.cancel_agent(&id), Ok(()));
    release.notify_one();
    let seen = until_root_ends(&mut run, false).await;
    run.session.stop();
    let (_, ok, report) = &seen.finished[0];
    assert!(!ok, "{seen:?}");
    assert_eq!(report, "Cancelled before the harness user:worker ran.");
    assert_eq!(
        seen.root_ok,
        Some(true),
        "the frame's own model call ran: {seen:?}"
    );
}

/// A harness root that starts `user:limits` from its attended turn frame (turn 0), then
/// resumes it from a frame that is unattended (turn 1).
const NARROWER: &str = r#"meta { name: "narrower", version: "0.1.0", description: "RatioHost test root: resumes its subagent from a narrower frame" }

fn said(r: Result<Untrusted<ToolResult>>) -> Untrusted<Str> {
  match r {
    Ok { value } => value.text,
    Err { error } => "err: {text.show(error)}",
  }
}

harness started() -> Untrusted<Str> {
  let a = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "report your limits", "harness": "user:limits"}"""))))
  let report = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  "{a} / {report}"
}

harness resumed() -> Untrusted<Str>
  with { attended: false }
{
  let a = said(result(|| tools.call_tool("resume_agent", json.parse(r"""{"agent_id": "t1", "text": "report again"}"""))))
  let report = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  "{a} / {report}"
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let text = if turn.index == 0 { started() } else { resumed() }
  { text: text, status: ReplyStatus.done }
}
"#;

/// A subagent started from an attended frame and resumed from an unattended one runs
/// unattended: a resumed run is within its resumer's authority too, never only the wider one it
/// was started with.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagent_resumed_from_a_narrower_frame_runs_within_it() {
    let mut run = start_with(
        json!({}),
        Setup {
            registry: true,
            root: Some(harness(compile_one("narrower", NARROWER), None)),
            hooks: Vec::new(),
            resume: None,
            send: true,
        },
    )
    .await;
    let first = until_root_ends(&mut run, false).await;
    run.session.send("again".into()).unwrap();
    let second = until_root_ends(&mut run, false).await;
    run.session.stop();
    assert_eq!(first.finished.len(), 1, "{first:?}");
    assert_eq!(first.finished[0].2, "tokens none; attended");
    assert_eq!(second.finished.len(), 1, "{second:?}");
    assert_eq!(second.finished[0].2, "tokens none; unattended");
}

/// A session harness whose turn starts one `user:limits` subagent and replies with what the call
/// gave it, under a spawn hook that answers `answer`.
fn hooked_boss(answer: &str) -> Program {
    let source = r###"meta { name: "hooked", version: "0.1.0", description: "RatioHost test root with a spawn hook" }

pub const HOOKS_VERSION = 1

pub harness hook_spawn(task: Untrusted<Str>, model: Untrusted<Str>, location: Untrusted<Str>, tokens: Int, role: Untrusted<Str>, requested: Untrusted<Str>) -> Json {
  json.parse(r"""ANSWER""")
}

fn said(r: Result<Untrusted<ToolResult>>) -> Untrusted<Str> {
  match r {
    Ok { value } => value.text,
    Err { error } => "err: {text.show(error)}",
  }
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let started = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "count", "harness": "user:limits"}"""))))
  { text: "{started}", status: ReplyStatus.done }
}
"###;
    compile_one("hooked", &source.replace("ANSWER", answer))
}

/// The spawn hook of the session's harness refuses, or names a model the engine does not have,
/// which leaves routing's own with a notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_hook_refuses_or_is_passed_over() {
    for (answer, started) in [
        (r#"{"refuse": true}"#, false),
        (r#"{"model": "no-such-model"}"#, true),
    ] {
        let setup = Setup {
            registry: true,
            root: Some(harness(hooked_boss(answer), None)),
            hooks: Vec::new(),
            resume: None,
            send: true,
        };
        let mut run = start_with(json!({}), setup).await;
        let seen = until_root_ends(&mut run, false).await;
        let output = seen.spawned.clone().unwrap_or_default();
        assert_eq!(
            output.contains("spawn hook refused"),
            !started,
            "{answer}: {output}"
        );
        assert_eq!(output.contains("started t"), started, "{answer}: {output}");
    }
}

/// A hook that names a hosted model in a local session is passed over: the task stays local.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spawn_hook_cannot_send_a_local_sessions_task_to_a_hosted_model() {
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let (url, _bodies) = serve(json!({})).await;
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Default);
    let workspace = Workspace::new(&canonical(dir.path()))
        .unwrap()
        .with_permissions(permissions);
    let mut local = crate::common::openai_model("m", url.clone());
    local.local = true;
    let hosted = imperium_engine::CatalogModel {
        id: "hosted".into(),
        model: crate::common::openai_model("cloud", url),
        tier: imperium_config::Tier::Frontier,
        location: imperium_config::Location::Cloud,
        tags: Vec::new(),
        named_only: false,
        cpu_lane: false,
    };
    let resolver = Arc::new(Registry::default());
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(local),
            catalog: vec![hosted],
            max_steps: 8,
            ..crate::common::session_config("s".into(), workspace, journal.path().join("s.jsonl"))
        },
        SessionOptions {
            subagent_harnesses: Some(Arc::clone(&resolver) as Arc<dyn SubagentHarnesses>),
            ratio_harness: Some(Arc::new(harness(
                hooked_boss(r#"{"model": "hosted"}"#),
                None,
            ))),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut spawned_on = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("the root's turn ended within 60 s")
            .unwrap();
        match event.event {
            SessionEvent::TaskSpawned { model, .. } => spawned_on = Some(model),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                if event.agent_id == ROOT_AGENT =>
            {
                break;
            }
            _ => {}
        }
    }
    session.stop();
    assert_eq!(spawned_on.as_deref(), Some("fake:m"));
}
