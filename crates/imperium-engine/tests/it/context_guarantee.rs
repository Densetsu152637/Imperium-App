//! The context guarantee of the native loop: a turn does not end because the window is full
//! while something can give way. Every summary may fail; tool results then give way round by
//! round (the current turn's too), the oldest messages are dropped for one record that keeps
//! what the user wrote, and results of the newest round are cut to a head and a saved file.
//! Every request leaves room for the reply, and only what cannot give way ends the turn, with
//! the reason `context_blocked` and without a request.
//!
//! The windows here are sized from the measured size of the system prompt and the tools
//! ([`fixed_tokens`]), so the tests hold when those change.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::{ResolvedModel, Session, SessionConfig};
use imperium_models::Endpoint;
use imperium_protocol::session::{AgentEvent, SessionEvent, TurnFailReason};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// One file read's result, about: 1,500 words of one token each.
const RESULT_TOKENS: u64 = 1_500;
const RESTRICTION: &str = "Read the files I name, one after another. Never touch src/generated.rs, \
     and ask me before you delete a test.";

/// What the fake model answers a request with.
enum Reply {
    /// Calls `read_file` for each path, in one answer.
    Read(Vec<String>),
    Text(&'static str),
}

/// What happens to a summary request.
#[derive(Clone, Copy)]
enum Summaries {
    /// Refused with a server error, every time.
    Fail,
    /// Accepted and never answered in time.
    Hang,
}

/// Decides the answer from the request's messages and how many requests came before it.
type Script = Arc<dyn Fn(&[Value], usize) -> Reply + Send + Sync>;

#[derive(Default)]
struct Fake {
    requests: Mutex<Vec<Value>>,
}

impl Fake {
    /// The requests of turns, without the summary requests.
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

async fn serve(fake: Arc<Fake>, summaries: Summaries, script: Script) -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let fake = Arc::clone(&fake);
            let script = Arc::clone(&script);
            async move {
                let before = fake.turns().len();
                fake.requests.lock().unwrap().push(body.clone());
                if is_summary(&body) {
                    if matches!(summaries, Summaries::Hang) {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                    return (StatusCode::INTERNAL_SERVER_ERROR, "no summary today").into_response();
                }
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let reply = match (*script)(&messages, before) {
                    Reply::Read(paths) => {
                        let calls: Vec<Value> = paths
                            .iter()
                            .enumerate()
                            .map(|(index, path)| {
                                json!({"index": index, "id": format!("call-{before}-{index}"),
                                    "function": {"name": "read_file",
                                        "arguments": json!({"path": path}).to_string()}})
                            })
                            .collect();
                        stream(json!({"choices": [{"delta": {"tool_calls": calls}}]}))
                    }
                    Reply::Text(text) => stream(json!({"choices": [{"delta": {"content": text}}]})),
                };
                ([("content-type", "text/event-stream")], reply).into_response()
            }
        }),
    );
    crate::common::serve_chat(app).await
}

fn model(spec: &str, url: &str, window: u64) -> ResolvedModel {
    ResolvedModel {
        spec: spec.into(),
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
    }
}

fn start(
    url: &str,
    dir: &std::path::Path,
    window: u64,
    auto_compact_at: Option<f64>,
    summary_timeout_s: u64,
) -> Session {
    Session::spawn(SessionConfig {
        model: Some(model("a:model", url, window)),
        // These turns read the same files over and over to fill the context.
        loop_guard: imperium_engine::LoopGuardConfig::off(),
        auto_compact_at,
        harness: imperium_config::HarnessSettings {
            // The summary is what fails; clearing stale results first would hide what follows.
            clear_stale_results: false,
            summary_timeout_s,
            ..Default::default()
        },
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    })
    .unwrap()
}

/// A folder with four files of [`RESULT_TOKENS`] words each.
fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["f0.txt", "f1.txt", "f2.txt", "f3.txt"] {
        std::fs::write(
            dir.path().join(name),
            "word ".repeat(RESULT_TOKENS as usize),
        )
        .unwrap();
    }
    dir
}

/// Sends `text` and returns the events up to the turn's end (completed or failed).
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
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

fn completed(events: &[SessionEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, SessionEvent::TurnCompleted { .. }))
        && !events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnFailed { .. }))
}

