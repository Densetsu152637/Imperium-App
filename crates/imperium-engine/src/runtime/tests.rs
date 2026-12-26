//! The runtime's contract: a lease per local call, wait events, withdrawal on cancel, the
//! endpoint backend, and the accounting after a call.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use imperium_api::{
    AcquireFuture, Availability, BillingCurrency, Charged, LocalRequest, LocalWait, Priority,
};
use imperium_models::{
    ChatFuture, ChatRequest, CloudFailure, CloudFailureKind, Completion, Endpoint, TokenFuture,
    Tokenizer,
};
use serde_json::Value;

use super::*;

fn model(local: bool, kind: &str) -> ResolvedModel {
    ResolvedModel {
        spec: format!("e:{kind}"),
        endpoint: Endpoint {
            base_url: "http://unreachable.invalid/v1".into(),
            api_key: None,
        },
        model: "m".into(),
        pricing: None,
        local,
        context_window: None,
        kind: kind.into(),
        reasoning: None,
    }
}

fn spec<'a>(model: &'a ResolvedModel, holder: &'a str, uncapped: bool) -> CallSpec<'a> {
    CallSpec {
        model,
        holder,
        prompt_tokens: Some(100),
        uncapped,
        extra_reply: 0,
        expected_prompt: None,
        priority: Priority::Background,
        agent: "root",
    }
}

fn silent(_: SessionEvent) {}

/// A local runtime that counts what it hands out and what is held, and records each request.
#[derive(Debug, Default)]
struct Fake {
    acquired: AtomicUsize,
    held: Arc<AtomicUsize>,
    pending: Arc<AtomicUsize>,
    requests: Mutex<Vec<(String, LocalRequest)>>,
    /// Every slot is busy until this is set.
    crowded: AtomicBool,
    throughput: Mutex<Vec<(String, u64)>>,
    dropped: Mutex<Vec<String>>,
}

/// Counts a lease as held until it is dropped.
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Counts an acquisition as pending until its future is dropped or finishes.
struct Pending(Arc<AtomicUsize>);

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl LocalModels for Fake {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        holder: &'a str,
        request: LocalRequest,
    ) -> AcquireFuture<'a> {
        self.requests
            .lock()
            .unwrap()
            .push((holder.to_string(), request));
        self.pending.fetch_add(1, Ordering::SeqCst);
        let pending = Pending(Arc::clone(&self.pending));
        Box::pin(async move {
            let _pending = pending;
            while self.crowded.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let n = self.acquired.fetch_add(1, Ordering::SeqCst) as u32;
            self.held.fetch_add(1, Ordering::SeqCst);
            let max_tokens = (!request.uncapped).then_some(512);
            Ok(LocalLease::new(
                "http://fake/v1".into(),
                Some(n),
                max_tokens,
                Held(Arc::clone(&self.held)),
            )
            .with_wait(Duration::from_millis(7)))
        })
    }

    fn wait_reason(&self, _holder: &str) -> Option<LocalWait> {
        self.crowded
            .load(Ordering::SeqCst)
            .then_some(LocalWait::Slot)
    }

    fn slots_in_use(&self, _model: &str) -> Option<u32> {
        Some(3)
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        Some(16_384)
    }

    fn slots(&self, _model: &str) -> Option<u32> {
        Some(4)
    }

    fn drop_saved(&self, holder: &str) {
        self.dropped.lock().unwrap().push(holder.to_owned());
    }

    fn record_throughput(&self, model: &str, completion_tokens: u64, _generating: Duration) {
        self.throughput
            .lock()
            .unwrap()
            .push((model.to_string(), completion_tokens));
    }
}

fn runtime(fake: &Arc<Fake>) -> ModelRuntime {
    ModelRuntime::new(
        ChatClients::default(),
        reqwest::Client::new(),
        Some(Arc::clone(fake) as Arc<dyn LocalModels>),
    )
}

