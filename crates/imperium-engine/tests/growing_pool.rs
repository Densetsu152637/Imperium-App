//! A local model whose KV pool is smaller than the window its agents plan with: a refusal at the
//! size of the pool is answered with a larger pool and the same conversation, not a compaction;
//! calls that reserve the whole context say how much they read; and a window that really changes
//! is told once. The local runtime and the model are fakes.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::{
    AcquireFuture, Availability, FunctionCall, LocalLease, LocalModels, LocalRequest, ToolCall,
    Usage,
};
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{
    ChatClient, ChatClients, ResolvedModel, Session, SessionConfig, SessionOptions,
};
use imperium_models::{
    ChatFuture, ChatRequest, Completion, Endpoint, ModelError, TokenFuture, Tokenizer,
};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::{Card, Structured};
use ratio::{MemoryRegistry, PackageId, PackageName, RelPath, Source};
use serde_json::Value;
use tokio::sync::broadcast::Receiver;

/// The window agents plan with.
const WINDOW: u64 = 65_536;
/// The pool the server starts with.
const POOL: u64 = 20_736;
/// What the server counts for the marker in a message, far more than the engine estimates.
const DENSE_TOKENS: u64 = 20_000;

/// A runtime that grows its server's pool to the window for a call that does not fit it.
#[derive(Debug)]
struct Runtime {
    window: Arc<AtomicU64>,
    pool: Arc<AtomicU64>,
    requests: Mutex<Vec<LocalRequest>>,
}

impl Runtime {
    fn new(window: u64) -> Arc<Self> {
        Arc::new(Runtime {
            window: Arc::new(AtomicU64::new(window)),
            pool: Arc::new(AtomicU64::new(POOL)),
            requests: Mutex::default(),
        })
    }

    fn requests(&self) -> Vec<LocalRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Fits
    }

    fn has_model(&self, model: &str) -> bool {
        model == "m"
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        Some(self.window.load(Ordering::SeqCst))
    }

    fn pool_grows(&self, _model: &str) -> bool {
        true
    }

    fn context_refused(&self, _model: &str, limit: u64, _prompt: Option<u64>) -> bool {
        limit < self.window.load(Ordering::SeqCst)
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        _holder: &'a str,
        request: LocalRequest,
    ) -> AcquireFuture<'a> {
        self.requests.lock().unwrap().push(request);
        let reads = request.prompt_tokens.or(request.expected_prompt);
        if u64::from(reads.unwrap_or(0)) > self.pool.load(Ordering::SeqCst) {
            self.pool
                .store(self.window.load(Ordering::SeqCst), Ordering::SeqCst);
        }
        // Another server each time the pool changes, as after a restart.
        let url = format!("http://pool-{}/v1", self.pool.load(Ordering::SeqCst));
        Box::pin(async move { Ok(LocalLease::new(url, Some(0), Some(4_096), ())) })
    }
}

/// What the model's servers did, over their restarts.
#[derive(Debug, Default)]
struct Script {
    refusals: AtomicUsize,
    summaries: AtomicUsize,
    /// Whether the server counts tokens when asked.
    tokenizes: bool,
    /// The window there is once the next reply is given, which then calls a tool, so its turn goes
    /// on; 0 for a reply that ends the turn.
    window_after: AtomicU64,
}

/// One server of the model.
#[derive(Debug)]
struct Server {
    root: String,
    pool: Arc<AtomicU64>,
    window: Arc<AtomicU64>,
    script: Arc<Script>,
}

fn tokens(text: &str) -> u64 {
    text.len() as u64 / 4
}

impl ChatClient for Server {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let text = serde_json::to_string(request.messages).unwrap_or_default();
            let summarising = text.contains("You summarise");
            let refused_before = self.script.refusals.load(Ordering::SeqCst) > 0;
            let dense = text.contains("DENSE") && !refused_before && !summarising;
            let counted = tokens(&text) + if dense { DENSE_TOKENS } else { 0 };
            let pool = self.pool.load(Ordering::SeqCst);
            if counted > pool {
                self.script.refusals.fetch_add(1, Ordering::SeqCst);
                return Err(ModelError::Status {
                    status: 400,
                    body: format!(
                        "{{\"error\":{{\"code\":400,\"message\":\"request ({counted} tokens) exceeds the available context size ({pool} tokens), try increasing it\",\"type\":\"exceed_context_size_error\",\"n_prompt_tokens\":{counted},\"n_ctx\":{pool}}}}}"
                    ),
                    retry_after_s: None,
                });
            }
            let reply = if summarising {
                self.script.summaries.fetch_add(1, Ordering::SeqCst);
                "Summary: the user pasted long notes."
            } else {
                "done"
            };
            let window_after = self.script.window_after.swap(0, Ordering::SeqCst);
            let mut tool_calls = Vec::new();
            if window_after > 0 {
                self.window.store(window_after, Ordering::SeqCst);
                tool_calls.push(ToolCall {
                    id: "c1".into(),
                    kind: "function".into(),
                    function: FunctionCall {
                        name: "no_such_tool".into(),
                        arguments: "{}".into(),
                    },
                });
            }
            on_text(reply);
            Ok(Completion {
                text: reply.into(),
                tool_calls,
                usage: Some(Usage {
                    prompt_tokens: counted,
                    completion_tokens: 1,
                    cached_tokens: 0,
                    cache_write_tokens: 0,
                    charged: None,
                    cost_unknown: false,
                }),
                finish_reason: Some("stop".into()),
                ..Completion::default()
            })
        })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        self.script.tokenizes.then_some(self as &dyn Tokenizer)
    }
}