fn notices(events: &[SessionEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::Notice { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

/// What the engine counted for each request it sent, in order: the sum of the parts of the
/// call's context breakdown, which is the request exactly as sent.
fn request_sizes(events: &[SessionEvent]) -> Vec<u64> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ContextBreakdown { categories, .. } => {
                let total: i64 = categories.iter().map(|category| category.tokens).sum();
                Some(u64::try_from(total).unwrap_or(0))
            }
            _ => None,
        })
        .collect()
}

/// The window whose room for a request (the window less the 15% held back for the reply) is
/// `limit` tokens, and that room as the engine rounds it.
fn window_for(limit: u64) -> (u64, u64) {
    let window = limit * 100 / 85;
    (window, window - (window * 15).div_ceil(100))
}

/// What a request holds before any tool result: the system prompt, the tools and a short
/// message, as the engine counts them. Measured with a session of its own.
async fn fixed_tokens() -> u64 {
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], _: usize| Reply::Text("ok"));
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), 1_000_000, None, 300);
    let events = turn(&session, RESTRICTION).await;
    assert!(completed(&events), "{events:?}");
    let sizes = request_sizes(&events);
    assert_eq!(sizes.len(), 1, "{events:?}");
    sizes[0]
}

/// Every tool call of `request` has its result, right after it, and every result its call.
fn assert_paired(request: &Value) {
    let mut open: Vec<String> = Vec::new();
    for message in request["messages"].as_array().unwrap() {
        match message["role"].as_str().unwrap_or_default() {
            "assistant" => {
                assert!(open.is_empty(), "calls without results: {open:?}");
                open = message["tool_calls"]
                    .as_array()
                    .map(|calls| {
                        calls
                            .iter()
                            .map(|call| call["id"].as_str().unwrap_or_default().to_string())
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "tool" => {
                let id = message["tool_call_id"].as_str().unwrap_or_default();
                let at = open
                    .iter()
                    .position(|call| call == id)
                    .unwrap_or_else(|| panic!("a result without its call: {id}"));
                open.remove(at);
            }
            _ => assert!(open.is_empty(), "calls without results: {open:?}"),
        }
    }
    assert!(open.is_empty(), "calls without results: {open:?}");
}

fn tool_texts(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn user_texts(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message["content"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// The failure this guarantee exists for: one instruction, then large tool results in one turn,
/// with a summariser that always fails. The turn used to end as soon as the window was full.
#[tokio::test]
async fn one_instruction_and_four_large_results_complete_when_every_summary_fails() {
    let fixed = fixed_tokens().await;
    // Room for the fixed part and not quite three results: the fourth request is over.
    let (window, limit) = window_for(fixed + 3 * RESULT_TOKENS + 300);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], before: usize| {
        if before < 4 {
            Reply::Read(vec![format!("f{before}.txt")])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, Some(0.85), 300);

    let events = turn(&session, RESTRICTION).await;

    assert!(completed(&events), "the turn completed: {events:?}");
    let notices = notices(&events);
    assert!(
        notices.iter().any(|m| m.contains("could not be compacted")),
        "the summary failed: {notices:?}"
    );
    assert!(
        notices.iter().any(|m| m.contains("trimmed")),
        "results of the same turn gave way: {notices:?}"
    );
    // Every request left the reply its reserve.
    let sizes = request_sizes(&events);
    assert_eq!(sizes.len(), 5, "four reads and the answer: {sizes:?}");
    for size in &sizes {
        assert!(
            *size <= limit,
            "a request of {size} tokens left no reply reserve in {window} ({limit} usable): {sizes:?}"
        );
    }
    // What was trimmed went down to the lower target, not only under the limit.
    let target = limit * 80 / 100;
    let trimmed_at = events
        .iter()
        .position(
            |event| matches!(event, SessionEvent::Notice { message } if message.contains("trimmed")),
        )
        .unwrap();
    let next = request_sizes(&events[trimmed_at..])[0];
    assert!(next <= target, "{next} tokens after a trim to {target}");
    let turns = fake.turns();
    assert_eq!(turns.len(), 5);
    for request in &turns {
        assert_paired(request);
    }
    // The instruction is whole, the newest result too, and older ones are stubs.
    let last = turns.last().unwrap();
    assert!(
        user_texts(last)
            .iter()
            .any(|text| text.contains(RESTRICTION))
    );
    let results = tool_texts(last);
    assert_eq!(results.len(), 4);
    assert!(
        results[0].starts_with("[result cleared: "),
        "{}",
        results[0]
    );
    assert!(!results[3].starts_with("[result cleared: "));
    assert!(fake.summaries() >= 1 && fake.summaries() <= 2);
}

#[tokio::test]
async fn fifty_rounds_make_at_most_two_summary_attempts_and_drop_the_oldest_rounds() {
    let fixed = fixed_tokens().await;
    // Room for two results beside the fixed part, so the stubs of older rounds soon fill it.
    let (window, limit) = window_for(fixed + 2 * RESULT_TOKENS + 600);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], before: usize| {
        if before < 50 {
            Reply::Read(vec![format!("f{}.txt", before % 4)])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, Some(0.85), 300);

    let events = turn(&session, RESTRICTION).await;

    assert!(completed(&events), "the turn completed: {events:?}");
    assert!(
        fake.summaries() >= 1 && fake.summaries() <= 2,
        "{} summary requests",
        fake.summaries()
    );
    let sizes = request_sizes(&events);
    assert_eq!(sizes.len(), 51);
    for size in &sizes {
        assert!(*size <= limit, "{size} of {limit}: {sizes:?}");
    }
    let turns = fake.turns();
    for request in &turns {
        assert_paired(request);
    }
    // With nothing left to trim, the oldest rounds were dropped: each drop is one chat entry
    // that names its cause and how much it removed.
    let notices = notices(&events);
    let entries: Vec<&String> = notices
        .iter()
        .filter(|message| message.starts_with("dropped the "))
        .collect();
    assert!(!entries.is_empty(), "rounds were dropped: {notices:?}");
    for entry in &entries {
        assert!(entry.contains(" oldest messages ("), "{entry}");
        assert!(entry.contains(" tool rounds, about "), "{entry}");
        assert!(entry.contains(" tokens) because "), "{entry}");
    }
    // One record stands for all that was dropped. It names the count and the files, and holds
    // what the user wrote word for word.
    let last = turns.last().unwrap();
    let users = user_texts(last);
    let record = &users[0];
    assert!(record.starts_with("<conversation-summary>"), "{record}");
    assert_eq!(record.matches("[older messages dropped]").count(), 1);
    assert!(record.contains(" earlier messages ("), "{record}");
    assert!(record.contains("<working-files>"), "{record}");
    assert!(record.contains("- read: f0.txt"), "{record}");
    assert!(record.contains(RESTRICTION), "{record}");
    assert_eq!(
        users
            .iter()
            .map(|text| text.matches(RESTRICTION).count())
            .sum::<usize>(),
        1,
        "the instruction is there once"
    );
    // The newest result is whole.
    assert!(tool_texts(last).last().unwrap().contains("word word word"));
}

#[tokio::test]
async fn a_summary_that_hangs_is_ended_at_its_time_limit_and_the_turn_goes_on() {
    let fixed = fixed_tokens().await;
    let (window, limit) = window_for(fixed + 3 * RESULT_TOKENS + 300);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], before: usize| {
        if before < 4 {
            Reply::Read(vec![format!("f{before}.txt")])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Hang, script).await;
    let dir = workspace();
    // One second for a summary.
    let session = start(&url, dir.path(), window, Some(0.85), 1);

    let events = turn(&session, RESTRICTION).await;

    assert!(completed(&events), "the turn completed: {events:?}");
    let notices = notices(&events);
    assert!(
        notices
            .iter()
            .any(|m| m.contains("took longer than 1 seconds")),
        "the summary was ended: {notices:?}"
    );
    assert!(
        notices.iter().any(|m| m.contains("trimmed")),
        "the steps without a model ran: {notices:?}"
    );
    for size in request_sizes(&events) {
        assert!(size <= limit, "{size} of {limit}");
    }
}

#[tokio::test]
async fn four_parallel_results_over_the_window_are_cut_to_a_head_and_a_saved_file() {
    let fixed = fixed_tokens().await;
    // The four results come in one round and are together more than the room that is left.
    let (window, limit) = window_for(fixed + 3 * RESULT_TOKENS + 300);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], before: usize| {
        if before == 0 {
            Reply::Read((0..4).map(|index| format!("f{index}.txt")).collect())
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, None, 300);

    let events = turn(&session, RESTRICTION).await;

    assert!(completed(&events), "the turn completed: {events:?}");
    let notices = notices(&events);
    assert!(
        notices
            .iter()
            .any(|m| m.contains("of the newest tool results")),
        "{notices:?}"
    );
    for size in request_sizes(&events) {
        assert!(size <= limit, "{size} of {limit}");
    }
    let turns = fake.turns();
    assert_eq!(turns.len(), 2);
    let last = turns.last().unwrap();
    assert_paired(last);
    let results = tool_texts(last);
    assert_eq!(results.len(), 4);
    let cut: Vec<&String> = results
        .iter()
        .filter(|text| text.starts_with("[spilled tool result]"))
        .collect();
    assert!(!cut.is_empty(), "{results:?}");
    assert!(cut.len() < 4, "only as many as needed: {results:?}");
    for text in cut {
        // The head, and the path of the whole result, which is on disk.
        assert!(text.contains("word word"), "{text}");
        let path = text
            .split_once("Full output saved to ")
            .and_then(|(_, rest)| rest.split_once("; read ranges"))
            .map(|(path, _)| path)
            .unwrap_or_else(|| panic!("a saved-file path: {text}"));
        let saved = std::fs::read_to_string(path).unwrap();
        assert!(saved.len() > text.len(), "the whole result was saved");
    }
}

#[tokio::test]
async fn what_cannot_give_way_blocks_the_turn_with_a_typed_reason_and_no_request() {
    let fixed = fixed_tokens().await;
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], _: usize| Reply::Text("ok"));
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    // The system prompt and the tools alone are more than the window.
    let session = start(&url, dir.path(), fixed / 2, None, 300);

    let events = turn(&session, RESTRICTION).await;

    let failure = events.iter().find_map(|event| match event {
        SessionEvent::TurnFailed {
            message, reason, ..
        } => Some((message.clone(), *reason)),
        _ => None,
    });
    let (message, reason) = failure.unwrap_or_else(|| panic!("the turn failed: {events:?}"));
    assert_eq!(reason, Some(TurnFailReason::ContextBlocked));
    assert!(message.contains("does not fit"), "{message}");
    assert!(message.contains("Nothing was sent"), "{message}");
    assert!(
        fake.requests.lock().unwrap().is_empty(),
        "no request was sent"
    );
}

#[tokio::test]
async fn after_everything_gave_way_a_request_that_still_does_not_fit_is_not_sent() {
    let fixed = fixed_tokens().await;
    // Room for the first request and next to nothing more: not even the head of one result.
    let (window, _) = window_for(fixed + 60);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|messages: &[Value], _: usize| {
        if messages.last().is_some_and(|m| m["role"] == "user") {
            Reply::Read(vec!["f0.txt".into()])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, None, 300);

    let events = turn(&session, RESTRICTION).await;

    let notices = notices(&events);
    assert!(
        notices
            .iter()
            .any(|m| m.contains("of the newest tool results")),
        "the newest result was cut first: {notices:?}"
    );
    let reason = events.iter().find_map(|event| match event {
        SessionEvent::TurnFailed { reason, .. } => Some(*reason),
        _ => None,
    });
    assert_eq!(
        reason,
        Some(Some(TurnFailReason::ContextBlocked)),
        "{events:?}"
    );
    assert_eq!(
        fake.turns().len(),
        1,
        "only the read was requested; the request that did not fit was never sent"
    );
}

/// A model with a smaller window takes over a conversation that fitted the old one, and no
/// summary can be written: the turn used to fail with "could not take this message".
#[tokio::test]
async fn a_window_that_shrinks_between_turns_is_fitted_without_a_summary() {
    let fixed = fixed_tokens().await;
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|messages: &[Value], _: usize| {
        if messages.last().is_some_and(|m| m["role"] == "user") {
            Reply::Read(vec!["f0.txt".into()])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), 1_000_000, Some(0.85), 300);
    for round in 0..4 {
        let events = turn(&session, &format!("round {round}: read f0.txt")).await;
        assert!(completed(&events), "round {round}: {events:?}");
    }
    let before = fake.turns().len();

    // Four results are in the conversation; the new window has room for fewer than three.
    let (window, limit) = window_for(fixed + 3 * RESULT_TOKENS + 300);
    let fit = session
        .set_model(model("b:small", &url, window))
        .await
        .unwrap();
    assert!(fit.tokens > limit, "{fit:?}");
    let events = turn(&session, "round 4: read f0.txt").await;

    assert!(completed(&events), "the turn completed: {events:?}");
    let notices = notices(&events);
    assert!(
        notices.iter().any(|m| m.contains("without a summary")),
        "{notices:?}"
    );
    for size in request_sizes(&events) {
        assert!(size <= limit, "{size} of {limit}");
    }
    let turns = fake.turns();
    assert_eq!(turns.len(), before + 2);
    for request in &turns[before..] {
        assert_paired(request);
    }
    // What the user wrote is all there, word for word.
    let users = user_texts(turns.last().unwrap()).join("\n");
    for round in 0..5 {
        assert!(
            users.contains(&format!("round {round}: read f0.txt")),
            "round {round}: {users}"
        );
    }
}

/// The events that follow, until the session has been quiet for half a second.
async fn drain(events: &mut tokio::sync::broadcast::Receiver<AgentEvent>) -> Vec<SessionEvent> {
    let mut seen = Vec::new();
    while let Ok(Ok(AgentEvent { event, .. })) =
        tokio::time::timeout(Duration::from_millis(500), events.recv()).await
    {
        seen.push(event);
    }
    seen
}

fn failures(events: &[SessionEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, SessionEvent::TurnFailed { .. }))
        .count()
}

#[tokio::test]
async fn a_message_that_cannot_fit_stays_queued_and_fails_once_until_a_retry() {
    let fixed = fixed_tokens().await;
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], _: usize| Reply::Text("ok"));
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), fixed / 2, None, 300);
    let mut events = session.subscribe();

    session.send(RESTRICTION.into()).unwrap();
    assert_eq!(failures(&drain(&mut events).await), 1);
    let queued = session.queue(None).unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].text, RESTRICTION);

    // A new message is only queued.
    session.send("and then this".into()).unwrap();
    assert_eq!(failures(&drain(&mut events).await), 0);
    assert_eq!(session.queue(None).unwrap().len(), 2);

    // A resume tries once more.
    session.resume_work();
    assert_eq!(failures(&drain(&mut events).await), 1);
    assert_eq!(session.queue(None).unwrap()[0].text, RESTRICTION);
    assert!(fake.requests.lock().unwrap().is_empty());

    // A larger model clears the latch, and both messages run.
    session
        .set_model(model("b:model", &url, 1_000_000))
        .await
        .unwrap();
    let after = drain(&mut events).await;
    assert_eq!(failures(&after), 0, "{after:?}");
    assert!(session.queue(None).unwrap().is_empty());
    assert!(!fake.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_turn_blocked_after_a_round_goes_on_from_it_without_the_message_again() {
    let fixed = fixed_tokens().await;
    let (window, _) = window_for(fixed + 60);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|messages: &[Value], _: usize| {
        if messages.last().is_some_and(|m| m["role"] == "user") {
            Reply::Read(vec!["f0.txt".into()])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, None, 300);
    let mut events = session.subscribe();
    session.send(RESTRICTION.into()).unwrap();
    assert_eq!(failures(&drain(&mut events).await), 1);

    session
        .set_model(model("b:model", &url, 1_000_000))
        .await
        .unwrap();
    let after = drain(&mut events).await;

    assert!(
        after
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
        "{after:?}"
    );
    let last = fake.turns().pop().unwrap();
    let sent = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["content"] == RESTRICTION)
        .count();
    assert_eq!(sent, 1, "{last}");
}

#[tokio::test]
async fn a_blocked_queue_stays_blocked_over_a_restart() {
    let fixed = fixed_tokens().await;
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], _: usize| Reply::Text("ok"));
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), fixed / 2, None, 300);
    let mut events = session.subscribe();
    session.send(RESTRICTION.into()).unwrap();
    assert_eq!(failures(&drain(&mut events).await), 1);
    drop(session);
    tokio::time::sleep(Duration::from_millis(500)).await;

    let session = Session::spawn(SessionConfig {
        model: Some(model("a:model", &url, fixed / 2)),
        resume: true,
        ..crate::common::session_config(
            "s".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".sessions/s.jsonl"),
        )
    })
    .unwrap();
    let mut events = session.subscribe();

    assert_eq!(failures(&drain(&mut events).await), 0);
    assert_eq!(session.queue(None).unwrap().len(), 1);
}

