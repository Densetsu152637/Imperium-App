//! A model answer with neither text nor a tool call (reasoning only, or nothing), in the native
//! loop and under a Ratio harness: it is asked for once more, a second one is reported to the
//! user, and the session goes on, after a restart too. The fake server refuses an empty
//! assistant message, as llama.cpp does. The second request counts against the turn's limits
//! like any other, and is not sent when one of them leaves no room for it.

mod common;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{BudgetGate, BudgetVerdict, Session, SessionConfig, SessionOptions};
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use ratio::frame::{Card, Prices};
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

const SECRET: &str = "the zanzibar chain of thought";

/// What the model answers, one per request.
#[derive(Clone, Copy)]
enum Answer {
    /// Reasoning only.
    Empty,
    Text(&'static str),
    /// A call that reads `a.txt`.
    Read,
}

type Requests = Arc<Mutex<Vec<Vec<Value>>>>;

fn holds_an_empty_answer(messages: &[Value]) -> bool {
    messages.iter().any(|m| {
        m["role"] == "assistant"
            && m["content"]
                .as_str()
                .is_none_or(|text| text.trim().is_empty())
            && !m["tool_calls"].is_array()
    })
}

async fn model(script: Vec<Answer>) -> (String, Requests) {
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    let requests = Requests::default();
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let script = Arc::clone(&script);
            let seen = Arc::clone(&seen);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let refused = holds_an_empty_answer(&messages);
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(messages);
                if refused {
                    return (
                        StatusCode::BAD_REQUEST,
                        "Assistant message must contain either 'content' or 'tool_calls'!",
                    )
                        .into_response();
                }
                let answer = script
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop_front()
                    .unwrap_or(Answer::Text("unscripted"));
                let delta = match answer {
                    Answer::Empty => json!({"reasoning_content": SECRET}),
                    Answer::Text(text) => json!({"content": text}),
                    Answer::Read => json!({"tool_calls": [{"index": 0, "id": "c1",
                        "type": "function", "function": {"name": "read_file",
                        "arguments": "{\"path\":\"a.txt\"}"}}]}),
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                let usage = json!({"choices": [],
                    "usage": {"prompt_tokens": 100, "completion_tokens": 7}});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, requests)
}

/// The model is called on the main conversation and its calls dispatched, until it answers with
/// no call.
const MODEL_LOOP: &str = r#"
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

/// One chat in a block that allows one model call.
const ONE_CALL: &str = r#"
@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let reply = with { budget: { model_calls: 1 } } { model.chat(conv) }
  { text: reply.text, status: ReplyStatus.done }
}
"#;

/// Two chats in a block that allows two model calls. The block's own refusal is catchable only
/// outside it.
const TWO_CALLS: &str = r#"
@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let said = result(|| with { budget: { model_calls: 2 } } {
    let reply = model.chat(conv)
    let again = model.chat(conv)
    reply.text
  })
  { text: "done", status: ReplyStatus.done }
}
"#;

/// Answers with what the program was told the chat used, and what its ledger holds.
const REPORT: &str = r#"
@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let reply = model.chat(conv)
  let used = reply.usage
  let held = spent()
  { text: "used {used.prompt_tokens} {used.completion_tokens}; spent {held.tokens} {held.cost} {held.model_calls}", status: ReplyStatus.done }
}
"#;

fn program(body: &str) -> Program {
    let meta = r#"meta { name: "empty_probe", version: "0.1.0", description: "empty answers" }"#;
    let source = format!("{meta}\n{body}");
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("empty_probe").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    match compile(&reg, "user:empty_probe") {
        Ok(program) => program,
        Err(e) => panic!("the loop does not compile: {e:?}"),
    }
}

fn start(url: &str, dir: &Path, ratio: bool, resume: bool) -> Session {
    start_with(url, dir, ratio, resume, Limits::default())
}

/// What a test limits, and the program a Ratio session runs.
struct Limits {
    program: &'static str,
    token_cap: Option<u64>,
    gate: Option<Arc<dyn BudgetGate>>,
    max_steps: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            program: MODEL_LOOP,
            token_cap: None,
            gate: None,
            max_steps: 0,
        }
    }
}