#[tokio::test]
async fn each_local_call_takes_its_own_lease_and_frees_it_with_the_ticket() {
    let fake = Arc::new(Fake::default());
    let runtime = runtime(&fake);
    let local = model(true, "llamacpp");

    let first = runtime
        .open(spec(&local, "s/root", false), &silent)
        .await
        .unwrap();
    assert_eq!(first.slot(), Some(0));
    assert_eq!(first.max_tokens(), Some(512));
    assert_eq!(first.queue_wait(), Some(Duration::from_millis(7)));
    assert_eq!(fake.held.load(Ordering::SeqCst), 1);
    drop(first);
    assert_eq!(
        fake.held.load(Ordering::SeqCst),
        0,
        "the ticket held the slot"
    );

    let second = runtime
        .open(spec(&local, "s/root", true), &silent)
        .await
        .unwrap();
    assert_eq!(second.slot(), Some(1), "a second call, a second lease");
    assert_eq!(
        second.max_tokens(),
        None,
        "uncapped: no reservation to send"
    );

    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let (holder, request) = &requests[0];
    assert_eq!(holder, "s/root");
    assert_eq!(request.priority, Priority::Background);
    assert_eq!(request.prompt_tokens, Some(100));
    assert!(!request.uncapped);
    assert!(requests[1].1.uncapped);
}

#[tokio::test]
async fn a_call_waiting_for_a_slot_says_why_once_and_then_proceeds() {
    let fake = Arc::new(Fake::default());
    fake.crowded.store(true, Ordering::SeqCst);
    let runtime = runtime(&fake);
    let local = model(true, "llamacpp");
    let told = Mutex::new(Vec::new());
    let release = Arc::clone(&fake);
    let emit = |event: SessionEvent| {
        if let SessionEvent::LocalModelWaiting {
            agent_id,
            reason,
            slots_in_use,
            ..
        } = event
        {
            told.lock().unwrap().push((agent_id, reason, slots_in_use));
            release.crowded.store(false, Ordering::SeqCst);
        }
    };

    let ticket = runtime
        .open(spec(&local, "s/root", false), &emit)
        .await
        .unwrap();
    assert!(ticket.slot().is_some());
    assert_eq!(
        *told.lock().unwrap(),
        [(
            "root".to_string(),
            imperium_protocol::session::LocalWaitReason::Slot,
            Some(3)
        )]
    );
}

#[tokio::test]
async fn cancelling_a_call_that_waits_withdraws_the_request_and_holds_no_lease() {
    let fake = Arc::new(Fake::default());
    fake.crowded.store(true, Ordering::SeqCst);
    let runtime = runtime(&fake);
    let local = model(true, "llamacpp");

    let waited = tokio::time::timeout(
        Duration::from_millis(100),
        runtime.open(spec(&local, "s/root", false), &silent),
    )
    .await;
    assert!(waited.is_err(), "still waiting when it was cancelled");
    assert_eq!(
        fake.pending.load(Ordering::SeqCst),
        0,
        "the request was withdrawn"
    );
    assert_eq!(fake.held.load(Ordering::SeqCst), 0);
    assert_eq!(fake.acquired.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_local_call_without_a_runtime_fails_in_words() {
    let runtime = ModelRuntime::new(ChatClients::default(), reqwest::Client::new(), None);
    let error = runtime
        .open(spec(&model(true, "llamacpp"), "h", false), &silent)
        .await
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("no llama.cpp runtime"),
        "{error}"
    );
}

#[tokio::test]
async fn an_endpoint_call_takes_no_lease_and_has_no_queue() {
    let fake = Arc::new(Fake::default());
    let runtime = runtime(&fake);
    let ticket = runtime
        .open(spec(&model(false, "openai"), "h", false), &silent)
        .await
        .unwrap();
    assert_eq!(ticket.slot(), None);
    assert_eq!(ticket.max_tokens(), None);
    assert_eq!(ticket.queue_wait(), None);
    assert!(
        fake.requests.lock().unwrap().is_empty(),
        "the runtime was not asked"
    );
    assert_eq!(fake.acquired.load(Ordering::SeqCst), 0);

    let error = runtime
        .open(spec(&model(false, "no-such-kind"), "h", false), &silent)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("no model client"), "{error}");
}