/// One round that reads `f0.txt` in a window with `room` tokens beside the fixed part; the request
/// sizes, the limit and the result the last request carried.
async fn one_read(room: u64) -> (Vec<u64>, u64, String) {
    let fixed = fixed_tokens().await;
    let (window, limit) = window_for(fixed + room);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|_: &[Value], before: usize| {
        if before == 0 {
            Reply::Read(vec!["f0.txt".into()])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, None, 300);
    let events = turn(&session, RESTRICTION).await;
    assert!(completed(&events), "the turn completed: {events:?}");
    let turns = fake.turns();
    let result = tool_texts(turns.last().unwrap()).remove(0);
    (request_sizes(&events), limit, result)
}

#[tokio::test]
async fn a_result_larger_than_the_room_left_is_cut_before_the_next_request() {
    let (sizes, limit, result) = one_read(RESULT_TOKENS / 2).await;

    assert!(result.starts_with("[spilled tool result]"), "{result}");
    assert!(
        sizes.iter().all(|size| *size <= limit),
        "{sizes:?} of {limit}"
    );
}

#[tokio::test]
async fn a_result_smaller_than_the_room_left_is_appended_unchanged() {
    let (_, _, result) = one_read(3 * RESULT_TOKENS).await;

    assert_eq!(result.matches("word ").count() as u64, RESULT_TOKENS);
}

#[tokio::test]
async fn a_turn_blocked_after_the_history_was_trimmed_is_still_held() {
    let fixed = fixed_tokens().await;
    let (window, _) = window_for(fixed + 60);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|messages: &[Value], _: usize| {
        if messages.last().is_some_and(|m| m["role"] == "user") {
            Reply::Read(vec!["f0.txt".into()])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, None, 300);
    // More than the events kept in memory, so positions there differ from the count.
    for _ in 0..20_500 {
        session.notify(SessionEvent::Notice {
            message: "filler".into(),
        });
    }
    let mut events = session.subscribe();
    session.send(RESTRICTION.into()).unwrap();
    assert_eq!(failures(&drain(&mut events).await), 1);
    session.send("later".into()).unwrap();
    drain(&mut events).await;
    assert_eq!(session.queue(None).unwrap().len(), 1);

    session
        .set_model(model("b:model", &url, 1_000_000))
        .await
        .unwrap();
    let after = drain(&mut events).await;
    assert!(
        after
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnCompleted { .. })),
        "{after:?}"
    );
}