fn start_with(url: &str, dir: &Path, ratio: bool, resume: bool, limits: Limits) -> Session {
    let options = SessionOptions {
        ratio_harness: ratio.then(|| {
            Arc::new(Harness {
                program: program(limits.program),
                source: "user".into(),
                aliases: Default::default(),
                settings: Default::default(),
                headless: false,
                cost_cap: None,
                token_cap: limits.token_cap,
                card: Card {
                    max_output: Some(4000),
                    window: Some(32_768),
                    // One micro-unit a token.
                    prices: Some(Prices {
                        input: 1_000_000,
                        output: 1_000_000,
                    }),
                    local: false,
                    structured: ::ratio::host::Structured::None,
                    logprobs: false,
                    thinking_cap: false,
                    reasoning_stream: false,
                },
                watch: None,
                keys: Keys::derive(&[7; 32]),
                journal: Arc::new(MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: ::ratio::Limits::default(),
            })
        }),
        ..SessionOptions::default()
    };
    let config = SessionConfig {
        model: Some(common::openai_model("m", url.into())),
        resume,
        max_steps: limits.max_steps,
        budget_gate: limits.gate,
        ..common::session_config(
            "s".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".sessions/s.jsonl"),
        )
    };
    Session::spawn_with(config, options).unwrap()
}

/// The events of one turn, which must complete.
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap()
            .event;
        if let SessionEvent::TurnFailed { message } = &event {
            panic!("turn failed: {message}");
        }
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if done {
            return seen;
        }
    }
}

fn told_of_no_answer(events: &[SessionEvent]) -> bool {
    events.iter().any(
        |event| matches!(event, SessionEvent::Notice { message } if message.contains("no answer")),
    )
}

fn sent(requests: &Requests) -> Vec<Vec<Value>> {
    requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

async fn two_empty_answers_are_reported_and_the_session_goes_on(ratio: bool) {
    let (url, requests) = model(vec![Answer::Empty, Answer::Empty, Answer::Text("hello")]).await;
    let dir = tempfile::tempdir().unwrap();

    let first = start(&url, dir.path(), ratio, false);
    let events = turn(&first, "first").await;
    assert!(told_of_no_answer(&events), "{events:?}");
    assert_eq!(sent(&requests).len(), 2, "asked once more, and no more");
    drop(first);
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The stored conversation holds the empty answer.
    let resumed = start(&url, dir.path(), ratio, true);
    let events = turn(&resumed, "second").await;
    assert!(!told_of_no_answer(&events), "{events:?}");
    let requests = sent(&requests);
    assert_eq!(requests.len(), 3);
    assert!(!holds_an_empty_answer(&requests[2]));
    let roles: Vec<&str> = requests[2]
        .iter()
        .filter_map(|m| m["role"].as_str())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"]);
    assert!(!requests[2].iter().any(|m| m.to_string().contains(SECRET)));
}

#[tokio::test]
async fn native_two_empty_answers() {
    two_empty_answers_are_reported_and_the_session_goes_on(false).await;
}

#[tokio::test]
async fn ratio_two_empty_answers() {
    two_empty_answers_are_reported_and_the_session_goes_on(true).await;
}

async fn an_empty_answer_after_a_tool_result_is_asked_for_again(ratio: bool) {
    let (url, requests) = model(vec![Answer::Read, Answer::Empty, Answer::Text("done")]).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "seven\n").unwrap();

    let session = start(&url, dir.path(), ratio, false);
    let events = turn(&session, "read it").await;
    assert!(!told_of_no_answer(&events), "{events:?}");
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::TextDelta { text, .. } if text == "done")));
    let requests = sent(&requests);
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1], requests[2], "the same request, sent again");
    let results = requests[2].iter().filter(|m| m["role"] == "tool").count();
    assert_eq!(results, 1, "the tool ran once");
}

#[tokio::test]
async fn native_empty_answer_after_a_tool_result() {
    an_empty_answer_after_a_tool_result_is_asked_for_again(false).await;
}

#[tokio::test]
async fn ratio_empty_answer_after_a_tool_result() {
    an_empty_answer_after_a_tool_result_is_asked_for_again(true).await;
}

/// A session budget that is used up once the model has been asked once.
#[derive(Debug)]
struct UsedUpByOne(Requests);

impl BudgetGate for UsedUpByOne {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        if sent(&self.0).is_empty() {
            BudgetVerdict::Go
        } else {
            BudgetVerdict::Blocked("the budget is used up".into())
        }
    }

    fn confirm(&self, _key: &str) {}
}

/// The requests one turn makes under `limits` of a model whose first answer is empty.
async fn requests_under(ratio: bool, limits: impl FnOnce(&Requests) -> Limits) -> usize {
    let (url, requests) = model(vec![Answer::Empty, Answer::Text("hello")]).await;
    let dir = tempfile::tempdir().unwrap();
    let session = start_with(&url, dir.path(), ratio, false, limits(&requests));
    turn(&session, "go").await;
    sent(&requests).len()
}