/// A client that stands in for an endpoint's server and counts words as tokens.
#[derive(Debug)]
struct Words;

impl ChatClient for Words {
    fn stream<'a>(
        &'a self,
        _request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async { Ok(Completion::default()) })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        Some(self)
    }
}

impl Tokenizer for Words {
    fn server(&self) -> &str {
        "words"
    }

    fn count_tokens<'a>(&'a self, text: &'a str) -> TokenFuture<'a, u64> {
        Box::pin(async move { Ok(text.split_whitespace().count() as u64) })
    }

    fn template_tokens<'a>(&'a self, _: &'a Value, _: &'a [Value]) -> TokenFuture<'a, u64> {
        Box::pin(async { Ok(0) })
    }

    fn context_window(&self) -> TokenFuture<'_, Option<u64>> {
        Box::pin(async { Ok(Some(1_234)) })
    }
}

#[tokio::test]
async fn an_endpoints_tokenizer_counts_and_a_local_model_is_left_to_the_estimate() {
    let mut clients = ChatClients::default();
    clients.register("words", |_http, _endpoint| {
        Arc::new(Words) as Arc<dyn ChatClient>
    });
    let fake = Arc::new(Fake::default());
    let runtime = ModelRuntime::new(
        clients,
        reqwest::Client::new(),
        Some(Arc::clone(&fake) as Arc<dyn LocalModels>),
    );
    assert_eq!(
        runtime.count_tokens(&model(false, "words"), "a b c").await,
        Some(3)
    );
    assert_eq!(
        runtime.count_tokens(&model(false, "openai"), "a b").await,
        None
    );
    assert_eq!(
        runtime.count_tokens(&model(true, "words"), "a b c").await,
        None
    );
    assert_eq!(
        fake.acquired.load(Ordering::SeqCst),
        0,
        "counting took no slot"
    );
}

#[test]
fn the_seam_support_follows_the_kind_without_a_lease() {
    let fake = Arc::new(Fake::default());
    let runtime = runtime(&fake);
    assert!(runtime.seam_support(&model(true, "llamacpp")).logprobs);
    assert_eq!(
        runtime.seam_support(&model(false, "no-such-kind")),
        SeamSupport::default()
    );
    assert_eq!(fake.acquired.load(Ordering::SeqCst), 0);
}

#[test]
fn the_window_is_the_tables_for_hosted_and_the_plan_for_local() {
    let fake = Arc::new(Fake::default());
    let runtime = runtime(&fake);
    let mut hosted = model(false, "openai");
    hosted.context_window = Some(200_000);
    assert_eq!(runtime.window(&hosted, Some(4_096)), 200_000);
    hosted.context_window = None;
    assert_eq!(runtime.window(&hosted, Some(4_096)), 4_096);
    assert_eq!(runtime.window(&hosted, None), DEFAULT_WINDOW_TOKENS);
    let mut local = model(true, "llamacpp");
    local.context_window = Some(200_000);
    assert_eq!(
        runtime.window(&local, None),
        16_384,
        "the plan beats the table"
    );
}

#[test]
fn only_a_local_calls_measured_speed_is_recorded() {
    let fake = Arc::new(Fake::default());
    let runtime = runtime(&fake);
    let usage = Usage {
        completion_tokens: 40,
        ..Usage::default()
    };
    let started = Instant::now() - Duration::from_secs(5);
    let first = Instant::now() - Duration::from_secs(2);

    let event = runtime.completed(&model(true, "llamacpp"), &usage, started, Some(first), None);
    let SessionEvent::ModelCallCompleted { model: spec, .. } = event else {
        panic!("a ModelCallCompleted");
    };
    assert_eq!(spec, "e:llamacpp");
    runtime.completed(&model(false, "openai"), &usage, started, Some(first), None);
    assert_eq!(
        *fake.throughput.lock().unwrap(),
        [("m".to_string(), 40)],
        "the hosted call is not recorded"
    );
}

