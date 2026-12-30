//! A subagent that runs on a pool worker under a Ratio profile: what the engine asks of the pool,
//! what it keeps of the worker's tape and what it reports. The pool and the worker are scripted.

mod common;

use common::sse;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_engine::ratio::{
    Harness, HarnessNamer, Keys, MemoryJournal, Program, SubagentHarness, SubagentHarnesses,
    compile,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::{
    ChatClients, Endpoint, PlaceAsk, Placed, PoolPlacer, RemoteAsk, RemoteEvent, RemoteFuture,
    RemoteOffer, RemoteTask,
};
use imperium_policy::permissions::{Permissions, Secrecy};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The profile (name and hash) and the tape of one ask.
type Ask = (Option<(String, String)>, Option<String>);

/// What the engine asked of the pool, and the tape as it was kept just before the task ended.
#[derive(Debug, Default)]
struct Seen {
    asks: Vec<Ask>,
    tape: Option<String>,
}

#[derive(Clone)]
struct Pool {
    seen: Arc<Mutex<Seen>>,
    profiles_on: bool,
    folder: PathBuf,
}

impl PoolPlacer for Pool {
    fn place(&self, _ask: &PlaceAsk<'_>) -> Option<Result<Placed, String>> {
        Some(Ok(Placed {
            id: "w".into(),
            name: "w".into(),
            counts_as_local: true,
        }))
    }

    fn profiles_on(&self) -> bool {
        self.profiles_on
    }

    fn accepts_profile(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn offer(&self, ask: RemoteAsk) -> RemoteFuture<'_, Result<Box<dyn RemoteOffer>, String>> {
        lock(&self.seen)
            .asks
            .push((ask.profile.clone(), ask.tape_key.clone()));
        let offer: Box<dyn RemoteOffer> = Box::new(Offer(self.clone()));
        Box::pin(async move { Ok(offer) })
    }
}

struct Offer(Pool);

impl RemoteOffer for Offer {
    fn sent(&self) -> &[String] {
        &[]
    }

    fn left_out(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn approved(&self) -> bool {
        true
    }

    fn start(
        self: Box<Self>,
        _prompt: String,
    ) -> RemoteFuture<'static, Result<Box<dyn RemoteTask>, String>> {
        let events = VecDeque::from([
            RemoteEvent::Tape {
                from: 0,
                lines: vec![r#"{"e":1}"#.to_string()],
            },
            RemoteEvent::Permission {
                call_id: "1-ls".into(),
                tool: "run_command".into(),
                arguments: json!({"command": "ls"}),
                refused: None,
            },
        ]);
        let task: Box<dyn RemoteTask> = Box::new(Task {
            pool: self.0,
            events,
        });
        Box::pin(async move { Ok(task) })
    }
}

struct Task {
    pool: Pool,
    events: VecDeque<RemoteEvent>,
}

/// The text of the worker tape under `folder`.
fn kept_tape(folder: &Path) -> Option<String> {
    for entry in std::fs::read_dir(folder).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = kept_tape(&path) {
                return Some(found);
            }
        } else if path.extension().is_some_and(|ext| ext == "pooltape") {
            return std::fs::read_to_string(path).ok();
        }
    }
    None
}

impl RemoteTask for Task {
    fn sent_as(&self) -> (String, u32) {
        ("task".into(), 30)
    }

    fn next(&mut self) -> RemoteFuture<'_, RemoteEvent> {
        Box::pin(async move {
            if let Some(event) = self.events.pop_front() {
                return event;
            }
            let tape = kept_tape(&self.pool.folder);
            lock(&self.pool.seen).tape = tape;
            RemoteEvent::Done("found".into())
        })
    }

    fn decide<'a>(&'a mut self, call_id: &'a str, allow: bool) -> RemoteFuture<'a, ()> {
        self.events.push_back(RemoteEvent::Signed {
            call_id: call_id.to_string(),
            decision: json!({"call_id": call_id, "allow": allow, "signature": "s"}),
        });
        Box::pin(async {})
    }
}

