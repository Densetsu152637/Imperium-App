//! A local model's calls reserve tokens of its KV pool: the agent estimates each prompt, sends
//! the lease's `max_tokens`, and retries a reply that its reservation cut short (or a pool
//! overflow) once without a cap. The local runtime and the model are scripted fakes.

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels, LocalRequest, LocalWait};
use imperium_api::{Effort, FunctionCall, ToolCall, Usage};
use imperium_engine::{ChatClient, ChatClients, ResolvedModel, Session, SessionConfig};
use imperium_models::{
    ChatFuture, ChatRequest, Completion, Endpoint, ModelError, RequestSeam, SeamCompletion,
    SeamFuture, StreamDelta,
};
use imperium_protocol::session::{LocalWaitReason, SessionEvent};
use imperium_tools::Workspace;

/// The `max_tokens` every capped lease carries.
const CAP: u32 = 777;

/// A loaded model that records what each call asked for.
#[derive(Debug, Default)]
struct Pool {
    requests: Mutex<Vec<LocalRequest>>,
    /// Leases carry no cap, as for a model with no output cap or a prompt that fills the context.
    never_cap: bool,
    /// The most tokens a call may think at medium effort.
    allowance: Option<u32>,
    /// The most tokens of a reply, as the runtime tells it.
    reply_cap: Option<u64>,
    /// Leases name no slot, as vLLM's.
    slotless: bool,
}

impl LocalModels for Pool {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn thinking_allowance(&self, _model: &str) -> Option<u32> {
        self.allowance
    }

    fn reply_cap(&self, _model: &str) -> Option<u64> {
        self.reply_cap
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
        Box::pin(async move {
            self.requests.lock().unwrap().push(request);
            let cap = (!request.uncapped && !self.never_cap).then_some(CAP);
            let slot = (!self.slotless).then_some(0);
            Ok(LocalLease::new("http://fake/v1".into(), slot, cap, ()))
        })
    }
}

/// Answers each request with the next scripted reply and records what it was sent.
#[derive(Debug, Default)]
struct Script {
    replies: Mutex<VecDeque<Result<Completion, ModelError>>>,
    /// The `max_tokens` and the messages (as JSON) of each request.
    seen: Mutex<Vec<(Option<u32>, String)>>,
    /// How long the de-reference rewrite call stalls before it answers.
    rewrite_stall: Duration,
    /// How many of the next calls think without end before they would answer.
    thinkers: AtomicUsize,
    /// How many calls answer from the script before the thinkers.
    think_after: usize,
    /// The effort of each request.
    efforts: Mutex<Vec<Option<Effort>>>,
    /// Whether each request switched thinking off.
    switched_off: Mutex<Vec<bool>>,
}

impl ChatClient for Script {
    fn stream_seam<'a>(
        &'a self,
        request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        self.switched_off.lock().unwrap().push(seam.thinking_off);
        Box::pin(async move {
            Ok(SeamCompletion {
                completion: self.stream_deltas(request, on_delta).await?,
                ..SeamCompletion::default()
            })
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        let calls = {
            let mut efforts = self.efforts.lock().unwrap();
            efforts.push(request.effort);
            efforts.len()
        };
        let thinks = calls > self.think_after
            && self
                .thinkers
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .is_ok();
        Box::pin(async move {
            if thinks {
                self.seen.lock().unwrap().push((
                    request.max_tokens,
                    serde_json::to_string(request.messages).unwrap(),
                ));
                loop {
                    on_delta(StreamDelta::Thinking("so x is 3. "));
                    tokio::task::yield_now().await;
                }
            }
            let mut on_text = |text: &str| on_delta(StreamDelta::Text(text));
            self.stream(request, &mut on_text).await
        })
    }

    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            self.seen.lock().unwrap().push((
                request.max_tokens,
                serde_json::to_string(request.messages).unwrap(),
            ));
            if !self.rewrite_stall.is_zero()
                && serde_json::to_string(request.messages)
                    .unwrap()
                    .contains("standalone prompt")
            {
                tokio::time::sleep(self.rewrite_stall).await;
            }
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("a scripted reply");
            if let Ok(completion) = &reply {
                on_text(&completion.text);
            }
            reply
        })
    }
}