#[tokio::test]
async fn a_limit_of_one_model_call_gives_one_request() {
    let requests = requests_under(true, |_| Limits {
        program: ONE_CALL,
        ..Limits::default()
    })
    .await;
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn the_second_request_counts_as_a_model_call() {
    let requests = requests_under(true, |_| Limits {
        program: TWO_CALLS,
        ..Limits::default()
    })
    .await;
    assert_eq!(requests, 2, "no room is left for the second chat");
}

#[tokio::test]
async fn a_session_budget_used_up_by_the_first_request_stops_the_second() {
    let requests = requests_under(true, |seen| Limits {
        gate: Some(Arc::new(UsedUpByOne(Arc::clone(seen)))),
        ..Limits::default()
    })
    .await;
    assert_eq!(requests, 1);
}

#[tokio::test]
async fn a_token_cap_with_no_room_for_a_second_request_stops_it() {
    // The card's replies are up to 4,000 tokens: a cap of 6,000 holds one such request.
    for (cap, expected) in [(6_000, 1), (100_000, 2)] {
        let requests = requests_under(true, |_| Limits {
            token_cap: Some(cap),
            ..Limits::default()
        })
        .await;
        assert_eq!(requests, expected, "token cap {cap}");
    }
}

#[tokio::test]
async fn a_step_cap_of_one_gives_one_request() {
    for ratio in [false, true] {
        let requests = requests_under(ratio, |_| Limits {
            max_steps: 1,
            ..Limits::default()
        })
        .await;
        assert_eq!(requests, 1, "ratio: {ratio}");
    }
}

#[tokio::test]
async fn a_turn_asks_again_only_once() {
    for ratio in [false, true] {
        let (url, requests) = model(vec![Answer::Empty, Answer::Read, Answer::Empty]).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "seven\n").unwrap();
        let session = start(&url, dir.path(), ratio, false);
        let events = turn(&session, "read it").await;
        assert!(told_of_no_answer(&events), "{events:?}");
        assert_eq!(sent(&requests).len(), 3, "ratio: {ratio}");
    }
}

#[tokio::test]
async fn the_reported_usage_holds_both_requests() {
    let (url, requests) = model(vec![
        Answer::Empty,
        Answer::Text("hello"),
        Answer::Text("bye"),
    ])
    .await;
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits {
        program: REPORT,
        ..Limits::default()
    };
    let session = start_with(&url, dir.path(), true, false, limits);
    turn(&session, "first").await;
    turn(&session, "second").await;
    // The first turn's reply, as the second turn's request carries it.
    let requests = sent(&requests);
    let reply = "used 200 14; spent 214 $0.000214 2";
    assert!(
        requests[2].iter().any(|m| m["content"] == reply),
        "{:?}",
        requests[2]
    );
}

/// A budget that lets the second request through, with the user stopping the session while it is
/// asked.
#[derive(Debug)]
struct StopsWhileAsked {
    seen: Requests,
    session: Arc<std::sync::OnceLock<Arc<Session>>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl BudgetGate for StopsWhileAsked {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        if !sent(&self.seen).is_empty()
            && let Some(session) = self.session.get()
        {
            // The request that would follow has to see the stop where it is recorded: nothing
            // here waits for it to reach the running call.
            session.stop();
            self.stopped
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        BudgetVerdict::Go
    }

    fn confirm(&self, _key: &str) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_before_the_second_request_starts_no_model_request() {
    let (url, requests) = model(vec![Answer::Empty, Answer::Text("hello")]).await;
    let dir = tempfile::tempdir().unwrap();
    let held = Arc::new(std::sync::OnceLock::new());
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = StopsWhileAsked {
        seen: Arc::clone(&requests),
        session: Arc::clone(&held),
        stopped: Arc::clone(&stopped),
    };
    let limits = Limits {
        gate: Some(Arc::new(gate)),
        ..Limits::default()
    };
    let session = Arc::new(start_with(&url, dir.path(), true, false, limits));
    held.set(Arc::clone(&session)).unwrap();

    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    // The turn's end is told after its last request, so none can follow it.
    let failed = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.expect("the session's events").event {
                SessionEvent::TurnFailed { message } => break message,
                SessionEvent::TurnCompleted { .. } => panic!("the stopped turn went on"),
                _ => {}
            }
        }
    })
    .await
    .expect("the stopped turn ends");
    assert!(
        failed.starts_with(imperium_protocol::session::STOPPED_BY_USER),
        "{failed}"
    );
    assert!(
        stopped.load(std::sync::atomic::Ordering::SeqCst),
        "the budget was asked"
    );
    assert_eq!(sent(&requests).len(), 1);
}
