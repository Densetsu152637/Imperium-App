//! What a Ratio profile's calls to a local model carry: the model's own reply limit, so calls
//! made side by side fit the pool, and the effort and thinking the program asks for, else the
//! session's; a hosted model's calls carry what they always did; and what the
//! session is told when a profile goes on after the answer.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, Effort, LocalLease, LocalModels, LocalRequest};
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, compile};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::Endpoint;
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// The reply limit of the local model.
const REPLY_CAP: u32 = 700;

type Bodies = Arc<Mutex<Vec<Value>>>;

/// A server that answers every call `reply` and keeps what it was sent.
async fn serve(reply: &'static str) -> (String, Bodies) {
    let bodies = Bodies::default();
    let seen = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            seen.lock().unwrap().push(body);
            async move {
                let chunk = json!({"choices":[{"delta":{"content":reply},"finish_reason":"stop"}]});
                format!("data: {chunk}\n\ndata: [DONE]\n\n")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

/// A loaded model with a reply limit; remembers what each lease was asked for.
#[derive(Debug)]
struct Runtime {
    url: String,
    asked: Mutex<Vec<LocalRequest>>,
    /// The most tokens a call may think at medium effort.
    allowance: Option<u32>,
}

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        Some(32_768)
    }

    fn reply_cap(&self, _model: &str) -> Option<u64> {
        Some(u64::from(REPLY_CAP))
    }

    fn thinking_allowance(&self, _model: &str) -> Option<u32> {
        self.allowance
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
        self.asked.lock().unwrap().push(request);
        let room = (!request.uncapped).then_some(REPLY_CAP);
        Box::pin(async move { Ok(LocalLease::new(self.url.clone(), Some(0), room, ())) })
    }
}

/// The Consul package this repository ships, for a profile that imports it.
fn add_consul(registry: &mut MemoryRegistry) {
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("consul").expect("a package name"),
    );
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses/consul");
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path
            .extension()
            .is_some_and(|extension| extension == "ratio")
        {
            let name = path.file_name().unwrap().to_str().unwrap();
            let file = RelPath::parse(name).unwrap();
            if name == "main.ratio" {
                registry.set_entry(&package, file.clone());
            }
            registry.add_file(&package, file, std::fs::read(&path).unwrap());
        }
    }
}

/// A session of the profile `source` on the model at `url`, `local` or hosted; its folder lives as
/// long as it.
fn start(
    source: &str,
    url: &str,
    runtime: &Arc<Runtime>,
    local: bool,
) -> (Session, tempfile::TempDir) {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("thinker").expect("a package name"),
    );
    let main = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, source.as_bytes().to_vec());
    add_consul(&mut registry);
    let harness = Harness {
        program: compile(&registry, "user:thinker")
            .unwrap_or_else(|error| panic!("the profile does not compile: {error:?}")),
        source: "user".into(),
        aliases: [("princeps".to_owned(), None)].into(),
        settings: Default::default(),
        headless: false,
        cost_cap: None,
        token_cap: None,
        // What the daemon knows before the local runtime is asked: no reply limit.
        card: Card {
            max_output: None,
            window: None,
            prices: None,
            local,
            structured: ratio::host::Structured::None,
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
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(ResolvedModel {
                spec: "llamacpp:m".into(),
                endpoint: Endpoint {
                    base_url: url.into(),
                    api_key: None,
                },
                model: "m".into(),
                pricing: None,
                local,
                context_window: None,
                kind: "llamacpp".into(),
                reasoning: Some(true),
            }),
            local: Some(Arc::clone(runtime) as Arc<dyn LocalModels>),
            max_steps: 8,
            ..common::session_config(
                "s".into(),
                Workspace::new(dir.path()).unwrap(),
                dir.path().join(".sessions/s.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: Some(Arc::new(harness)),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    (session, dir)
}

/// Runs one turn of `source` on the local model; gives its events.
async fn turn(source: &str, url: &str, runtime: &Arc<Runtime>) -> Vec<SessionEvent> {
    let (session, _dir) = start(source, url, runtime, true);
    run(&session).await
}

/// Runs one turn of `session`; gives its events.
async fn run(session: &Session) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .expect("an event within 15 s")
            .unwrap()
            .event;
        if let SessionEvent::TurnFailed { message, .. } = &event {
            panic!("the turn failed: {message}");
        }
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if done {
            return seen;
        }
    }
}

async fn local(reply: &'static str) -> (String, Bodies, Arc<Runtime>) {
    let (url, bodies) = serve(reply).await;
    let runtime = Arc::new(Runtime {
        url: url.clone(),
        asked: Mutex::default(),
        allowance: None,
    });
    (url, bodies, runtime)
}

const EFFORTS: &str = r#"meta { name: "thinker", version: "0.1.0", description: "effort test" }

harness quiet(question: Str) -> Untrusted<Str>
  with { context: none, tools: [], thinking: { off: true } }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

harness brief(question: Str) -> Untrusted<Str>
  with { context: none, tools: [], effort: low }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

harness deep(question: Str) -> Untrusted<Str>
  with { context: none, tools: [], effort: high }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

harness plain(question: Str) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let answers = [quiet("a"), brief("b"), deep("c"), plain("d")]
  { text: "{list.len(answers)} answers", status: ReplyStatus.done }
}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_programs_thinking_reaches_the_model_and_its_calls_ask_for_the_reply_limit() {
    let (url, bodies, runtime) = local("yes").await;
    let seen = turn(EFFORTS, &url, &runtime).await;

    let bodies = bodies.lock().unwrap();
    let sent: Vec<_> = bodies
        .iter()
        .map(|body| {
            (
                body["chat_template_kwargs"]["enable_thinking"].clone(),
                body["reasoning_effort"].clone(),
            )
        })
        .collect();
    assert_eq!(
        sent,
        [
            // Off is off, with no effort beside it, which some templates refuse; low thinks
            // briefly; a program that asks for nothing has the session's effort.
            (json!(false), Value::Null),
            (Value::Null, json!("low")),
            (Value::Null, json!("high")),
            (Value::Null, json!("medium")),
        ]
    );
    // Not the whole window: the lease that reserves the limit is enough and is kept.
    assert!(
        bodies.iter().all(|body| body["max_tokens"] == REPLY_CAP),
        "{bodies:?}"
    );
    let asked = runtime.asked.lock().unwrap();
    assert_eq!(asked.len(), 4);
    assert!(asked.iter().all(|request| !request.uncapped));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, SessionEvent::Notice { message }
                if message.contains("effort"))),
        "nothing the program asked was left out: {seen:?}"
    );
}