fn usage(prompt_tokens: u64, completion_tokens: u64) -> Option<Usage> {
    Some(Usage {
        prompt_tokens,
        completion_tokens,
        cached_tokens: 0,
        cache_write_tokens: 0,
        charged: None,
        cost_unknown: false,
    })
}

fn reply(text: &str, finish_reason: &str) -> Result<Completion, ModelError> {
    Ok(Completion {
        text: text.into(),
        finish_reason: Some(finish_reason.into()),
        usage: usage(900, 50),
        ..Completion::default()
    })
}

fn overflow() -> Result<Completion, ModelError> {
    Err(ModelError::Status {
        status: 400,
        body: "Context size has been exceeded.".into(),
        retry_after_s: None,
    })
}

/// A session on a local model whose server is `script`, behind `pool`.
fn start<P: LocalModels + 'static>(
    pool: &Arc<P>,
    script: &Arc<Script>,
    dir: &std::path::Path,
) -> Session {
    start_with(
        pool,
        script,
        dir,
        imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
    )
}

fn start_with<P: LocalModels + 'static>(
    pool: &Arc<P>,
    script: &Arc<Script>,
    dir: &std::path::Path,
    harness: imperium_config::HarnessSettings,
) -> Session {
    let mut clients = ChatClients::default();
    let shared = Arc::clone(script);
    clients.register("scripted", move |_http, _endpoint| {
        Arc::clone(&shared) as Arc<dyn ChatClient>
    });
    let local: Arc<dyn LocalModels> = pool.clone();
    Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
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
        }),
        clients,
        local: Some(local),
        max_steps: 5,
        harness,
        ..common::session_config(
            "pool".into(),
            Workspace::new(dir).unwrap(),
            dir.join("journal.jsonl"),
        )
    })
    .unwrap()
}

/// Sends `text` and returns the session's events up to the end of the turn.
async fn turn(
    session: &Session,
    events: &mut tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
    text: &str,
) -> Vec<SessionEvent> {
    session.send(text.into()).unwrap();
    rest_of_turn(events).await
}

/// The events up to the end of the next turn, whichever agent's it is.
async fn rest_of_turn(
    events: &mut tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
) -> Vec<SessionEvent> {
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
async fn local_calls_reserve_their_estimate_and_cap_the_reply() {
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    script.replies.lock().unwrap().extend([
        Ok(Completion {
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                kind: "function".into(),
                function: FunctionCall {
                    name: "await_tasks".into(),
                    arguments: "{}".into(),
                },
            }],
            finish_reason: Some("tool_calls".into()),
            usage: usage(900, 50),
            ..Completion::default()
        }),
        Ok(Completion {
            text: "done".into(),
            finish_reason: Some("stop".into()),
            usage: usage(1000, 10),
            ..Completion::default()
        }),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "wait for nothing").await;
    assert!(matches!(
        seen.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));

    let requests = pool.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|r| !r.uncapped));
    // The first call counts every message and the tool specs, with the margin and overhead.
    let first = requests[0].prompt_tokens.expect("an estimate");
    assert!(first > 300, "{first}");
    // The second starts from the first call's exact usage (900 + 50) and adds the tool result.
    let second = requests[1].prompt_tokens.expect("an estimate");
    assert!((958..1100).contains(&second), "{second}");
    // The reply is capped at what the lease allows.
    let sent: Vec<_> = script.seen.lock().unwrap().iter().map(|s| s.0).collect();
    assert_eq!(sent, [Some(CAP), Some(CAP)]);
}