impl Tokenizer for Server {
    fn server(&self) -> &str {
        &self.root
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async move { Ok(tokens(text)) })
    }

    fn template_tokens<'a>(&'a self, _: &'a Value, _: &'a [Value]) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(0) })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(async { Ok(Some(self.pool.load(Ordering::SeqCst))) })
    }
}

fn start(runtime: &Arc<Runtime>, script: &Arc<Script>, dir: &std::path::Path) -> Session {
    start_with(runtime, script, dir, SessionOptions::default())
}

/// [`start`], with every turn run by a Ratio harness.
fn start_ratio(runtime: &Arc<Runtime>, script: &Arc<Script>, dir: &std::path::Path) -> Session {
    let harness = Harness {
        program: model_loop(),
        source: "user".into(),
        aliases: Default::default(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap: None,
        card: Card {
            max_output: Some(4_000),
            window: Some(WINDOW),
            prices: None,
            local: true,
            structured: Structured::None,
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
    };
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(harness)),
        ..SessionOptions::default()
    };
    start_with(runtime, script, dir, options)
}

/// A harness that calls the model until it answers with no tool call.
fn model_loop() -> Program {
    let source = r#"meta { name: "window_probe", version: "0.1.0", description: "window test loop" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  loop {
    let reply = model.chat(conv)
    if list.is_empty(reply.tool_calls) {
      break { text: reply.text, status: ReplyStatus.done }
    }
    let results = tools.dispatch_all(conv, reply.tool_calls)
  }
}
"#;
    let mut registry = MemoryRegistry::new();
    let name = PackageName::parse("window_probe").expect("a package name");
    let package = PackageId::new(Source::User, name);
    let path = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, path.clone());
    registry.add_file(&package, path, source.as_bytes().to_vec());
    match compile(&registry, "user:window_probe") {
        Ok(program) => program,
        Err(error) => panic!("the loop does not compile: {error:?}"),
    }
}

fn start_with(
    runtime: &Arc<Runtime>,
    script: &Arc<Script>,
    dir: &std::path::Path,
    options: SessionOptions,
) -> Session {
    let model = ResolvedModel {
        spec: "llamacpp:m".into(),
        endpoint: Endpoint {
            base_url: String::new(),
            api_key: None,
        },
        model: "m".into(),
        pricing: None,
        local: true,
        context_window: None,
        kind: "scripted".into(),
        reasoning: None,
    };
    let mut clients = ChatClients::default();
    let (pool, shared) = (Arc::clone(&runtime.pool), Arc::clone(script));
    let window = Arc::clone(&runtime.window);
    clients.register("scripted", move |_http, endpoint| {
        Arc::new(Server {
            root: endpoint.base_url,
            pool: Arc::clone(&pool),
            window: Arc::clone(&window),
            script: Arc::clone(&shared),
        }) as Arc<dyn ChatClient>
    });
    let local: Arc<dyn LocalModels> = runtime.clone();
    let config = SessionConfig {
        id: "growing".into(),
        workspace: Workspace::new(dir).unwrap(),
        model: Some(model),
        catalog: Vec::new(),
        clients,
        routing: imperium_config::RoutingSettings::default(),
        local: Some(local),
        tools: Vec::new(),
        notices: Vec::new(),
        extensions: Default::default(),
        memory: None,
        context: None,
        enforce: imperium_config::Enforce::Warn,
        pre_approved: Vec::new(),
        launcher: None,
        resume: false,
        resume_policy: imperium_engine::default_resume_policy(),
        instructions: None,
        personality: None,
        max_steps: 8,
        loop_guard: Default::default(),
        background: None,
        checkpoints: None,
        budget_gate: None,
        auto_compact: false,
        auto_compact_at: Some(0.85),
        attended: true,
        attachments: Default::default(),
        auto_permissions: Default::default(),
        harness: imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        keep_agent_state: true,
        effort: Default::default(),
        knowledge: Default::default(),
        journal_path: dir.join("journal.jsonl"),
    };
    Session::spawn_with(config, options).unwrap()
}

