//! A local server that refuses a prompt as larger than its context ("request (N tokens) exceeds
//! the available context size (M tokens)", HTTP 400) does not fail the turn: the engine takes
//! the `n_ctx` the refusal reports as the model's window, compacts the conversation against it,
//! and sends the call again. The local runtime and the model are fakes.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::Usage;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels, LocalRequest};
use imperium_engine::{ChatClient, ChatClients, ResolvedModel, Session, SessionConfig};
use imperium_models::{
    ChatFuture, ChatRequest, Completion, Endpoint, ModelError, RequestSeam, SeamCompletion,
    SeamFuture, StreamDelta,
};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use tokio::sync::broadcast::Receiver;

/// The context the fake runtime plans its model with: the engine believes this until a refusal.
const PLANNED_CONTEXT: u64 = 65_536;
/// The context the fake server really has, as its refusal reports it.
const SERVER_CONTEXT: u64 = 20_736;
/// A request this long (in serialised characters) is more than the server holds.
const REFUSED_ABOVE_CHARS: usize = 70_000;
/// Each turn adds about 25 000 characters: two turns stay under the refusal threshold, the third
/// goes over it.
const WORDS_PER_TURN: usize = 5_000;

/// Leases carry a `max_tokens` reservation when `capped`, as the real runtime's do.
#[derive(Debug, Default)]
struct Runtime {
    capped: bool,
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Fits
    }

    fn has_model(&self, model: &str) -> bool {
        model == "m"
    }

    fn planned_context(&self, model: &str) -> Option<u64> {
        (model == "m").then_some(PLANNED_CONTEXT)
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        _holder: &'a str,
        _request: LocalRequest,
    ) -> AcquireFuture<'a> {
        let max_tokens = self.capped.then_some(512);
        Box::pin(async move {
            Ok(LocalLease::new(
                "http://fake/v1".into(),
                Some(0),
                max_tokens,
                (),
            ))
        })
    }
}

/// Refuses a long conversation the way llama.cpp does, summarises when asked to, and answers
/// everything else with "done".
#[derive(Debug, Default)]
struct Script {
    refusals: AtomicUsize,
    summaries: AtomicUsize,
    /// Of each summary call: its `max_tokens`, and whether it asked for no thinking.
    summary_limits: Mutex<Vec<(Option<u32>, bool)>>,
    answered: AtomicUsize,
    seen: Mutex<Vec<usize>>,
    /// When set, a request holding this text is refused once, whatever its length: the server
    /// counts far more tokens in it than the engine estimates.
    dense: Option<&'static str>,
}

