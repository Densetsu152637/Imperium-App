//! Ratio's model calls go through the model runtime: a hosted call reports the runtime's
//! `ModelCallCompleted` once, a charged conflict is booked and sent once more without repeating
//! deltas, a model of the session's own is called at its own endpoint, and a local model is
//! refused before anything is admitted or sent.

use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context as TaskContext, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

use imperium_api::{BillingCurrency, Charged, Priority};
use imperium_engine::ratio::{HostConfig, LastUsage, ModelEntry, RatioHost, UsageSink};
use imperium_engine::{ChatClient, ChatClients, Endpoint, ModelRuntime, ResolvedModel};
use imperium_models::{
    ChatFuture, ChatRequest, CloudFailure, CloudFailureKind, Completion, ModelError,
};
use imperium_protocol::session::SessionEvent;
use ratio::frame::{
    Card, Context, FrameCtx, FrameKind, FrameOrigin, Ledgers, Mode, Scope, Settings, Structured,
};
use ratio::host::{
    EffectCtx, EffectKey, Host, HostError, ModelRef, ModelRequest, ModelStream, StreamItem,
};
use ratio::interp::prompt::{Message, Part, Rendered, Role};
use ratio::{CancelToken, Labels};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

fn scope() -> Scope {
    let mut scope = Scope::session();
    scope.mode = Mode::Default;
    scope.attended = false;
    scope.context = Context::Main;
    scope
}

fn frame(scope: &Scope) -> FrameCtx {
    let (ledgers, node) = Ledgers::new(scope.budget, scope.width.max(1));
    FrameCtx {
        path: Arc::from("turn"),
        parent: None,
        kind: FrameKind::Entry,
        harness: Arc::from("turn"),
        scope: Arc::new(scope.clone()),
        ledgers,
        node,
        settings: Arc::new(Settings::default()),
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

fn request(model: &str) -> ModelRequest {
    let part = |text: &str, trusted: bool| Part {
        section: if trusted { "system" } else { "data" },
        text: text.to_owned(),
        trusted,
        labels: Labels::NONE,
        image: None,
    };
    ModelRequest {
        builtin: Arc::from("model.stream"),
        model: ModelRef(Arc::from(model)),
        rendered: Arc::new(Rendered {
            system: vec![part("Answer.", true)],
            messages: vec![Message {
                role: Role::User,
                parts: vec![part("The question.", false)],
            }],
        }),
        max_tokens: None,
        options: Vec::new(),
        schema: None,
        attempt: 0,
        temperature: None,
        logprobs: false,
        raw: false,
        secret: false,
        thinking_cap: None,
        require_schema: false,
        loop_watch: None,
    }
}

/// How long one stream may take to end before its test fails.
const DRAIN_DEADLINE: Duration = Duration::from_secs(30);

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Reads the stream to its end: the deltas it delivered and how it ended. Panics when it has
/// not ended within [`DRAIN_DEADLINE`], so a hang fails with the test's name.
fn drain(stream: &mut Box<dyn ModelStream>) -> (Vec<String>, StreamItem) {
    let deadline = Instant::now() + DRAIN_DEADLINE;
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    let mut deltas = Vec::new();
    loop {
        let mut next = pin!(std::future::poll_fn(|cx| stream.poll_next(cx)));
        let item = loop {
            if let Poll::Ready(item) = next.as_mut().poll(&mut cx) {
                break item;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "the stream did not end within {DRAIN_DEADLINE:?}; deltas so far: {deltas:?}"
            );
            std::thread::park_timeout(left);
        };
        match item {
            StreamItem::Delta(text) => deltas.push(text.value),
            end => return (deltas, end),
        }
    }
}

/// An endpoint that fails its first `conflicts` calls with a charged conflict, before any text,
/// then answers `ok`.
#[derive(Debug)]
struct Gateway {
    conflicts: usize,
    calls: AtomicUsize,
    models: Mutex<Vec<String>>,
}

impl Gateway {
    fn new(conflicts: usize) -> Arc<Self> {
        Arc::new(Gateway {
            conflicts,
            calls: AtomicUsize::new(0),
            models: Mutex::new(Vec::new()),
        })
    }
}

impl ChatClient for Gateway {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        self.models
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.model.to_owned());
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if call < self.conflicts {
                return Err(ModelError::Cloud(CloudFailure {
                    kind: CloudFailureKind::ChargedConflict,
                    message: "the call was charged and lost".into(),
                    charged: Some(Charged {
                        micro: 2_000,
                        currency: BillingCurrency::Usd,
                    }),
                    cost_unknown: false,
                }));
            }
            on_text("ok");
            Ok(Completion {
                text: "ok".into(),
                ..Completion::default()
            })
        })
    }
}

