//! A Ratio program's `agents.*` operations run as engine subagents: typed reports through
//! `std:workflow`, the plan-mode refusal of a writer, a report that fails its type, a
//! `package:` subagent, and the operations that stay unsupported.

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
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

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

#[derive(Debug)]
struct Registry;

impl SubagentHarnesses for Registry {
    fn resolve(&self, name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        if name != "user:worker" {
            return Err(format!("`{name}` is not in harness.offered"));
        }
        Ok(SubagentHarness {
            harness: harness(compile_one("worker", WORKER), None),
            notices: Vec::new(),
        })
    }
}

/// A subagent's model: it submits `report` whenever it has `submit_report` and has not just
/// been told it was accepted. Returns the URL and how many reports it submitted.
async fn serve(report: Value) -> (String, Arc<Mutex<usize>>) {
    let submitted: Arc<Mutex<usize>> = Arc::default();
    let seen = Arc::clone(&submitted);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let report = report.clone();
            let seen = Arc::clone(&seen);
            async move {
                let can_submit = body["tools"].as_array().is_some_and(|tools| {
                    tools
                        .iter()
                        .any(|tool| tool["function"]["name"] == "submit_report")
                });
                let last = body["messages"]
                    .as_array()
                    .and_then(|m| m.last())
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or_default();
                let reply = if can_submit && !last.starts_with("The report was accepted") {
                    let n = {
                        let mut n = lock(&seen);
                        *n += 1;
                        *n
                    };
                    call(n, "submit_report", &json!({ "report": report }))
                } else {
                    stream(&json!({"choices": [{"delta": {"content": "done"}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, submitted)
}

fn root(body: &str) -> String {
    format!(
        r#"meta {{ name: "root", version: "0.1.0", description: "RatioHost test root" }}

import std:workflow

type Count = {{ count: Int }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
{body}
}}
"#
    )
}

/// What a turn showed: every event of the root, as text, and how many subagents started.
struct Seen {
    root: String,
    spawned: usize,
    ok: bool,
    submitted: usize,
}

async fn run(body: &str, report: Value, mode: PermissionMode) -> Seen {
    let dir = tempfile::tempdir().unwrap();
    let journal = tempfile::tempdir().unwrap();
    let (url, submitted) = serve(report).await;
    let permissions =
        Permissions::new(SharedRules::default(), SharedRules::default()).with_mode(mode);
    let workspace = Workspace::new(&canonical(dir.path()))
        .unwrap()
        .with_permissions(permissions);
    let mut extensions = imperium_extensions::Extensions::default();
    // The agent file `std:workflow` names for the `implementer` profile.
    extensions.agents.push(imperium_extensions::AgentDef {
        machine: None,
        name: "doctrine:implementer".into(),
        description: "implements".into(),
        tools: None,
        no_tools: false,
        model: None,
        tier: None,
        skills: Vec::new(),
        namespace: None,
        prompt: String::new(),
        harness: None,
        harness_settings: Default::default(),
        origin: "user".into(),
        path: PathBuf::from("implementer.md"),
    });
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            extensions,
            max_steps: 8,
            ..crate::common::session_config("s".into(), workspace, journal.path().join("s.jsonl"))
        },
        SessionOptions {
            subagent_harnesses: Some(Arc::new(Registry) as Arc<dyn SubagentHarnesses>),
            ratio_harness: Some(Arc::new(harness(
                compile_one("root", &root(body)),
                Some(1_000_000),
            ))),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let (mut text, mut spawned) = (String::new(), 0);
    let ok = loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("the root's turn ends within 60 s")
            .unwrap();
        if matches!(event.event, SessionEvent::TaskSpawned { .. }) {
            spawned += 1;
        }
        if event.agent_id == ROOT_AGENT {
            text.push_str(&format!("{:?}\n", event.event));
            match event.event {
                SessionEvent::TurnCompleted { .. } => break true,
                SessionEvent::TurnFailed { .. } => break false,
                _ => {}
            }
        }
    };
    session.stop();
    let submitted = *lock(&submitted);
    Seen {
        root: text,
        spawned,
        ok,
        submitted,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_std_workflow_agent_returns_a_typed_report_from_an_engine_subagent() {
    let seen = run(
        r#"  let got = workflow.agent(
    { run: "r1", phase: "p", label: "one", profile: "implementer" },
    |spawn| agents.delegate_as::<Count>("count the files", opts: spawn))
  { text: "count is {got.count}", status: ReplyStatus.done }"#,
        json!({ "count": 3 }),
        PermissionMode::Default,
    )
    .await;
    assert!(seen.ok && seen.root.contains("count is 3"), "{}", seen.root);
    assert_eq!((seen.spawned, seen.submitted), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_refuses_a_writing_subagent() {
    let seen = run(
        r#"  let said = match result(|| agents.spawn("edit the files", access: write)) {
    Ok { value } => "started",
    Err { error } => "refused: {text.show(error)}",
  }
  { text: said, status: ReplyStatus.done }"#,
        json!({}),
        PermissionMode::Plan,
    )
    .await;
    assert!(seen.root.contains("refused"), "{}", seen.root);
    assert_eq!(seen.spawned, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_that_fails_its_type_is_repaired_then_raises_schema_mismatch() {
    let seen = run(
        r#"  let said = match result(|| agents.delegate_as::<Count>("count", repairs: 1)) {
    Ok { value } => "count is {value.count}",
    Err { error } => "failed: {text.show(error)}",
  }
  { text: said, status: ReplyStatus.done }"#,
        json!({ "count": "many" }),
        PermissionMode::Default,
    )
    .await;
    assert!(seen.root.contains("SchemaMismatch"), "{}", seen.root);
    // The first report and one repair.
    assert_eq!((seen.spawned, seen.submitted), (1, 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_package_delegation_runs_that_harness_and_merge_and_worktree_stay_unsupported() {
    let seen = run(
        r#"  let got = agents.delegate_as::<Str>("count", package: "user:worker")
  let task = agents.spawn("work")
  let tree = match result(|| agents.worktree(task)) {
    Ok { value } => "a worktree",
    Err { error } => text.show(error),
  }
  { text: "{got} / {tree}", status: ReplyStatus.done }"#,
        json!({}),
        PermissionMode::Default,
    )
    .await;
    assert!(
        seen.root.contains("worker report for [count]"),
        "{}",
        seen.root
    );
    assert!(seen.root.contains("agents.worktree"), "{}", seen.root);
}