#[tokio::test]
async fn a_local_reply_cut_by_its_reservation_is_retried_once_uncapped() {
    // A reply that stopped on its cap is asked for again with the whole context, after a
    // notice; only the retry's text is kept.
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    script.replies.lock().unwrap().extend([
        reply("cut", "length"),
        reply("full answer", "stop"),
        reply("ok", "stop"),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "write a lot").await;
    assert!(matches!(
        seen.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));
    let texts: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            SessionEvent::TextDelta { text } => Some(text.as_str()),
            SessionEvent::Notice { .. } => Some("<notice>"),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["cut", "<notice>", "full answer"]);
    let uncapped: Vec<_> = pool
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.uncapped)
        .collect();
    assert_eq!(uncapped, [false, true]);
    let caps: Vec<_> = script.seen.lock().unwrap().iter().map(|s| s.0).collect();
    assert_eq!(caps, [Some(CAP), None]);
    // The next request carries the retry's reply in the conversation, not the cut one.
    turn(&session, &mut events, "again").await;
    let last = script.seen.lock().unwrap().last().unwrap().1.clone();
    assert!(
        last.contains("full answer") && !last.contains("\"cut\""),
        "{last}"
    );
}

#[tokio::test]
async fn thinking_past_the_allowance_is_sent_once_more_without_thinking_and_never_uncapped() {
    // With no slot, as on vLLM: thinking is switched off all the same.
    let pool = Arc::new(Pool {
        allowance: Some(5),
        slotless: true,
        ..Pool::default()
    });
    let script = Arc::new(Script {
        thinkers: AtomicUsize::new(1),
        ..Script::default()
    });
    script
        .replies
        .lock()
        .unwrap()
        .extend([reply("the answer", "stop"), reply("ok", "stop")]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "a hard one").await;
    assert!(
        matches!(seen.last(), Some(SessionEvent::TurnCompleted { .. })),
        "{seen:?}"
    );
    let told: Vec<_> = seen
        .iter()
        .filter_map(|event| match event {
            SessionEvent::Notice { message } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        told.len() == 1 && told[0].contains("runtime.llamacpp.max_thinking_tokens"),
        "{told:?}"
    );
    assert!(pool.requests.lock().unwrap().iter().all(|r| !r.uncapped));
    {
        let sent = script.seen.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert!(sent.iter().all(|s| s.0 == Some(CAP)), "{sent:?}");
        assert!(
            sent[1].1.contains("earlier-reasoning") && sent[1].1.contains("so x is 3."),
            "it goes on from its work: {}",
            sent[1].1
        );
    }
    assert_eq!(script.efforts.lock().unwrap()[1], Some(Effort::Low));
    assert_eq!(*script.switched_off.lock().unwrap(), [false, true]);
    assert!(told[0].contains("medium effort"), "{told:?}");

    // The reasoning helped that one resend and is no part of the conversation.
    turn(&session, &mut events, "again").await;
    let last = script.seen.lock().unwrap().last().unwrap().1.clone();
    assert!(
        last.contains("the answer") && !last.contains("so x is 3."),
        "{last}"
    );
}

#[tokio::test]
async fn a_model_that_thinks_on_with_thinking_off_fails_the_turn_and_says_why() {
    let pool = Arc::new(Pool {
        allowance: Some(5),
        ..Pool::default()
    });
    let script = Arc::new(Script {
        thinkers: AtomicUsize::new(3),
        ..Script::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "a hard one").await;
    assert!(
        matches!(seen.last(), Some(SessionEvent::TurnFailed { message, .. })
            if message.contains("runtime.llamacpp.max_thinking_tokens")),
        "{seen:?}"
    );
    assert_eq!(script.seen.lock().unwrap().len(), 2, "one resend");
}

#[tokio::test]
async fn thinking_after_a_cut_reply_is_resent_with_a_cap_again() {
    let pool = Arc::new(Pool {
        allowance: Some(5),
        ..Pool::default()
    });
    let script = Arc::new(Script {
        thinkers: AtomicUsize::new(1),
        think_after: 1,
        ..Script::default()
    });
    let replies = [reply("cut", "length"), reply("the answer", "stop")];
    script.replies.lock().unwrap().extend(replies);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    turn(&session, &mut events, "a hard one").await;
    let caps: Vec<_> = script.seen.lock().unwrap().iter().map(|s| s.0).collect();
    assert_eq!(caps, [Some(CAP), None, Some(CAP)]);
}

/// The tokens each call reserved beyond the model's reply cap.
fn extra_replies(pool: &Pool) -> Vec<u32> {
    let requests = pool.requests.lock().unwrap();
    requests.iter().map(|request| request.extra_reply).collect()
}

#[tokio::test]
async fn the_thinking_limit_follows_the_sessions_effort_from_its_next_call() {
    for (allowance, expected) in [
        // Low and medium fit the reply cap of 8,192 beside 4,096 for the answer; high (8,192)
        // and max (16,384) reserve more.
        (Some(4_096), [0, 0, 4_096, 12_288]),
        // 0 in the settings: no limit, so nothing to reserve for it.
        (None, [0, 0, 0, 0]),
    ] {
        let pool = Arc::new(Pool {
            allowance,
            reply_cap: Some(8_192),
            ..Pool::default()
        });
        let script = Arc::new(Script::default());
        let dir = tempfile::tempdir().unwrap();
        let session = start(&pool, &script, dir.path());
        let mut events = session.subscribe();
        for effort in Effort::ALL {
            script
                .replies
                .lock()
                .unwrap()
                .push_back(reply("ok", "stop"));
            session.set_effort(effort);
            turn(&session, &mut events, "think").await;
        }
        assert_eq!(extra_replies(&pool), expected);
        assert!(
            script.switched_off.lock().unwrap().iter().all(|off| !off),
            "low thinks briefly, not never"
        );
    }
}

#[tokio::test]
async fn a_low_effort_ends_thinking_sooner_and_the_notice_names_the_level() {
    let pool = Arc::new(Pool {
        allowance: Some(40),
        ..Pool::default()
    });
    let script = Arc::new(Script {
        thinkers: AtomicUsize::new(1),
        ..Script::default()
    });
    script
        .replies
        .lock()
        .unwrap()
        .push_back(reply("ok", "stop"));
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    session.set_effort(Effort::Low);
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "a hard one").await;
    assert!(
        seen.iter()
            .any(|event| matches!(event, SessionEvent::Notice { message }
                if message.contains("the limit at low effort is 10"))),
        "{seen:?}"
    );
}

#[tokio::test]
async fn a_subagent_thinks_to_the_limit_of_its_own_effort() {
    let pool = Arc::new(Pool {
        allowance: Some(4_096),
        reply_cap: Some(8_192),
        ..Pool::default()
    });
    let script = Arc::new(Script::default());
    script.replies.lock().unwrap().push_back(Ok(Completion {
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            kind: "function".into(),
            function: FunctionCall {
                name: "spawn_agent".into(),
                arguments: r#"{"brief":"think hard","effort":"max"}"#.into(),
            },
        }],
        finish_reason: Some("tool_calls".into()),
        usage: usage(900, 50),
        ..Completion::default()
    }));
    // The root and the subagent answer in either order, and the report wakes the root.
    let answers = (0..8).map(|_| reply("ok", "stop"));
    script.replies.lock().unwrap().extend(answers);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    turn(&session, &mut events, "delegate it").await;
    for _ in 0..200 {
        if extra_replies(&pool).contains(&12_288) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let extra = extra_replies(&pool);
    assert_eq!(extra[0], 0, "the root thinks at the session's medium");
    assert_eq!(
        extra.iter().filter(|extra| **extra == 12_288).count(),
        1,
        "the subagent's one call: {extra:?}"
    );
}