#[test]
fn a_charged_failure_is_booked_and_an_uncharged_one_is_not() {
    let runtime = ModelRuntime::new(ChatClients::default(), reqwest::Client::new(), None);
    let uncharged = ModelError::Decode("cut".into());
    assert!(runtime.failed("e:m", &uncharged).is_empty());

    let failure = |charged, cost_unknown| {
        ModelError::Cloud(CloudFailure {
            kind: CloudFailureKind::ChargedConflict,
            message: "conflict".into(),
            charged,
            cost_unknown,
        })
    };
    let charged = Charged {
        micro: 1_500,
        currency: BillingCurrency::Usd,
    };
    let booked = runtime.failed("e:m", &failure(Some(charged), false));
    assert_eq!(booked.len(), 1);
    assert!(matches!(
        &booked[0],
        SessionEvent::ModelCallCompleted { cost_currency: Some(code), .. } if code == "USD"
    ));
    let unknown = runtime.failed("e:m", &failure(None, true));
    assert_eq!(unknown.len(), 2, "a call of unknown cost, and a notice");
    assert!(matches!(unknown[1], SessionEvent::Notice { .. }));
}

#[test]
fn a_streamed_window_is_shown_and_recorded() {
    let (shown, recorded) =
        generation_speed(40, Duration::from_secs(5), Some(Duration::from_secs(2)));
    assert_eq!(shown, Some(20.0));
    assert_eq!(recorded, Some(Duration::from_secs(2)));
}

#[test]
fn a_short_reply_is_shown_over_the_whole_call_but_not_recorded() {
    let (shown, recorded) =
        generation_speed(2, Duration::from_secs(10), Some(Duration::from_millis(50)));
    assert_eq!(shown, Some(0.2));
    assert_eq!(recorded, None);
    let (shown, recorded) = generation_speed(30, Duration::from_secs(3), None);
    assert_eq!(shown, Some(10.0));
    assert_eq!(recorded, None);
}

#[test]
fn the_window_falls_back_to_the_reported_one_then_to_the_default() {
    assert_eq!(effective_window(Some(8_000), false, Some(4_096)), 8_000);
    assert_eq!(effective_window(Some(8_000), true, Some(4_096)), 4_096);
    assert_eq!(effective_window(None, false, Some(16_384)), 16_384);
    assert_eq!(effective_window(None, false, None), DEFAULT_WINDOW_TOKENS);
    assert_eq!(effective_window(Some(8_000), true, None), 8_000);
}

/// Guarding and compaction use one window rule for a local model: a table value larger than
/// what the server holds is not believed, a smaller one is the user's limit.
#[test]
fn guarding_and_compaction_see_the_same_local_window() {
    for (table, planned) in [
        (Some(32_768), Some(188_370)),
        (Some(262_144), Some(188_370)),
        (None, Some(65_536)),
        (Some(8_000), None),
    ] {
        assert_eq!(
            effective_window(table, true, planned),
            local_first_window(table, planned).unwrap_or(DEFAULT_WINDOW_TOKENS)
        );
    }
    assert_eq!(effective_window(Some(32_768), true, Some(188_370)), 32_768);
}

#[tokio::test]
async fn the_pools_saved_slots_are_dropped_once_when_the_session_ends() {
    let fake = Arc::new(Fake::default());
    let runtime = runtime(&fake);
    let own = model(true, "llamacpp");
    let mut other = model(true, "llamacpp");
    other.model = "other".into();
    // 4 slots: a pool of 2 for each model.
    let turn = runtime
        .turn(&own, "s/root", true)
        .expect("a local model has holders");
    let _alias = runtime
        .turn(&other, "s/root", false)
        .expect("so does an alias");
    drop(turn);
    runtime.drop_saved_pools();
    let mut dropped = fake.dropped.lock().unwrap().clone();
    dropped.sort();
    // The agent's own holder is the agent's; every pool holder and the alias's own are dropped.
    assert_eq!(
        dropped,
        [
            "s/root/other",
            "s/root/other/p0",
            "s/root/other/p1",
            "s/root/p0",
            "s/root/p1"
        ]
    );
    runtime.drop_saved_pools();
    assert_eq!(fake.dropped.lock().unwrap().len(), 5, "dropped once");
}
