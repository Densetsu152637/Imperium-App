//! RatioHost stage 1: Consul's `@turn` entry runs on Imperium's host
//! against a scripted model; every engine operation of Consul's prepared program is answered;
//! tool calls are refused; frames are checked against Imperium's own record (Ratio's contract
//! cases); the stream is bounded and a cancelled one reports what it spent; a hosted model without a price is refused
//! under a cost cap; `model.window`, `meta.setting` and the wall clock; and Imperium's framing
//! helpers against Ratio's shared vectors.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use imperium_engine::ratio::{
    AgentStore, Answer, Batch, CallOutcome, ClassTable, DISCARDED, DispatchCall, DispatchFuture,
    Dispatched, Dispatcher, Head, HostConfig, Keys, LastUsage, MAX_SETTING_BYTES, MemoryJournal,
    ModelEntry, Program, RatioHost, SetupModel, StoreJournal, TapeMode, TurnExtras, TurnInput,
    TurnOutcome, TurnSetup, UsageSink, compile, replay_turn, run_turn, run_turn_with,
};
use imperium_models::{ChatClient, ChatFuture, ChatRequest, Completion, TokenFuture, Tokenizer};
use ratio::frame::{
    Card, FrameCtx, FrameKind, FrameOrigin, Ledgers, Location, Mode, Prices, Scope,
};
use ratio::host::{
    CountMethod, Countable, DeniedBy, EffectCtx, EffectKey, Finish, Host, HostError,
    MAX_STREAM_BYTES, MAX_STREAM_DELTAS, ModelRef, ModelRequest, OpFamily, Operation, StreamItem,
    ToolInvocation,
};
use ratio::host_tests::{Calls, Fixture};
use ratio::interp::prompt::{Message, Part, Rendered, Role};
use ratio::{CancelToken, Labels, Limits, MemoryRegistry, PackageId, RelPath, Source, Value};

// ---- support ----

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a scripted model is sent: each request's messages as one text.
type Seen = Arc<Mutex<Vec<String>>>;

/// A model endpoint whose reply is a function of the request's text.
struct Scripted {
    seen: Seen,
    reply: Box<dyn Fn(&str) -> String + Send + Sync>,
}

impl std::fmt::Debug for Scripted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scripted")
    }
}

impl ChatClient for Scripted {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        let text: Vec<String> = request
            .messages
            .iter()
            .map(|m| m.to_wire().to_string())
            .collect();
        let text = text.join("\n");
        let reply = (self.reply)(&text);
        lock(&self.seen).push(text);
        Box::pin(async move {
            on_text(&reply);
            Ok(Completion {
                text: reply,
                ..Completion::default()
            })
        })
    }
}

fn scripted(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> (Arc<Scripted>, Seen) {
    let seen: Seen = Arc::default();
    let client = Arc::new(Scripted {
        seen: Arc::clone(&seen),
        reply: Box::new(reply),
    });
    (client, seen)
}

/// Consul's replies for a clean review: every method finds nothing.
fn consul_reply(request: &str) -> String {
    if request.contains("Copy out what can be re-checked") {
        r#"{"arithmetic": []}"#.to_owned()
    } else if request.contains("Copy out each claim") {
        r#"{"claims": []}"#.to_owned()
    } else if request.contains("Name the strongest alternative") {
        "none".to_owned()
    } else {
        r#"{"findings": []}"#.to_owned()
    }
}

fn entry(name: &str, client: Arc<dyn ChatClient>, location: Location, card: Card) -> ModelEntry {
    let mut clients = imperium_engine::ChatClients::default();
    let served: Arc<dyn imperium_engine::ChatClient> = client;
    clients.register("scripted", move |_http, _endpoint| Arc::clone(&served));
    let runtime = Arc::new(imperium_engine::ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        None,
    ));
    let model = imperium_engine::ResolvedModel {
        spec: format!("eval:{name}-model"),
        endpoint: imperium_engine::Endpoint {
            base_url: "http://unreachable.invalid/v1".into(),
            api_key: None,
        },
        model: format!("{name}-model"),
        pricing: None,
        local: false,
        context_window: None,
        kind: "scripted".into(),
        reasoning: None,
    };
    let mut entry = ModelEntry::new(name, model, runtime, card);
    entry.location = location;
    entry
}

