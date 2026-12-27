//! Mid-turn compaction: an agent that nears its model's context window during a turn replaces
//! older messages with a summary before its next model call and carries on, keeping the system
//! prompt as it was. With the threshold off, the turn is left alone.

mod common;

use common::turn;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::{BudgetGate, BudgetVerdict, ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

const SUMMARY: &str = "Summary: the agent read a.txt several times.";

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
    /// The summariser replies with nothing.
    empty_summaries: bool,
}

impl Fake {
    fn turns(&self) -> Vec<Value> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|body| !is_summary(body))
            .cloned()
            .collect()
    }

    fn summaries(&self) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|body| is_summary(body))
            .count()
    }
}

fn is_summary(body: &Value) -> bool {
    body["messages"][0]["content"]
        .as_str()
        .is_some_and(|system| system.starts_with("You summarise"))
}

fn stream(chunk: Value) -> String {
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Reads a.txt until its conversation holds a summary (or eight results), then finishes.
async fn serve(fake: Arc<Fake>, finish_on_summary: bool) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            async move {
                fake.requests.lock().unwrap().push(body.clone());
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let summarised = messages.iter().any(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|text| text.contains("<conversation-summary>"))
                });
                let reads = messages.iter().filter(|m| m["role"] == "tool").count();
                let reply = if is_summary(&body) {
                    format!(
                        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                        json!({"choices": [{"delta": {"content": if fake.empty_summaries { "" } else { SUMMARY }}}]}),
                        json!({"choices": [], "usage": {"prompt_tokens": 700, "completion_tokens": 40}})
                    )
                } else if (summarised && finish_on_summary) || fake.turns().len() > 8 {
                    stream(json!({"choices": [{"delta": {"content": "finished"}}]}))
                } else {
                    stream(json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                        "id": format!("call-{reads}"), "function": {"name": "read_file",
                        "arguments": "{\"path\":\"a.txt\"}"}}]}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }),
    );
    common::serve_chat(app).await
}

fn start(url: &str, dir: &std::path::Path, auto_compact_at: Option<f64>) -> Session {
    start_gated(url, dir, auto_compact_at, None)
}

fn start_gated(
    url: &str,
    dir: &std::path::Path,
    auto_compact_at: Option<f64>,
    budget_gate: Option<Arc<dyn BudgetGate>>,
) -> Session {
    start_in(url, dir, auto_compact_at, budget_gate, 10_000)
}

fn start_in(
    url: &str,
    dir: &std::path::Path,
    auto_compact_at: Option<f64>,
    budget_gate: Option<Arc<dyn BudgetGate>>,
    window: u64,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "a:model".into(),
            endpoint: Endpoint {
                base_url: url.into(),
                api_key: None,
            },
            model: "model".into(),
            pricing: None,
            local: false,
            context_window: Some(window),
            kind: "openai".into(),
            reasoning: None,
        }),
        max_steps: 12,
        // These turns read the same file over and over to fill the context.
        loop_guard: imperium_engine::LoopGuardConfig::off(),
        auto_compact_at,
        budget_gate,
        // Task scopes (on by default since c62ee2707) would cull the repeated reads and add their
        // four tools; this test is about the path without them.
        harness: imperium_config::HarnessSettings {
            task_scope: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        ..common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

#[tokio::test]
async fn a_turn_that_crosses_the_threshold_compacts_mid_turn_and_completes() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let session = start(&url, dir.path(), Some(0.85));

    let events = turn(&session, "read a.txt until you are done").await;

    let started = events
        .iter()
        .position(|event| matches!(event, SessionEvent::CompactionStarted { .. }))
        .expect("compaction started mid-turn");
    let compacted = events
        .iter()
        .position(|event| matches!(event, SessionEvent::ContextCompacted { .. }))
        .expect("the context was compacted mid-turn");
    assert!(started < compacted);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::ContextCompacted { .. }))
            .count(),
        1,
        "compacted once, not in a loop"
    );
    let SessionEvent::ContextCompacted {
        before_tokens,
        after_tokens,
        ..
    } = &events[compacted]
    else {
        unreachable!()
    };
    assert!(after_tokens < before_tokens);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
        "the turn completed after compacting"
    );
    assert_eq!(fake.summaries(), 1);

    // The system prompt is the same byte for byte before and after; the last call read the
    // summary instead of the first file reads.
    let turns = fake.turns();
    let (first, last) = (turns.first().unwrap(), turns.last().unwrap());
    assert_eq!(
        first["messages"][0]["content"],
        last["messages"][0]["content"]
    );
    let after = last["messages"].as_array().unwrap();
    assert!(
        after[1]["content"]
            .as_str()
            .unwrap()
            .starts_with("<conversation-summary>")
    );
    assert!(after.len() < turns[turns.len() - 2]["messages"].as_array().unwrap().len());
}