/// Sends `text` and returns every event up to the end of the turn.
async fn run_turn(
    session: &Session,
    events: &mut Receiver<AgentEvent>,
    text: String,
) -> Vec<SessionEvent> {
    session.send(text).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        let done = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn completed(seen: &[SessionEvent]) -> bool {
    matches!(seen.last(), Some(SessionEvent::TurnCompleted { .. }))
}

fn compacted(seen: &[SessionEvent]) -> bool {
    seen.iter()
        .any(|event| matches!(event, SessionEvent::ContextCompacted { .. }))
}

/// The window and the server's pool of the last breakdown in `seen`.
fn sizes(seen: &[SessionEvent]) -> (Option<u64>, Option<u64>) {
    seen.iter()
        .rev()
        .find_map(|event| match event {
            SessionEvent::ContextBreakdown {
                context_window,
                allocated_context,
                ..
            } => Some((*context_window, *allocated_context)),
            _ => None,
        })
        .expect("a breakdown")
}

fn window_notices(seen: &[SessionEvent]) -> Vec<&str> {
    seen.iter()
        .filter_map(|event| match event {
            SessionEvent::Notice { message } if message.starts_with("The context window of") => {
                Some(message.as_str())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_refusal_at_the_pool_size_is_sent_again_to_a_larger_pool_with_nothing_left_out() {
    let runtime = Runtime::new(WINDOW);
    let script = Arc::new(Script {
        tokenizes: true,
        ..Script::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    let first = run_turn(&session, &mut events, "word ".repeat(5_000)).await;
    assert!(completed(&first), "{first:?}");
    assert_eq!(
        sizes(&first),
        (Some(WINDOW), Some(POOL)),
        "the window and the pool are separate numbers"
    );
    let asked_before = runtime.requests().len();
    let seen = run_turn(&session, &mut events, "DENSE".into()).await;

    assert!(completed(&seen), "{seen:?}");
    assert_eq!(script.refusals.load(Ordering::SeqCst), 1, "refused once");
    assert_eq!(script.summaries.load(Ordering::SeqCst), 0);
    assert!(!compacted(&seen), "nothing is left out: {seen:?}");
    let resent = runtime.requests()[asked_before..]
        .iter()
        .filter_map(|request| request.prompt_tokens)
        .max()
        .unwrap();
    assert!(
        u64::from(resent) > POOL,
        "the reservation follows the server's count: {resent}"
    );
    assert_eq!(sizes(&seen), (Some(WINDOW), Some(WINDOW)));
    assert!(
        window_notices(&seen).is_empty(),
        "a pool change is no window change"
    );
}

#[tokio::test]
async fn a_refusal_at_the_ceiling_compacts_and_every_whole_reservation_says_what_it_reads() {
    let runtime = Runtime::new(POOL);
    let script = Arc::new(Script::default());
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    let words = "word ".repeat(5_000);
    run_turn(&session, &mut events, words.clone()).await;
    let seen = run_turn(&session, &mut events, "DENSE".into()).await;

    assert!(completed(&seen), "{seen:?}");
    assert_eq!(script.refusals.load(Ordering::SeqCst), 1);
    assert!(compacted(&seen), "{seen:?}");
    // Measuring the conversation and summarising it reserve the whole context: a pool below the
    // window has to know what they read.
    let whole: Vec<u32> = runtime
        .requests()
        .iter()
        .filter(|request| request.prompt_tokens.is_none())
        .map(|request| request.expected_prompt.expect("an expected prompt"))
        .collect();
    assert!(whole.len() >= 2, "{whole:?}");
    assert!(
        whole
            .iter()
            .any(|&reads| u64::from(reads) >= tokens(&words) / 2),
        "{whole:?}"
    );
}

#[tokio::test]
async fn a_window_that_really_changes_is_told_once_each_way() {
    let runtime = Runtime::new(WINDOW);
    let script = Arc::new(Script::default());
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    let mut told = Vec::new();
    for window in [WINDOW, WINDOW, 40_000, 40_000, WINDOW, WINDOW] {
        runtime.window.store(window, Ordering::SeqCst);
        let seen = run_turn(&session, &mut events, "hello".into()).await;
        assert!(completed(&seen), "{seen:?}");
        told.extend(window_notices(&seen).into_iter().map(str::to_string));
    }
    assert_eq!(
        told,
        [
            "The context window of m is now 40000 tokens (was 65536), because of the memory free now.",
            "The context window of m is now 65536 tokens (was 40000), because of the memory free now.",
        ]
    );
}

/// A Ratio harness's turn tells it as well: before it starts, and before the next request when the
/// window changes between two of its own.
#[tokio::test]
async fn a_ratio_turn_tells_a_window_that_changes_before_it_and_during_it() {
    let runtime = Runtime::new(WINDOW);
    let script = Arc::new(Script::default());
    let dir = tempfile::tempdir().unwrap();
    let session = start_ratio(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    let mut told = Vec::new();
    // The window before each turn, and after its first reply (0 for no change).
    for (before, after) in [(WINDOW, 0), (40_000, 0), (40_000, 50_000), (50_000, 0)] {
        runtime.window.store(before, Ordering::SeqCst);
        script.window_after.store(after, Ordering::SeqCst);
        let seen = run_turn(&session, &mut events, "hello".into()).await;
        assert!(completed(&seen), "{seen:?}");
        told.push(window_notices(&seen).join(" "));
    }
    assert_eq!(
        told,
        [
            "",
            "The context window of m is now 40000 tokens (was 65536), because of the memory free now.",
            "The context window of m is now 50000 tokens (was 40000), because of the memory free now.",
            "",
        ]
    );
}