#[tokio::test]
async fn a_cut_reply_that_goes_round_in_circles_is_not_started_again() {
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    let circles = "and then the retry runs twice, ".repeat(100);
    let replies = [reply(&circles, "length"), reply("more", "stop")];
    script.replies.lock().unwrap().extend(replies);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    turn(&session, &mut events, "go").await;
    assert_eq!(pool.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_pool_overflow_is_retried_once_uncapped_and_a_second_failure_is_not() {
    // "Context size has been exceeded." is retried the same way.
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    script
        .replies
        .lock()
        .unwrap()
        .extend([overflow(), reply("recovered", "stop")]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "go").await;
    assert!(matches!(
        seen.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));
    assert!(
        seen.iter()
            .any(|e| matches!(e, SessionEvent::Notice { .. }))
    );
    assert_eq!(pool.requests.lock().unwrap().len(), 2);

    // Failing again after the retry ends the turn: there is no third attempt.
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    script
        .replies
        .lock()
        .unwrap()
        .extend([overflow(), overflow()]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "go").await;
    assert!(matches!(seen.last(), Some(SessionEvent::TurnFailed { .. })));
    assert_eq!(pool.requests.lock().unwrap().len(), 2);

    // A reply cut off while already uncapped is accepted as it is.
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    script
        .replies
        .lock()
        .unwrap()
        .extend([reply("cut", "length"), reply("still cut", "length")]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "go").await;
    assert!(matches!(
        seen.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));
    assert_eq!(pool.requests.lock().unwrap().len(), 2);

    // An overflow of a call that was never capped is not retried: it would be sent the same.
    let pool = Arc::new(Pool {
        never_cap: true,
        ..Pool::default()
    });
    let script = Arc::new(Script::default());
    script.replies.lock().unwrap().extend([overflow()]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    let seen = turn(&session, &mut events, "go").await;
    assert!(matches!(seen.last(), Some(SessionEvent::TurnFailed { .. })));
    assert_eq!(pool.requests.lock().unwrap().len(), 1);
}

/// A runtime whose model `m` has every slot busy: calls wait until `released`, and say why.
#[derive(Debug, Default)]
struct Crowded {
    released: AtomicBool,
}

impl LocalModels for Crowded {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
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
        Box::pin(async move {
            while !self.released.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok(LocalLease::new("http://fake/v1".into(), Some(0), None, ()))
        })
    }

    fn wait_reason(&self, _holder: &str) -> Option<LocalWait> {
        (!self.released.load(Ordering::SeqCst)).then_some(LocalWait::Slot)
    }

    fn slots_in_use(&self, model: &str) -> Option<u32> {
        (model == "m").then_some(3)
    }
}

#[tokio::test]
async fn a_call_waiting_for_a_slot_says_so_and_how_many_are_in_use() {
    let runtime = Arc::new(Crowded::default());
    let script = Arc::new(Script::default());
    script
        .replies
        .lock()
        .unwrap()
        .push_back(reply("done", "stop"));
    let dir = tempfile::tempdir().unwrap();
    let session = start(&runtime, &script, dir.path());
    let mut events = session.subscribe();
    session.send("hello".into()).unwrap();
    let mut told = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event within 10 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::LocalModelWaiting {
                model,
                reason,
                slots_in_use,
                ..
            } => {
                told.push((model, reason, slots_in_use));
                runtime.released.store(true, Ordering::SeqCst);
            }
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => break,
            _ => {}
        }
    }
    // Said once, with the count; nothing else said about the wait.
    assert_eq!(
        told,
        [("m".to_string(), LocalWaitReason::Slot, Some(3))],
        "{told:?}"
    );
}