/// The window at which the nine-read turn of the two tests below (peaking near 17,450 tokens)
/// takes about 89% of it: past the 0.85 trigger, under the 90% at which the engine would trim.
const NEAR_FULL_WINDOW: u64 = 19_500;

#[tokio::test]
async fn nothing_compacts_with_the_threshold_off() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let session = start_in(&url, dir.path(), None, None, NEAR_FULL_WINDOW);

    let events = turn(&session, "read a.txt until you are done").await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
        "the turn fits and completes: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::ContextCompacted { .. }))
    );
    assert_eq!(fake.summaries(), 0);
}

#[tokio::test]
async fn the_same_turn_compacts_when_a_threshold_is_set() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let session = start_in(&url, dir.path(), Some(0.85), None, NEAR_FULL_WINDOW);

    let events = turn(&session, "read a.txt until you are done").await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ContextCompacted { .. })),
        "the turn is past the trigger: {events:?}"
    );
    assert!(fake.summaries() > 0);
}

#[tokio::test]
async fn a_low_threshold_is_clamped_and_compaction_cannot_loop() {
    let fake = Arc::new(Fake::default());
    // The model keeps reading even after a summary, so the conversation keeps growing.
    let url = serve(Arc::clone(&fake), false).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    const WINDOW: u64 = 15_000;
    // 0.1 is clamped to 0.5 of the 15,000-token window (the built-in tools alone take about
    // a third of the old 10,000-token window, and the knowledge questions that are always
    // listed add to them, so a smaller one would leave nothing worth compacting).
    let session = start_in(&url, dir.path(), Some(0.1), None, WINDOW);

    let events = turn(&session, "read a.txt until you are done").await;

    let compactions: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ContextCompacted {
                before_tokens,
                after_tokens,
                ..
            } => Some((*before_tokens, *after_tokens)),
            _ => None,
        })
        .collect();
    assert!(
        !compactions.is_empty(),
        "the clamped threshold still compacts"
    );
    // Never more than one compaction per model call; the window is so small that each read
    // reaches the trigger again, yet every compaction shrinks the conversation.
    assert!(compactions.len() <= fake.turns().len(), "{compactions:?}");
    for (before, after) in compactions {
        assert!(after < before, "{before} -> {after}");
        // Aimed well under the trigger (half the window).
        assert!(after <= WINDOW / 2 * 8 / 10 + 400, "{after}");
    }
}

/// Lets calls through while fewer than `allowed` requests reached the fake, then blocks.
struct BlockAfter {
    fake: Arc<Fake>,
    allowed: usize,
}

impl std::fmt::Debug for BlockAfter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlockAfter")
    }
}

impl BudgetGate for BlockAfter {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        if self.fake.requests.lock().unwrap().len() >= self.allowed {
            BudgetVerdict::Blocked("Daily is used up; model calls are blocked.".into())
        } else {
            BudgetVerdict::Go
        }
    }

    fn confirm(&self, _key: &str) {}
}

/// Blocks once switched on.
#[derive(Debug)]
struct Switch(std::sync::atomic::AtomicBool);

impl BudgetGate for Switch {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            BudgetVerdict::Blocked("Daily is used up; model calls are blocked.".into())
        } else {
            BudgetVerdict::Go
        }
    }

    fn confirm(&self, _key: &str) {}
}

