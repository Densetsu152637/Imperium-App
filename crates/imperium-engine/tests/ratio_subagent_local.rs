//! An Emperor-style session: a root harness on a local model spawns Aedile-style harness
//! subagents on the same local model. Their calls go through the model runtime under holders of
//! their own, inside the session's cap on the model, and the root keeps its claim on the model
//! the whole time.

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use imperium_api::{
    AcquireFuture, Availability, LocalLease, LocalModels, LocalPresence, LocalRequest,
    PermissionMode,
};
use imperium_engine::ratio::{
    Harness, HarnessNamer, Keys, MemoryJournal, Program, SubagentHarness, SubagentHarnesses,
    compile,
};
use imperium_engine::{
    ChatClient, ChatClients, ResolvedModel, Session, SessionConfig, SessionOptions,
};
use imperium_models::{ChatFuture, ChatRequest, Completion, Endpoint};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The local runtime: it counts leases, remembers the most held at once, and keeps each
/// holder's working marks, which a subagent's call checks the root's against.
#[derive(Debug)]
struct Runtime {
    slots: u32,
    held: Arc<AtomicUsize>,
    peak: AtomicUsize,
    working: Arc<Mutex<HashMap<String, usize>>>,
    holders: Mutex<Vec<String>>,
    /// The holders whose saved slots were dropped.
    dropped: Mutex<Vec<String>>,
}

/// Counts a lease as held until it is dropped.
struct Lease(Arc<AtomicUsize>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A working mark of one holder.
struct Mark(Arc<Mutex<HashMap<String, usize>>>, String);

impl Drop for Mark {
    fn drop(&mut self) {
        *lock(&self.0).entry(self.1.clone()).or_default() -= 1;
    }
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn slots(&self, _model: &str) -> Option<u32> {
        Some(self.slots)
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        Some(8_192)
    }

    fn drop_saved(&self, holder: &str) {
        lock(&self.dropped).push(holder.to_owned());
    }

    fn attach(&self, _model: &str, holder: &str) -> LocalPresence {
        *lock(&self.working).entry(holder.to_owned()).or_default() += 1;
        LocalPresence::new(Mark(Arc::clone(&self.working), holder.to_owned()))
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        holder: &'a str,
        _request: LocalRequest,
    ) -> AcquireFuture<'a> {
        lock(&self.holders).push(holder.to_owned());
        let now = self.held.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        let lease = LocalLease::new(
            "http://fake/v1".into(),
            Some(0),
            None,
            Lease(Arc::clone(&self.held)),
        );
        Box::pin(async move { Ok(lease) })
    }
}

/// The local model's client: it answers each call after a pause, and notes whether the root's
/// holder was still marked working as the call went out.
#[derive(Debug)]
struct Client {
    runtime: Arc<Runtime>,
    claim_lost: AtomicBool,
    calls: AtomicUsize,
    /// How many calls are answered only once all of them are out; one lets each through.
    together: tokio::sync::Barrier,
}

impl ChatClient for Client {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let working = lock(&self.runtime.working)
            .get("s/root")
            .copied()
            .unwrap_or(0);
        if working != 1 {
            self.claim_lost.store(true, Ordering::SeqCst);
        }
        Box::pin(async move {
            self.together.wait().await;
            tokio::time::sleep(Duration::from_millis(80)).await;
            on_text("done");
            Ok(Completion {
                text: "done".into(),
                finish_reason: Some("stop".into()),
                ..Completion::default()
            })
        })
    }
}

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

/// A worker: its `@task` entry makes one model call on the brief.
const WORKER: &str = r#"meta { name: "worker", version: "0.1.0", description: "test Aedile: one model call" }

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

/// The root: it spawns two workers, then collects both reports.
const EMPEROR: &str = r#"meta { name: "emperor", version: "0.1.0", description: "test Emperor: two workers" }

fn said(r: Result<Untrusted<ToolResult>>) -> Untrusted<Str> {
  match r {
    Ok { value } => value.text,
    Err { error } => "err: {text.show(error)}",
  }
}