const CHECKED: &str = r#"meta { name: "thinker", version: "0.1.0", description: "review notice test" }

harness reviewer(answer: Untrusted<Str>) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  model.generate(prompt {
    system "Find a defect."
    data answer as "answer"
  })
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let reply = model.chat(conv)
  let first = reviewer(reply.text)
  let second = reviewer(first)
  { text: reply.text, status: if text.is_empty(second) { ReplyStatus.stopped } else { ReplyStatus.done } }
}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_is_told_once_that_its_answer_is_being_checked() {
    let (url, _, runtime) = local("yes").await;
    let seen = turn(CHECKED, &url, &runtime).await;
    let at = |wanted: &dyn Fn(&SessionEvent) -> bool| seen.iter().position(wanted);
    let told: Vec<_> = seen
        .iter()
        .filter(|event| {
            matches!(event, SessionEvent::Notice { message }
                if message.starts_with("checking the answer"))
        })
        .collect();
    assert_eq!(told.len(), 1, "{seen:?}");
    let answer = at(&|event| matches!(event, SessionEvent::TextDelta { .. }));
    let notice = at(&|event| {
        matches!(event, SessionEvent::Notice { message }
            if message.starts_with("checking the answer"))
    });
    let review = at(&|event| matches!(event, SessionEvent::HarnessCallStarted { .. }));
    assert!(answer.is_some(), "{seen:?}");
    assert!(answer < notice && notice < review, "{seen:?}");
}

const PLAIN: &str = r#"meta { name: "thinker", version: "0.1.0", description: "session effort test" }

harness plain(question: Str) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  { text: plain("a"), status: ReplyStatus.done }
}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_session_effort_reaches_a_profiles_next_call_with_its_limit() {
    let (url, bodies) = serve("yes").await;
    let runtime = Arc::new(Runtime {
        url: url.clone(),
        asked: Mutex::default(),
        allowance: Some(4_096),
    });
    let (session, _dir) = start(PLAIN, &url, &runtime, true);
    run(&session).await;
    session.set_effort(Effort::Max);
    run(&session).await;
    let efforts: Vec<_> = bodies
        .lock()
        .unwrap()
        .iter()
        .map(|body| body["reasoning_effort"].clone())
        .collect();
    // `max` is sent as `high`, the most every server takes; the limit is what tells them apart.
    assert_eq!(efforts, [json!("medium"), json!("high")]);
    // Beside a reply limit of 700, all of it kept for the answer: 4,096 at medium, 16,384 at max.
    let asked = runtime.asked.lock().unwrap();
    let extra: Vec<_> = asked.iter().map(|request| request.extra_reply).collect();
    assert_eq!(extra, [4_096, 16_384]);
}