#[tokio::test]
async fn a_blocked_budget_stops_the_turn_before_it_compacts() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    // A threshold the conversation is over after the first read.
    let gate = Arc::new(BlockAfter {
        fake: Arc::clone(&fake),
        allowed: 1,
    });
    let session = start_gated(&url, dir.path(), Some(0.05), Some(gate));
    let mut events = session.subscribe();
    session
        .send("read a.txt until you are done".into())
        .unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::TurnFailed { message, .. } => {
                assert!(message.contains("blocked"), "{message}");
                break;
            }
            SessionEvent::TurnCompleted { .. } => panic!("the turn completed"),
            SessionEvent::CompactionStarted { .. } => panic!("it compacted"),
            _ => {}
        }
    }
    assert_eq!(fake.summaries(), 0, "no summary request was made");
    assert_eq!(fake.turns().len(), 1, "only the first call went out");
}

#[tokio::test]
async fn a_manual_compaction_is_gated_on_its_model() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    // The turns run freely; the budget is used up after them.
    let gate = Arc::new(Switch(std::sync::atomic::AtomicBool::new(false)));
    let session = start_gated(&url, dir.path(), None, Some(gate.clone()));
    // Build a conversation with a few turns.
    for text in ["one", "two", "three", "four", "five"] {
        let mut events = session.subscribe();
        session.send(text.into()).unwrap();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
                .await
                .expect("an event within 20 s")
                .unwrap()
                .event;
            if matches!(
                event,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
            ) {
                break;
            }
        }
    }
    gate.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let before = fake.requests.lock().unwrap().len();
    let outcome = session.compact().await;
    assert!(outcome.is_err(), "the budget stopped the summary call");
    assert_eq!(fake.summaries(), 0);
    assert_eq!(fake.requests.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_compaction_summary_counts_as_a_model_call() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let session = start(&url, dir.path(), Some(0.85));
    let events = turn(&session, "read a.txt until you are done").await;
    assert_eq!(fake.summaries(), 1);
    // The summary call's usage was recorded like any other call's, for budgets to count.
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::ModelCallCompleted { model, usage, .. }
            if model == "a:model" && usage.prompt_tokens == 700 && usage.completion_tokens == 40
    )));
}

/// Stops the session when it is asked about the summary's call: after the compaction began and
/// before its request is sent.
#[derive(Debug, Default)]
struct StopAtSummary(
    Mutex<
        Option<(
            std::sync::Weak<Session>,
            tokio::sync::broadcast::Receiver<AgentEvent>,
        )>,
    >,
);

impl BudgetGate for StopAtSummary {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        if let Some((session, events)) = self.0.lock().unwrap().as_mut() {
            while let Ok(event) = events.try_recv() {
                if matches!(event.event, SessionEvent::CompactionStarted { .. }) {
                    session.upgrade().unwrap().stop();
                }
            }
        }
        BudgetVerdict::Go
    }

    fn confirm(&self, _key: &str) {}
}

#[tokio::test]
async fn a_stop_during_a_compaction_sends_no_summary_request() {
    let fake = Arc::new(Fake::default());
    let url = serve(Arc::clone(&fake), true).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let gate = Arc::new(StopAtSummary::default());
    let session = Arc::new(start_gated(
        &url,
        dir.path(),
        Some(0.85),
        Some(Arc::clone(&gate) as Arc<dyn BudgetGate>),
    ));
    *gate.0.lock().unwrap() = Some((Arc::downgrade(&session), session.subscribe()));
    let mut events = session.subscribe();
    session
        .send("read a.txt until you are done".into())
        .unwrap();
    // The compaction is given up, which a notice says.
    tokio::time::timeout(Duration::from_secs(20), async {
        while !matches!(
            events.recv().await.unwrap().event,
            SessionEvent::Notice { ref message } if message.contains("could not be compacted")
        ) {}
    })
    .await
    .expect("the compaction ends with the stop");
    assert!(session.is_stopped());
    let turns = fake.turns().len();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fake.summaries(), 0);
    assert_eq!(fake.turns().len(), turns, "no call while stopped");
}

#[tokio::test]
async fn an_empty_summary_is_asked_again_once_and_the_turn_goes_on() {
    let fake = Arc::new(Fake {
        empty_summaries: true,
        ..Fake::default()
    });
    let url = serve(Arc::clone(&fake), false).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "word ".repeat(1_500)).unwrap();
    let session = start(&url, dir.path(), Some(0.85));

    let events = turn(&session, "read a.txt until you are done").await;

    // One retry, and never more than the turn's three summary calls.
    assert!((2..=3).contains(&fake.summaries()), "{}", fake.summaries());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. }))
    );
}