impl ChatClient for Script {
    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        let text = serde_json::to_string(request.messages).unwrap_or_default();
        if text.contains("You summarise") {
            self.summary_limits
                .lock()
                .unwrap()
                .push((request.max_tokens, seam.thinking_off));
        }
        Box::pin(async move {
            Ok(SeamCompletion {
                completion: self.stream_deltas(request, on_delta).await?,
                ..SeamCompletion::default()
            })
        })
    }

    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let text = serde_json::to_string(request.messages).unwrap_or_default();
            let summarising = text.contains("You summarise");
            self.seen.lock().unwrap().push(text.len());
            let dense = self.dense.is_some_and(|marker| text.contains(marker))
                && self.refusals.load(Ordering::SeqCst) == 0;
            let reply = if summarising {
                self.summaries.fetch_add(1, Ordering::SeqCst);
                "Summary: the user pasted long notes."
            } else if dense || text.len() > REFUSED_ABOVE_CHARS {
                self.refusals.fetch_add(1, Ordering::SeqCst);
                return Err(ModelError::Status {
                    status: 400,
                    body: format!(
                        "{{\"error\":{{\"code\":400,\"message\":\"request (25491 tokens) exceeds the available context size ({SERVER_CONTEXT} tokens), try increasing it\",\"type\":\"exceed_context_size_error\",\"n_prompt_tokens\":25491,\"n_ctx\":{SERVER_CONTEXT}}}}}"
                    ),
                    retry_after_s: None,
                });
            } else {
                self.answered.fetch_add(1, Ordering::SeqCst);
                "done"
            };
            on_text(reply);
            Ok(Completion {
                text: reply.into(),
                usage: Some(Usage {
                    // What a real server reports: the engine sizes the context from it.
                    prompt_tokens: u64::try_from(text.len() / 4).unwrap_or(0),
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
}

fn local() -> ResolvedModel {
    ResolvedModel {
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
    }
}

fn start(runtime: &Arc<Runtime>, script: &Arc<Script>, dir: &std::path::Path) -> Session {
    let model = local();
    let mut clients = ChatClients::default();
    let shared = Arc::clone(script);
    clients.register("scripted", move |_http, _endpoint| {
        Arc::clone(&shared) as Arc<dyn ChatClient>
    });
    let local: Arc<dyn LocalModels> = runtime.clone();
    Session::spawn(SessionConfig {
        model: Some(model),
        clients,
        local: Some(local),
        max_steps: 8,
        auto_compact_at: Some(0.85),
        harness: imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        ..common::session_config(
            "overflow".into(),
            Workspace::new(dir).unwrap(),
            dir.join("journal.jsonl"),
        )
    })
    .unwrap()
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

#[tokio::test]
async fn a_context_overflow_refusal_compacts_to_the_servers_window_and_sends_again() {
    let (runtime, script) = (Arc::new(Runtime::default()), Arc::new(Script::default()));
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    // Two turns that fit; the third grows the conversation past the server's context.
    for round in 0..2 {
        let seen = run_turn(
            &session,
            &mut events,
            format!("{round} {}", "word ".repeat(WORDS_PER_TURN)),
        )
        .await;
        assert!(matches!(
            seen.last(),
            Some(SessionEvent::TurnCompleted { .. })
        ));
    }
    assert_eq!(script.refusals.load(Ordering::SeqCst), 0);
    let seen = run_turn(
        &session,
        &mut events,
        format!("2 {}", "word ".repeat(WORDS_PER_TURN)),
    )
    .await;

    assert!(
        matches!(seen.last(), Some(SessionEvent::TurnCompleted { .. })),
        "the turn recovers: {seen:?}"
    );
    assert_eq!(script.refusals.load(Ordering::SeqCst), 1, "refused once");
    assert_eq!(script.summaries.load(Ordering::SeqCst), 1, "then compacted");
    assert_eq!(script.answered.load(Ordering::SeqCst), 3, "then sent again");
    // The lease carried no cap, so the summary's own is what keeps it from the whole context.
    assert_eq!(
        *script.summary_limits.lock().unwrap(),
        [(Some(4_096), true)],
        "a local summary is capped and written without thinking"
    );
    // The window the compaction planned with is the server's, not the planned 65536.
    let budget = seen.iter().find_map(|event| match event {
        SessionEvent::ContextCompacted { budget, .. } => Some(*budget),
        _ => None,
    });
    let budget = budget.expect("the conversation was compacted");
    assert!(budget < SERVER_CONTEXT, "budget {budget} follows n_ctx");
    assert!(seen.iter().any(|event| matches!(
        event,
        SessionEvent::Notice { message } if message.contains("20736 tokens")
    )));
}

#[tokio::test]
async fn a_capped_request_refused_as_too_large_compacts_without_an_uncapped_resend() {
    let runtime = Arc::new(Runtime { capped: true });
    let script = Arc::new(Script::default());
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    for round in 0..2 {
        run_turn(
            &session,
            &mut events,
            format!("{round} {}", "word ".repeat(WORDS_PER_TURN)),
        )
        .await;
    }
    let seen = run_turn(
        &session,
        &mut events,
        format!("2 {}", "word ".repeat(WORDS_PER_TURN)),
    )
    .await;

    assert!(
        matches!(seen.last(), Some(SessionEvent::TurnCompleted { .. })),
        "the turn recovers: {seen:?}"
    );
    assert_eq!(script.refusals.load(Ordering::SeqCst), 1, "refused once");
    assert_eq!(script.summaries.load(Ordering::SeqCst), 1, "then compacted");
    assert!(
        !seen.iter().any(|event| matches!(
            event,
            SessionEvent::Notice { message } if message.contains("KV pool was full")
        )),
        "no uncapped resend: {seen:?}"
    );
}

#[tokio::test]
async fn a_refused_prompt_the_engine_underestimated_still_compacts_and_is_sent_again() {
    let runtime = Arc::new(Runtime::default());
    let script = Arc::new(Script {
        dense: Some("DENSE"),
        ..Script::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();

    // One turn, well under the compaction trigger by the engine's own count.
    run_turn(
        &session,
        &mut events,
        format!("0 {}", "word ".repeat(WORDS_PER_TURN)),
    )
    .await;
    // A short message the engine estimates at next to nothing, and the server at 25491 tokens
    // with what came before it.
    let seen = run_turn(&session, &mut events, "DENSE".into()).await;

    assert!(
        matches!(seen.last(), Some(SessionEvent::TurnCompleted { .. })),
        "the turn recovers: {seen:?}"
    );
    assert_eq!(script.refusals.load(Ordering::SeqCst), 1, "refused once");
    assert!(
        seen.iter()
            .any(|event| matches!(event, SessionEvent::ContextCompacted { .. })),
        "then compacted: {seen:?}"
    );
    assert_eq!(script.answered.load(Ordering::SeqCst), 2, "then sent again");
}