/// A runtime whose second acquisition (the de-reference rewrite after the first turn's call)
/// waits `wait` for a slot; the others are immediate.
#[derive(Debug)]
struct SlowSlot {
    acquired: std::sync::atomic::AtomicUsize,
    wait: Duration,
}

impl LocalModels for SlowSlot {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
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
        Box::pin(async move {
            if self.acquired.fetch_add(1, Ordering::SeqCst) == 1 {
                tokio::time::sleep(self.wait).await;
            }
            Ok(LocalLease::new("http://fake/v1".into(), Some(0), None, ()))
        })
    }
}

const REWRITTEN: &str = r#"{"prompt":"Say goodbye to the user","state":{}}"#;

/// Two turns on a local model with the de-reference rewrite on and a one-second limit; the
/// rewrite is the second turn's first call. Returns the second turn's events.
async fn rewrite_turn(wait: Duration, stall: Duration) -> Vec<SessionEvent> {
    let runtime = Arc::new(SlowSlot {
        acquired: Default::default(),
        wait,
    });
    let script = Arc::new(Script {
        rewrite_stall: stall,
        ..Script::default()
    });
    {
        let mut replies = script.replies.lock().unwrap();
        replies.push_back(reply("hello", "stop"));
        replies.push_back(reply(REWRITTEN, "stop"));
        replies.push_back(reply("bye", "stop"));
    }
    let dir = tempfile::tempdir().unwrap();
    let session = start_with(
        &runtime,
        &script,
        dir.path(),
        imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::On,
            dereference_timeout_s: 1,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
    );
    let mut events = session.subscribe();
    turn(&session, &mut events, "hi").await;
    turn(&session, &mut events, "and now say that to it").await
}