/// The parent's model is local, as a pool task's must be: its calls go to the fake server.
#[derive(Debug)]
struct Loaded(String);

impl LocalModels for Loaded {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.0.clone(), Some(0), None, ())) })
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

/// The session's profile: model calls with the agent's tools until the model answers without any.
const LOOP: &str = r#"meta { name: "ctx_loop", version: "0.1.0", description: "pool profile test loop" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  var steps = 0
  loop {
    if steps >= 6 {
      break { text: "step limit", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: reply.text, status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
  }
}
"#;

fn harness(program: Program, source: &str) -> Harness {
    Harness {
        program,
        source: source.into(),
        aliases: Default::default(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap: None,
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
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    }
}

/// `user:apparitor` as a model names it, come from `0`.
#[derive(Debug)]
struct Apparitor(&'static str);

impl SubagentHarnesses for Apparitor {
    fn resolve(&self, name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        if name != "user:apparitor" {
            return Err(format!("`{name}` is not offered"));
        }
        let source = include_str!("../../../harnesses/apparitor/main.ratio");
        Ok(SubagentHarness {
            harness: harness(compile_one("apparitor", source), self.0),
            notices: Vec::new(),
        })
    }
}

struct Run {
    seen: Seen,
    /// The report of the subagent, when one started.
    report: Option<String>,
    /// What each call of the root agent came to.
    results: Vec<String>,
}

struct Case {
    profiles_on: bool,
    /// The session runs the test loop as its profile.
    session_profile: bool,
    /// Where `user:apparitor` came from, when the model names it.
    named: Option<&'static str>,
    secrecy: bool,
}

/// One turn in which the model hands a task to the worker `w`.
async fn delegate(case: Case) -> Run {
    let mut arguments = json!({"brief": "read", "run_there": true, "machine": "w"});
    if case.named.is_some() {
        arguments["harness"] = json!("user:apparitor");
    }
    let arguments = arguments.to_string();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let arguments = arguments.clone();
            async move {
                let last = body["messages"]
                    .as_array()
                    .and_then(|messages| messages.last())
                    .cloned()
                    .unwrap_or_default();
                let content = last["content"].as_str().unwrap_or_default();
                let call = |name: &str, arguments: &str| {
                    sse(json!({"choices":[{"delta":{"tool_calls":[{"index":0,
                        "id":format!("{name}-1"),
                        "function":{"name":name,"arguments":arguments}}]}}]}))
                };
                let answer = if last["role"] == "user" {
                    call("spawn_agent", &arguments)
                } else if content.starts_with("started ") {
                    call("await_tasks", "{}")
                } else {
                    sse(json!({"choices":[{"delta":{"content":"done"}}]}))
                };
                ([("content-type", "text/event-stream")], answer)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let dir = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut clients = ChatClients::default();
    clients.set_placer(Arc::new(Pool {
        seen: Arc::clone(&seen),
        profiles_on: case.profiles_on,
        folder: dir.path().to_path_buf(),
    }));
    let mut workspace = Workspace::new(dir.path()).unwrap();
    if case.secrecy {
        let root = dir.path().to_string_lossy().into_owned();
        workspace = workspace.with_permissions(Permissions::default().with_secrecy(Secrecy::new(
            &[".env".to_owned()],
            &[root],
            None,
            true,
        )));
    }
    let local: Arc<dyn LocalModels> = Arc::new(Loaded(base_url.clone()));
    let session = Session::spawn_with(
        SessionConfig {
            local: Some(local),
            model: Some(ResolvedModel {
                spec: "fake:model".into(),
                endpoint: Endpoint {
                    base_url,
                    api_key: None,
                },
                model: "model".into(),
                local: true,
                context_window: None,
                kind: "openai".into(),
                reasoning: None,
                pricing: None,
            }),
            clients,
            max_steps: 6,
            ..common::session_config(
                "test".into(),
                workspace,
                dir.path().join(".journal/test.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: case
                .session_profile
                .then(|| Arc::new(harness(compile_one("ctx_loop", LOOP), "user (shipped)"))),
            subagent_harnesses: case
                .named
                .map(|source| Arc::new(Apparitor(source)) as Arc<dyn SubagentHarnesses>),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("delegate it".into()).unwrap();
    let (mut report, mut results) = (None, Vec::<String>::new());
    let mut turn_over = false;
    // A task that started reports before this ends, whether the turn waits for it or not.
    while !turn_over
        || (report.is_none() && results.iter().any(|result| result.starts_with("started ")))
    {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("an event within 60 s")
            .unwrap();
        match event.event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                let _ = session.respond(request_id, PermissionDecision::Allow);
            }
            SessionEvent::ToolFinished { output, .. } if event.agent_id == ROOT_AGENT => {
                results.push(output);
            }
            SessionEvent::TaskFinished { report: said, .. } => report = Some(said),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                if event.agent_id == ROOT_AGENT =>
            {
                turn_over = true;
            }
            _ => {}
        }
    }
    session.stop();
    let seen = std::mem::take(&mut *lock(&seen));
    Run {
        seen,
        report,
        results,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delegated_run_takes_the_sessions_profile_keeps_its_tape_and_says_where_it_ran() {
    let run = delegate(Case {
        profiles_on: true,
        session_profile: true,
        named: None,
        secrecy: false,
    })
    .await;
    let [(profile, tape_key)] = run.seen.asks.as_slice() else {
        panic!("one task offered: {:?} {:?}", run.seen.asks, run.results);
    };
    assert_eq!(
        profile.as_ref().map(|(name, _)| name.as_str()),
        Some("user:ctx_loop")
    );
    assert_eq!(tape_key.as_ref().map(String::len), Some(64));
    let tape = run.seen.tape.expect("a tape was kept while the task ran");
    assert!(tape.contains(r#"{"e":1}"#), "{tape}");
    assert!(tape.contains("pool_decision"), "{tape}");
    assert!(tape.contains("1-ls"), "{tape}");
    let report = run.report.expect("the task finished");
    assert!(
        report.contains("(Ran the Ratio profile user:ctx_loop on the pool worker w.)"),
        "{report}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_secrecy_labels_on_a_delegated_run_asks_for_no_tape() {
    let run = delegate(Case {
        profiles_on: true,
        session_profile: true,
        named: None,
        secrecy: true,
    })
    .await;
    let [(profile, tape_key)] = run.seen.asks.as_slice() else {
        panic!("one task offered: {:?} {:?}", run.seen.asks, run.results);
    };
    assert!(profile.is_some());
    assert_eq!(tape_key, &None);
    assert_eq!(run.seen.tape, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_the_seam_off_no_profile_goes_out_and_a_harness_subagent_is_refused() {
    let named = |profiles_on, source| {
        delegate(Case {
            profiles_on,
            session_profile: false,
            named: Some(source),
            secrecy: false,
        })
    };
    let refused = "run_there takes only an ordinary read-only subagent";
    // With the seam on a shipped package goes, so what refuses below is the seam or the source.
    let taken = named(true, "user (shipped)").await;
    let [(profile, _)] = taken.seen.asks.as_slice() else {
        panic!("one task offered: {:?}", taken.results);
    };
    assert_eq!(
        profile.as_ref().map(|(name, _)| name.as_str()),
        Some("user:apparitor")
    );
    for (profiles_on, source) in [(false, "user (shipped)"), (true, "user")] {
        let run = named(profiles_on, source).await;
        assert!(run.seen.asks.is_empty(), "{:?}", run.seen.asks);
        assert!(
            run.results.iter().any(|result| result.contains(refused)),
            "{profiles_on} {source}: {:?}",
            run.results
        );
    }
    // And the session's own profile stays here with the seam off.
    let run = delegate(Case {
        profiles_on: false,
        session_profile: true,
        named: None,
        secrecy: false,
    })
    .await;
    let [(profile, tape_key)] = run.seen.asks.as_slice() else {
        panic!("one task offered: {:?} {:?}", run.seen.asks, run.results);
    };
    assert_eq!((profile, tape_key), (&None, &None));
}