fn model(spec: &str, id: &str, kind: &str, local: bool) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
        endpoint: Endpoint {
            base_url: format!("http://{kind}.invalid/v1"),
            api_key: None,
        },
        model: id.into(),
        pricing: None,
        local,
        context_window: None,
        kind: kind.into(),
        reasoning: None,
    }
}

fn card(local: bool) -> Card {
    Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local,
        structured: Structured::None,
        logprobs: false,
        thinking_cap: false,
        reasoning_stream: false,
    }
}

type Events = Arc<Mutex<Vec<SessionEvent>>>;

/// A runtime with `kinds` registered, each answered by its client, and an entry per model
/// reporting to the returned events.
fn host(
    rt: &tokio::runtime::Runtime,
    kinds: Vec<(&'static str, Arc<Gateway>)>,
    models: Vec<(&str, ResolvedModel)>,
) -> (Arc<RatioHost>, Arc<LastUsage>, Events) {
    let mut clients = ChatClients::default();
    for (kind, client) in kinds {
        let client: Arc<dyn ChatClient> = client;
        clients.register(kind, move |_http, _endpoint| Arc::clone(&client));
    }
    let runtime = Arc::new(ModelRuntime::new(clients, reqwest::Client::new(), None));
    let events: Events = Arc::default();
    let usage = Arc::new(LastUsage::default());
    let mut config = HostConfig::new(rt.handle().clone(), scope());
    config.models = models
        .into_iter()
        .map(|(name, model)| {
            let local = model.local;
            let told = Arc::clone(&events);
            ModelEntry::new(name, model, Arc::clone(&runtime), card(local)).calling_as(
                "root",
                "s/root",
                Priority::Interactive,
                Arc::new(move |event| {
                    told.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(event);
                }),
            )
        })
        .collect();
    config.usage = Some(usage.clone() as Arc<dyn UsageSink>);
    (RatioHost::new(config), usage, events)
}

mod local;

fn completed(events: &Events) -> Vec<SessionEvent> {
    events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|e| matches!(e, SessionEvent::ModelCallCompleted { .. }))
        .cloned()
        .collect()
}

#[test]
fn a_hosted_call_reports_the_runtimes_model_call_completed_once() {
    let rt = runtime();
    let client = Gateway::new(0);
    let (host, usage, events) = host(
        &rt,
        vec![("hosted", Arc::clone(&client))],
        vec![("m", model("e:m", "m-id", "hosted", false))],
    );
    let cancel = CancelToken::new();
    let mut stream = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("m"));
    let (deltas, end) = drain(&mut stream);
    assert_eq!(deltas, ["ok"]);
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");

    let told = completed(&events);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(matches!(&told[0], SessionEvent::ModelCallCompleted { model, .. } if model == "e:m"));
    assert_eq!(usage.charges().len(), 1);
}