fn timed_out(events: &[SessionEvent]) -> bool {
    events.iter().any(|event| {
        matches!(event, SessionEvent::Notice { message } if message.contains("took longer"))
    })
}

#[tokio::test]
async fn a_local_rewrite_is_not_timed_while_it_waits_for_a_slot() {
    // The slot takes 2 s against a 1 s limit; the rewrite itself is instant.
    let events = rewrite_turn(Duration::from_secs(2), Duration::ZERO).await;
    assert!(!timed_out(&events), "{events:?}");
    assert!(
        events.iter().any(|event| matches!(
            event,
            SessionEvent::Notice { message } if message.contains("Say goodbye to the user")
        )),
        "the rewrite was used: {events:?}"
    );
}

#[tokio::test]
async fn a_local_rewrite_that_stalls_once_it_holds_a_slot_times_out() {
    let events = rewrite_turn(Duration::ZERO, Duration::from_secs(3)).await;
    assert!(timed_out(&events), "{events:?}");
}

#[tokio::test]
async fn a_local_subagents_report_says_when_nothing_could_have_written() {
    let pool = Arc::new(Pool::default());
    let script = Arc::new(Script::default());
    let call = |id: &str, name: &str, arguments: &str| ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: FunctionCall {
            name: name.into(),
            arguments: arguments.into(),
        },
    };
    script.replies.lock().unwrap().extend([
        // Spawned and awaited in one step, so the subagent's call is the next one made.
        Ok(Completion {
            tool_calls: vec![
                call("c1", "spawn_agent", r#"{"brief":"replace the names"}"#),
                call("c2", "await_tasks", "{}"),
            ],
            finish_reason: Some("tool_calls".into()),
            usage: usage(900, 50),
            ..Completion::default()
        }),
        reply("4 replacements made", "stop"),
        reply("done", "stop"),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let session = start(&pool, &script, dir.path());
    let mut events = session.subscribe();
    // The subagent's turn ends first, then the root's.
    let mut seen = turn(&session, &mut events, "hand it on").await;
    seen.extend(rest_of_turn(&mut events).await);
    let awaited = seen
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolFinished {
                call_id, output, ..
            } if call_id == "c2" => Some(output),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no awaited report: {seen:?}"));
    assert!(
        awaited.contains("[engine: nothing that could write a file ran in this task]"),
        "{awaited}"
    );
}