const REVIEW: &str = r#"meta { name: "thinker", version: "0.1.0", description: "review limits test" }

import user:consul { consul, on_local, CriticMethod, Kind, PRINCEPS }

const CHANGE = "File: stats.py (edited)\n@@ -1 +1 @@\n-return 0\n+return sum(values) / len(values)"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let light = on_local(PRINCEPS)
  let all = consul(CHANGE, Kind.diff, "Goal: average the values.", light: light) with { thinking: { off: light } }
  let one = consul(CHANGE, Kind.diff, "Goal: average the values.", only: [CriticMethod.counter_model], light: light) with { thinking: { off: light } }
  { text: "{list.len(all.failed) + list.len(one.failed)} failed", status: ReplyStatus.done }
}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consuls_methods_answer_short_and_without_thinking_and_a_narrowed_review_asks_once() {
    let (url, bodies, runtime) = local(r#"{"findings": []}"#).await;
    turn(REVIEW, &url, &runtime).await;
    let bodies = bodies.lock().unwrap();
    // Counter-model and defeaters, then counter-model alone: the change cites no URL and holds no
    // arithmetic, so grounding and reproduce ask nothing.
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    for body in bodies.iter() {
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"], false,
            "{body}"
        );
        // The method's own 1,500 is above this model's limit of 700.
        assert_eq!(body["max_tokens"], REPLY_CAP, "{body}");
        assert_eq!(
            body["temperature"], 0.0,
            "a method's own limit leaves the review's temperature: {body}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosted_reviewer_keeps_its_thinking_and_its_reply_length() {
    let (url, bodies, runtime) = local(r#"{"findings": []}"#).await;
    let (session, _dir) = start(REVIEW, &url, &runtime, false);
    run(&session).await;
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    for body in bodies.iter() {
        for lighter in ["chat_template_kwargs", "max_tokens"] {
            assert!(body.get(lighter).is_none(), "{lighter}: {body}");
        }
        assert_eq!(body["reasoning_effort"], "medium", "the session's: {body}");
    }
}

/// The efforts the requests in `bodies` carried.
fn efforts(bodies: &Bodies) -> Vec<Value> {
    let bodies = bodies.lock().unwrap();
    bodies
        .iter()
        .map(|body| body["reasoning_effort"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosted_model_has_the_sessions_effort_where_the_program_asks_none() {
    let (url, bodies, runtime) = local("yes").await;
    let (session, _dir) = start(EFFORTS, &url, &runtime, false);
    session.set_effort(Effort::Max);
    run(&session).await;
    // The program's own efforts win, and its "thinking off" is the least; `max` goes as `high`.
    assert_eq!(
        efforts(&bodies),
        [json!("low"), json!("low"), json!("high"), json!("high")]
    );
    session.set_effort(Effort::Low);
    run(&session).await;
    assert_eq!(efforts(&bodies)[7], "low", "the next call has the new one");
    // Nothing else is added: no switch, no reply limit, no slot.
    let bodies = bodies.lock().unwrap();
    assert!(
        bodies.iter().all(|body| {
            body.get("chat_template_kwargs").is_none() && body.get("max_tokens").is_none()
        }),
        "{bodies:?}"
    );
    assert!(runtime.asked.lock().unwrap().is_empty());
}

const CAPPED: &str = r#"meta { name: "thinker", version: "0.1.0", description: "reply cap test" }

harness short(question: Str) -> Untrusted<Str>
  with { context: none, tools: [] }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  }, opts: { sampling: { max_tokens: 64 } })
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let answers = [short("a")]
  { text: "{list.len(answers)} answers", status: ReplyStatus.done }
}
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosted_reply_the_program_caps_is_not_made_to_think_more() {
    let (url, bodies, runtime) = local("yes").await;
    let (session, _dir) = start(CAPPED, &url, &runtime, false);
    session.set_effort(Effort::High);
    run(&session).await;
    let body = bodies.lock().unwrap()[0].clone();
    assert_eq!(body["max_tokens"], 64, "{body}");
    assert!(body.get("reasoning_effort").is_none(), "{body}");
}
