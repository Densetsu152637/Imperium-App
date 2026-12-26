//! RatioHost stage 2: conversations (handles, forks, rollback within the turn, the chained
//! digest, labels), `chat`, the main system prompt, deadlines as request timeouts and the model
//! request seam, against a scripted endpoint.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use imperium_engine::ratio::{
    CallDone, ConvMessage, Conversations, HostConfig, ModelEntry, Observer, Program, RatioHost,
    TurnInput, chain, compile, run_turn,
};
use imperium_models::{
    ChatClient, ChatFuture, ChatRequest, Completion, Enforced, RequestSeam, SamplingFields,
    SeamCompletion, SeamFuture, SeamSupport, StreamDelta, TokenLogprob,
};
use ratio::frame::{
    Card, Context, FrameCtx, FrameKind, FrameOrigin, Ledgers, Location, MainSystem, Mode, Scope,
    Structured,
};
use ratio::host::{
    ChatRequest as RatioChat, ConvId, ConvSelector, EffectCtx, EffectKey, Host, HostError,
    ModelRef, ModelRequest, OpFamily, Operation,
};
use ratio::interp::prompt::{Message, Part, Rendered, Role};
use ratio::{CancelToken, Labels, Limits, MemoryRegistry, PackageId, RelPath, Source, Value};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

/// What the endpoint was sent: the messages as (role, content) and the seam.
#[derive(Clone, Debug)]
struct Call {
    messages: Vec<(String, String)>,
    seam: RequestSeam,
}

/// A scripted endpoint that records every request and answers `reply`.
#[derive(Debug)]
struct Endpoint {
    calls: Mutex<Vec<Call>>,
    reply: String,
    support: SeamSupport,
    logprobs: Option<Vec<TokenLogprob>>,
    hang: bool,
}

fn endpoint(support: SeamSupport) -> Arc<Endpoint> {
    Arc::new(Endpoint {
        calls: Mutex::new(Vec::new()),
        reply: "hello".to_owned(),
        support,
        logprobs: None,
        hang: false,
    })
}

impl Endpoint {
    fn record(&self, request: &ChatRequest<'_>, seam: &RequestSeam) {
        let messages = request
            .messages
            .iter()
            .map(|m| {
                let wire = m.to_wire();
                (
                    wire["role"].as_str().unwrap_or_default().to_owned(),
                    wire["content"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        lock(&self.calls).push(Call {
            messages,
            seam: seam.clone(),
        });
    }

    fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }
}

impl ChatClient for Endpoint {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        self.record(&request, &RequestSeam::default());
        Box::pin(async move {
            on_text(&self.reply);
            Ok(Completion {
                text: self.reply.clone(),
                ..Completion::default()
            })
        })
    }

    fn seam_support(&self) -> SeamSupport {
        self.support
    }

    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        self.record(&request, seam);
        Box::pin(async move {
            if self.hang {
                std::future::pending::<()>().await;
            }
            on_delta(StreamDelta::Text(&self.reply));
            Ok(SeamCompletion {
                completion: Completion {
                    text: self.reply.clone(),
                    ..Completion::default()
                },
                logprobs: self.logprobs.clone(),
                enforced: self.support.schema.filter(|_| seam.schema.is_some()),
                effort: None,
                effort_fitted: false,
            })
        })
    }
}

fn card(structured: Structured, logprobs: bool, local: bool) -> Card {
    Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: Some(ratio::frame::Prices {
            input: 0,
            output: 0,
        }),
        local,
        structured,
        logprobs,
        thinking_cap: false,
        reasoning_stream: false,
    }
}

fn entry(spec: &str, client: Arc<Endpoint>, location: Location, card: Card) -> ModelEntry {
    let mut clients = imperium_engine::ChatClients::default();
    let served: Arc<dyn imperium_engine::ChatClient> = client;
    clients.register("scripted", move |_http, _endpoint| Arc::clone(&served));
    let runtime = Arc::new(imperium_engine::ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        None,
    ));
    let model = imperium_engine::ResolvedModel {
        spec: spec.to_owned(),
        endpoint: imperium_engine::Endpoint {
            base_url: "http://unreachable.invalid/v1".into(),
            api_key: None,
        },
        model: "m".to_owned(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "scripted".into(),
        reasoning: None,
    };
    let mut entry = ModelEntry::new("default", model, runtime, card);
    entry.location = location;
    entry
}

fn scope() -> Scope {
    let mut scope = Scope::session();
    scope.mode = Mode::Default;
    scope.attended = false;
    scope.context = Context::Main;
    scope
}

fn new_host(rt: &tokio::runtime::Runtime, models: Vec<ModelEntry>) -> Arc<RatioHost> {
    host_config(rt, models, |_| {})
}

fn host_config(
    rt: &tokio::runtime::Runtime,
    models: Vec<ModelEntry>,
    set: impl FnOnce(&mut HostConfig),
) -> Arc<RatioHost> {
    let mut config = HostConfig::new(rt.handle().clone(), scope());
    config.models = models;
    config.system_default = "ENGINE PROMPT".to_owned();
    config.entry_may_replace = true;
    set(&mut config);
    RatioHost::new(config)
}

fn frame(path: &str, main_system: Option<MainSystem>) -> FrameCtx {
    let scope = scope();
    let (ledgers, node) = Ledgers::new(scope.budget, scope.width.max(1));
    FrameCtx {
        path: Arc::from(path),
        parent: None,
        kind: FrameKind::Entry,
        harness: Arc::from("turn"),
        scope: Arc::new(scope),
        ledgers,
        node,
        settings: Arc::new(ratio::frame::Settings::default()),
        origin: FrameOrigin::Session,
        main_system,
    }
}

fn effect(deadline: Option<Instant>) -> EffectCtx {
    EffectCtx {
        key: EffectKey {
            frame: Arc::from("turn"),
            branch: Arc::from(""),
            site: ([0; 32], 1),
            occurrence: 0,
        },
        cancel: CancelToken::new(),
        deadline,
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

fn operate(host: &Arc<RatioHost>, op: Operation) -> Result<Value, HostError> {
    ratio::block_on(Arc::clone(host).operate(frame("turn", None), effect(None), op))
}

fn turn(message: &str) -> Value {
    Value::record(vec![
        ("message", Value::text(message)),
        ("payloads", Value::list(Vec::new()).unwrap()),
        ("attachments", Value::list(Vec::new()).unwrap()),
        ("index", Value::int(0)),
        ("resumed", Value::bool(false)),
    ])
    .unwrap()
}

fn chat_request() -> RatioChat {
    RatioChat {
        builtin: Arc::from("model.chat"),
        model: None,
        max_tokens: None,
        options: Vec::new(),
        instructions: None,
        schema: None,
        require_schema: false,
        attempt: 0,
        secret: false,
        tools: None,
        thinking_cap: None,
        ratio_tools: Vec::new(),
    }
}

fn chat(
    host: &Arc<RatioHost>,
    path: &str,
    conv: i64,
    req: RatioChat,
) -> Result<ratio::host::ModelResponse, HostError> {
    ratio::block_on(Arc::clone(host).chat(
        frame(path, None),
        effect(None),
        ConvId(conv as u64),
        req,
    ))
}

fn append_turn(host: &Arc<RatioHost>, message: &str) {
    operate(
        host,
        op(
            "context.append_turn",
            vec![("conv", Value::int(1)), ("turn", turn(message))],
        ),
    )
    .expect("the turn is appended");
}

mod chat;
mod digest;
mod frames;
mod labels;
mod seam;

use chat::{CHAT_APPEND, probe};