#[test]
fn a_charged_conflict_is_booked_and_sent_once_more_without_repeating_deltas() {
    let rt = runtime();
    let client = Gateway::new(1);
    let mut priced = model("e:m", "m-id", "hosted", false);
    priced.pricing = Some(imperium_api::Pricing {
        input_usd_per_mtok: 1_000.0,
        output_usd_per_mtok: 1_000.0,
        cached_input_usd_per_mtok: None,
        cache_write_usd_per_mtok: None,
    });
    let (host, usage, events) = host(
        &rt,
        vec![("hosted", Arc::clone(&client))],
        vec![("m", priced)],
    );
    let cancel = CancelToken::new();
    let mut stream = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("m"));
    let (deltas, end) = drain(&mut stream);
    assert_eq!(deltas, ["ok"], "the reply arrives once");
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    assert_eq!(client.calls.load(Ordering::SeqCst), 2, "sent once more");
    assert_eq!(usage.charges().len(), 2, "a charge per attempt");

    // Two events in all: the gateway's charge for the lost attempt, and the answered one. The
    // lost attempt adds no estimate of its own, which a priced row would count as money twice.
    let told = completed(&events);
    assert_eq!(told.len(), 2, "{told:?}");
    let charged: Vec<_> = told
        .iter()
        .filter(|e| {
            matches!(e, SessionEvent::ModelCallCompleted { cost_currency: Some(code), .. } if code == "USD")
        })
        .collect();
    assert_eq!(charged.len(), 1, "the gateway's charge is booked once");
    assert!(matches!(
        charged[0],
        SessionEvent::ModelCallCompleted { cost_usd: Some(cost), .. } if (*cost - 0.002).abs() < 1e-9
    ));
    let priced: Vec<_> = told
        .iter()
        .filter(|e| {
            matches!(
                e,
                SessionEvent::ModelCallCompleted {
                    cost_usd: Some(_),
                    cost_currency: None,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(
        priced.len(),
        1,
        "only the answered attempt is priced: {told:?}"
    );
    let StreamItem::End(end) = end else {
        panic!("the call ends");
    };
    let charged: u64 = usage.charges().iter().map(|(_, u)| u.input_tokens).sum();
    assert_eq!(
        end.usage.input_tokens, charged,
        "the program is told of both attempts"
    );
}

#[test]
fn a_second_conflict_is_not_retried_again() {
    let rt = runtime();
    let client = Gateway::new(2);
    let (host, _usage, _events) = host(
        &rt,
        vec![("hosted", Arc::clone(&client))],
        vec![("m", model("e:m", "m-id", "hosted", false))],
    );
    let cancel = CancelToken::new();
    let mut stream = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("m"));
    let (deltas, end) = drain(&mut stream);
    assert!(deltas.is_empty());
    assert!(
        matches!(
            end,
            StreamItem::Failed(HostError::ModelFailed { .. }, Some(_))
        ),
        "{end:?}"
    );
    assert_eq!(client.calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_model_of_its_own_is_called_at_its_own_endpoint() {
    let rt = runtime();
    let run = Gateway::new(0);
    let other = Gateway::new(0);
    let (host, _usage, events) = host(
        &rt,
        vec![("run", Arc::clone(&run)), ("other", Arc::clone(&other))],
        vec![
            ("root", model("e:root", "root-id", "run", false)),
            ("big", model("o:big", "big-id", "other", false)),
        ],
    );
    let cancel = CancelToken::new();
    let mut stream = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("big"));
    let (_, end) = drain(&mut stream);
    assert!(matches!(end, StreamItem::End(_)), "{end:?}");
    assert_eq!(
        run.calls.load(Ordering::SeqCst),
        0,
        "not the run's endpoint"
    );
    assert_eq!(*other.models.lock().unwrap(), ["big-id"]);
    assert!(
        matches!(&completed(&events)[0], SessionEvent::ModelCallCompleted { model, .. } if model == "o:big")
    );
}

#[test]
fn a_local_model_without_a_runtime_is_refused_with_nothing_sent_or_spent() {
    let rt = runtime();
    let client = Gateway::new(0);
    let (host, usage, events) = host(
        &rt,
        vec![("llamacpp", Arc::clone(&client))],
        vec![("local", model("local:q", "q", "llamacpp", true))],
    );
    let cancel = CancelToken::new();
    let mut stream = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("local"));
    let (deltas, end) = drain(&mut stream);
    assert!(deltas.is_empty());
    let StreamItem::Failed(HostError::Unsupported { message }, None) = end else {
        panic!("a local model is unsupported here: {end:?}");
    };
    assert_eq!(
        message,
        "the model `local` cannot be called: no llama.cpp runtime is configured"
    );
    assert_eq!(client.calls.load(Ordering::SeqCst), 0);
    assert!(usage.charges().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[test]
fn a_call_that_could_not_be_opened_is_charged_nothing() {
    let rt = runtime();
    let (host, usage, events) = host(
        &rt,
        Vec::new(),
        vec![("m", model("e:m", "m-id", "no-such-kind", false))],
    );
    let cancel = CancelToken::new();
    let mut stream = Arc::clone(&host).stream(frame(&scope()), effect(&cancel), request("m"));
    let (deltas, end) = drain(&mut stream);
    assert!(deltas.is_empty());
    let StreamItem::Failed(HostError::ModelFailed { .. }, Some(spent)) = end else {
        panic!("a call with no client fails: {end:?}");
    };
    assert_eq!(
        (spent.input_tokens, spent.output_tokens, spent.cost),
        (0, 0, 0)
    );
    assert_eq!(usage.charges().len(), 1);
    assert_eq!(usage.charges()[0].1, spent);
    assert!(
        events.lock().unwrap().is_empty(),
        "no event for a call never sent"
    );
}