/// A scheduled message's turn asks before anything but a read, and that limit ends with it: the
/// turn the window blocked is not continued later without it.
#[tokio::test]
async fn a_blocked_scheduled_turn_is_not_continued_without_its_limit() {
    let fixed = fixed_tokens().await;
    let (window, _) = window_for(fixed + 60);
    let fake = Arc::new(Fake::default());
    let script: Script = Arc::new(|messages: &[Value], _: usize| {
        if messages.last().is_some_and(|m| m["role"] == "user") {
            Reply::Read(vec!["f0.txt".into()])
        } else {
            Reply::Text("finished")
        }
    });
    let url = serve(Arc::clone(&fake), Summaries::Fail, script).await;
    let dir = workspace();
    let session = start(&url, dir.path(), window, None, 300);
    let mut events = session.subscribe();
    session
        .send_from(
            "d1".into(),
            RESTRICTION.into(),
            format!("{}t1", imperium_engine::AGENT_SCHEDULE_SENDER),
        )
        .unwrap();
    assert_eq!(failures(&drain(&mut events).await), 1);
    let requests = fake.turns().len();

    session
        .set_model(model("b:model", &url, 1_000_000))
        .await
        .unwrap();
    let after = drain(&mut events).await;

    assert_eq!(fake.turns().len(), requests, "{after:?}");
}