fn local_card() -> Card {
    Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local: true,
        structured: ratio::host::Structured::None,
        logprobs: false,
        thinking_cap: false,
        reasoning_stream: false,
    }
}

/// The session's scope for a headless root turn: the main conversation, no one attending.
fn session_scope() -> Scope {
    let mut scope = Scope::session();
    scope.mode = Mode::Default;
    scope.attended = false;
    scope.context = ratio::frame::Context::Main;
    scope
}

fn harnesses_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses")
}

fn add_dir(reg: &mut MemoryRegistry, name: &str, dir: &Path) {
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    for e in std::fs::read_dir(dir).expect("the package folder") {
        let p = e.expect("an entry").path();
        if p.extension().is_some_and(|x| x == "ratio") {
            let file = p.file_name().unwrap().to_str().unwrap().to_owned();
            let rel = RelPath::parse(&file).expect("a path");
            if file == "main.ratio" {
                reg.set_entry(&pkg, rel.clone());
            }
            reg.add_file(&pkg, rel, std::fs::read(&p).expect("the file"));
        }
    }
}

fn consul() -> Program {
    let mut reg = MemoryRegistry::new();
    add_dir(&mut reg, "consul", &harnesses_dir().join("consul"));
    compile(&reg, "user:consul").expect("Consul compiles")
}

fn probe(name: &str, source: &str) -> Program {
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse(name).expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    compile(&reg, &format!("user:{name}")).expect("the probe compiles")
}

fn h2_plan_message() -> String {
    let text = std::fs::read_to_string(harnesses_dir().join("consul/fixtures/h2-plan.json"))
        .expect("the H2 plan fixture");
    let task: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    task["message"].as_str().expect("a message").to_owned()
}

fn root_frame(scope: &Scope) -> FrameCtx {
    let (ledgers, node) = Ledgers::new(scope.budget, scope.width.max(1));
    FrameCtx {
        path: Arc::from("turn"),
        parent: None,
        kind: FrameKind::Entry,
        harness: Arc::from("turn"),
        scope: Arc::new(scope.clone()),
        ledgers,
        node,
        settings: Arc::new(ratio::frame::Settings::default()),
        origin: FrameOrigin::Session,
        main_system: None,
    }
}

fn effect(cancel: &CancelToken) -> EffectCtx {
    EffectCtx {
        key: EffectKey {
            frame: Arc::from("turn"),
            branch: Arc::from(""),
            site: ([0; 32], 1),
            occurrence: 0,
        },
        cancel: cancel.clone(),
        deadline: None,
        compactor: Default::default(),
    }
}

fn op(builtin: &str, args: Vec<(&str, Value)>) -> Operation {
    Operation {
        family: OpFamily::of(builtin),
        builtin: Arc::from(builtin),
        args: args.into_iter().map(|(n, v)| (Arc::from(n), v)).collect(),
        secret: false,
        rendered: Vec::new(),
    }
}

fn host_with(
    rt: &tokio::runtime::Runtime,
    scope: Scope,
    models: Vec<ModelEntry>,
) -> Arc<RatioHost> {
    let mut config = HostConfig::new(rt.handle().clone(), scope);
    config.models = models;
    config.headless = true;
    RatioHost::new(config)
}

fn run(
    host: &Arc<RatioHost>,
    program: &Program,
    message: &str,
) -> imperium_engine::ratio::TurnOutcome {
    let input = TurnInput {
        message: message.to_owned(),
        index: 0,
        resumed: false,
    };
    ratio::block_on(run_turn(
        host,
        program,
        &input,
        Limits::default(),
        CancelToken::new(),
    ))
    .expect("the turn starts")
}

mod changes;
mod consul;
mod dispatch;
mod frames;
mod framing_and_journal;
mod loop_watch;
mod prompts_and_operations;
mod screenshot;
mod streams;
mod tokens_and_tapes;

use frames::{FixtureTools, call};
use prompts_and_operations::PROBE;