harness fan() -> Untrusted<Str>
  with { attended: false, budget: { tokens: 50000 } }
{
  let a = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "one", "harness": "user:worker"}"""))))
  let b = said(result(|| tools.call_tool("spawn_agent", json.parse(r"""{"brief": "two", "harness": "user:worker"}"""))))
  let first = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  let second = said(result(|| tools.call_tool("await_tasks", json.encode({}))))
  "{a} | {b} | {first} | {second}"
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  { text: fan(), status: ReplyStatus.done }
}
"#;

#[derive(Debug)]
struct Registry;

impl SubagentHarnesses for Registry {
    fn resolve(&self, name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        match name {
            "user:worker" => Ok(SubagentHarness {
                harness: harness(compile_one("worker", WORKER), None),
                notices: Vec::new(),
            }),
            other => Err(format!("`{other}` is not in harness.offered")),
        }
    }
}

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
            local: true,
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

/// The session's configuration: the local model as its own, the local runtime beside it.
fn session_config(
    workspace: Workspace,
    clients: ChatClients,
    runtime: &Arc<Runtime>,
    journal: &Path,
) -> SessionConfig {
    SessionConfig {
        model: Some(ResolvedModel {
            spec: "local:q".into(),
            endpoint: Endpoint {
                base_url: String::new(),
                api_key: None,
            },
            model: "q".into(),
            pricing: None,
            local: true,
            context_window: None,
            kind: "llamacpp".into(),
            reasoning: None,
        }),
        clients,
        local: Some(Arc::clone(runtime) as Arc<dyn LocalModels>),
        extensions: imperium_extensions::Extensions::default(),
        max_steps: 8,
        ..common::session_config("s".into(), workspace, journal.join("s.jsonl"))
    }
}

/// Runs the Emperor on a local model with `slots` slots; returns the runtime, the client and
/// what the subagents reported.
async fn emperor(slots: u32) -> (Arc<Runtime>, Arc<Client>, Vec<(bool, String)>) {
    let runtime = Arc::new(Runtime {
        slots,
        held: Arc::default(),
        peak: AtomicUsize::new(0),
        working: Arc::default(),
        holders: Mutex::default(),
        dropped: Mutex::default(),
    });
    let client = Arc::new(Client {
        runtime: Arc::clone(&runtime),
        claim_lost: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
        // The cap on the model is half the slots, so from four both workers call at once.
        together: tokio::sync::Barrier::new(if slots >= 4 { 2 } else { 1 }),
    });
    let mut clients = ChatClients::default();
    let served: Arc<dyn ChatClient> = Arc::clone(&client) as Arc<dyn ChatClient>;
    clients.register("llamacpp", move |_http, _endpoint| Arc::clone(&served));
    let (dir, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = std::path::PathBuf::from(imperium_tools::plain_path(
        &dir.path().canonicalize().unwrap(),
    ));
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Default);
    let workspace = Workspace::new(&root).unwrap().with_permissions(permissions);
    let session = Session::spawn_with(
        session_config(workspace, clients, &runtime, journal.path()),
        SessionOptions {
            subagent_harnesses: Some(Arc::new(Registry) as Arc<dyn SubagentHarnesses>),
            ratio_harness: Some(Arc::new(harness(
                compile_one("emperor", EMPEROR),
                Some(100_000),
            ))),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut finished = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let event = tokio::time::timeout_at(deadline, events.recv())
            .await
            .expect("the root's turn ended within 60 s")
            .unwrap();
        match event.event {
            SessionEvent::TaskFinished { ok, report, .. } => finished.push((ok, report)),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                if event.agent_id == ROOT_AGENT =>
            {
                break;
            }
            _ => {}
        }
    }
    drop(session);
    // The session's task ends once its handle is gone.
    let ended = tokio::time::Instant::now() + Duration::from_secs(10);
    let both = |dropped: &[String]| {
        dropped.contains(&"s/root/p0".to_owned())
            && dropped
                .iter()
                .any(|h| h.starts_with("s/t") && h.ends_with("/p0"))
    };
    while !both(&lock(&runtime.dropped)) && tokio::time::Instant::now() < ended {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (runtime, client, finished)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_local_workers_share_the_cap_under_holders_of_their_own_and_the_root_keeps_its_claim() {
    // 2 slots: the session's cap on the model is 1, so the workers' calls take turns.
    let (runtime, client, finished) = emperor(2).await;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert!(
        finished
            .iter()
            .all(|(ok, report)| *ok && report.contains("done")),
        "{finished:?}"
    );
    assert_eq!(client.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        runtime.peak.load(Ordering::SeqCst),
        1,
        "one lease at a time under k = 1"
    );
    let holders = lock(&runtime.holders).clone();
    assert_eq!(holders.len(), 2);
    assert!(
        holders.iter().all(|h| h.starts_with("s/") && h != "s/root"),
        "each worker calls under its own agent's holder, never the root's: {holders:?}"
    );
    assert_ne!(holders[0], holders[1], "not the same holder");
    let dropped = lock(&runtime.dropped).clone();
    assert!(
        dropped.contains(&"s/root/p0".to_owned())
            && dropped
                .iter()
                .any(|h| h.starts_with("s/t") && h.ends_with("/p0")),
        "every pool's saved slots go when the session ends: {dropped:?}"
    );
    assert!(
        !dropped.contains(&"s/root".to_owned()),
        "the agent's own holder is not a pool's"
    );
    assert!(
        !client.claim_lost.load(Ordering::SeqCst),
        "the root's holder stayed marked working"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_room_for_two_the_workers_call_together() {
    // 4 slots: k = 2, so both workers may hold a lease at once, and no more.
    let (runtime, _client, finished) = emperor(4).await;
    assert_eq!(finished.len(), 2, "{finished:?}");
    assert_eq!(runtime.peak.load(Ordering::SeqCst), 2);
}
