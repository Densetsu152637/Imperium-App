//! A profile's run whose pool worker is lost, with nothing moving it to another worker (the
//! engine moves no run, as with `pool-ratio-resume` off): it is reported failed, its checkpoint
//! keeps the brief, and resuming it starts from that conversation.

mod common;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels};
use imperium_engine::ratio::{
    Harness, HarnessNamer, Keys, MemoryJournal, SubagentHarness, SubagentHarnesses, compile,
};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_models::{
    ChatClients, Endpoint, PlaceAsk, Placed, PoolPlacer, RemoteAsk, RemoteEvent, RemoteFuture,
    RemoteOffer, RemoteTask,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};
use tokio::sync::broadcast;

const BRIEF: &str = "MARK-BRIEF list the files";
const STARTED_THERE: &str = "I started this on the pool worker";
const AGAIN: &str = "MARK-AGAIN go on";

/// A profile whose task makes one model call, over its whole conversation.
const PROFILE: &str = r#"meta { name: "worker", version: "0.1.0", description: "test profile: one model call" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let reply = model.chat(conv)
  { text: reply.text, ok: true }
}
"#;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Offers the profile as one that came with the app.
#[derive(Debug)]
struct Registry;

impl SubagentHarnesses for Registry {
    fn resolve(&self, _name: &str, _by: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        let mut reg = MemoryRegistry::new();
        let pkg = PackageId::new(
            Source::User,
            ratio::PackageName::parse("worker").expect("a package name"),
        );
        let rel = RelPath::parse("main.ratio").unwrap();
        reg.set_entry(&pkg, rel.clone());
        reg.add_file(&pkg, rel, PROFILE.as_bytes().to_vec());
        let program = compile(&reg, "user:worker").map_err(|e| format!("{e:?}"))?;
        Ok(SubagentHarness {
            harness: Harness {
                program,
                source: "std".into(),
                aliases: Default::default(),
                settings: Default::default(),
                headless: false,
                cost_cap: None,
                token_cap: None,
                card: Card {
                    max_output: Some(4000),
                    window: Some(32_768),
                    prices: None,
                    local: false,
                    structured: ratio::host::Structured::None,
                    logprobs: false,
                    thinking_cap: false,
                    reasoning_stream: false,
                },
                watch: None,
                keys: Keys::derive(&[9; 32]),
                journal: Arc::new(MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: ratio::Limits::default(),
            },
            notices: Vec::new(),
        })
    }
}

/// A worker that takes the profile's run and is lost at once.
struct Pool(Arc<Mutex<Option<(String, String)>>>);

impl PoolPlacer for Pool {
    fn place(&self, _ask: &PlaceAsk<'_>) -> Option<Result<Placed, String>> {
        Some(Ok(Placed {
            id: "w".into(),
            name: "w".into(),
            counts_as_local: true,
        }))
    }

    fn offer(&self, ask: RemoteAsk) -> RemoteFuture<'_, Result<Box<dyn RemoteOffer>, String>> {
        *lock(&self.0) = ask.profile;
        Box::pin(async { Ok(Box::new(Offer) as Box<dyn RemoteOffer>) })
    }

    fn profiles_on(&self) -> bool {
        true
    }

    fn accepts_profile(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}

struct Offer;

impl RemoteOffer for Offer {
    fn sent(&self) -> &[String] {
        &[]
    }

    fn left_out(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn approved(&self) -> bool {
        true
    }

    fn start(
        self: Box<Self>,
        _prompt: String,
    ) -> RemoteFuture<'static, Result<Box<dyn RemoteTask>, String>> {
        Box::pin(async { Ok(Box::new(Lost) as Box<dyn RemoteTask>) })
    }
}

struct Lost;

impl RemoteTask for Lost {
    fn sent_as(&self) -> (String, u32) {
        ("t1".into(), 30)
    }

    fn next(&mut self) -> RemoteFuture<'_, RemoteEvent> {
        Box::pin(async { RemoteEvent::Lost })
    }

    fn decide<'a>(&'a mut self, _call_id: &'a str, _allow: bool) -> RemoteFuture<'a, ()> {
        Box::pin(async {})
    }
}

#[derive(Debug)]
struct Loaded(String);

impl LocalModels for Loaded {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.0.clone(), Some(0), None, ())) })
    }
}

/// The root delegates once and collects the report; a run that carries the checkpoint answers.
fn reply(body: &Value) -> Value {
    let last = body["messages"].as_array().and_then(|m| m.last());
    let role = last.and_then(|m| m["role"].as_str()).unwrap_or_default();
    let content = last.and_then(|m| m["content"].as_str()).unwrap_or_default();
    let call = |name: &str, arguments: Value| {
        json!({"tool_calls": [{"index": 0, "id": name, "function": {"name": name,
            "arguments": arguments.to_string()}}]})
    };
    if body.to_string().contains(STARTED_THERE) {
        json!({"content": "done here"})
    } else if role == "user" {
        call(
            "spawn_agent",
            json!({"brief": BRIEF, "run_there": true, "machine": "w",
                "harness": "user:worker"}),
        )
    } else if content.starts_with("started ") {
        call("await_tasks", json!({}))
    } else {
        json!({"content": "over"})
    }
}

/// The next task that reports: its id, whether it was ok, and the report.
async fn finished(events: &mut broadcast::Receiver<AgentEvent>) -> (String, bool, String) {
    let wait = async {
        loop {
            if let SessionEvent::TaskFinished {
                task_id,
                ok,
                report,
                ..
            } = events.recv().await.unwrap().event
            {
                break (task_id, ok, report);
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the task reports within 30 s")
}

#[tokio::test]
async fn a_profile_run_whose_worker_is_lost_fails_and_resumes_from_its_checkpoint() {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let chunk = json!({"choices": [{"delta": reply(&body)}]});
            lock(&seen).push(body);
            async move {
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let dir = tempfile::tempdir().unwrap();
    let asked = Arc::new(Mutex::new(None));
    let mut clients = ChatClients::default();
    clients.set_placer(Arc::new(Pool(Arc::clone(&asked))));
    let local: Arc<dyn LocalModels> = Arc::new(Loaded(base_url.clone()));
    let session = Session::spawn_with(
        SessionConfig {
            local: Some(local),
            model: Some(ResolvedModel {
                spec: "fake:model".into(),
                endpoint: Endpoint {
                    base_url,
                    api_key: None,
                },
                model: "model".into(),
                local: true,
                context_window: None,
                kind: "openai".into(),
                reasoning: None,
                pricing: None,
            }),
            clients,
            max_steps: 4,
            ..common::session_config(
                "test".into(),
                Workspace::new(dir.path()).unwrap(),
                dir.path().join(".journal/test.jsonl"),
            )
        },
        SessionOptions {
            subagent_harnesses: Some(Arc::new(Registry)),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("delegate".into()).unwrap();
    let (task, ok, report) = finished(&mut events).await;
    assert!(!ok, "{report}");
    assert!(
        report.contains("was lost") && report.contains("checkpoint is kept"),
        "{report}"
    );
    assert_eq!(
        lock(&asked).as_ref().map(|profile| profile.0.as_str()),
        // A profile goes by its qualified name, by which the worker finds it.
        Some("user:worker"),
        "the run sent no profile"
    );
    // The root's turn ends first, so the lost run has settled.
    let ended = async {
        loop {
            let event = events.recv().await.unwrap();
            if event.agent_id == ROOT_AGENT
                && matches!(event.event, SessionEvent::TurnCompleted { .. })
            {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), ended)
        .await
        .expect("the root's turn ends within 30 s");
    let before = lock(&bodies).len();

    session.resume_agent(&task, AGAIN.into()).unwrap();
    let (_, ok, report) = finished(&mut events).await;
    assert!(ok, "{report}");
    let first = lock(&bodies)[before..]
        .iter()
        .find(|body| body.to_string().contains(AGAIN))
        .cloned()
        .expect("the resumed run asks its model");
    let messages = first["messages"].as_array().unwrap();
    let at = |role: &str, text: &str| {
        messages
            .iter()
            .position(|m| m["role"] == role && m["content"].to_string().contains(text))
    };
    let brief = at("user", BRIEF).expect("the brief of the checkpoint");
    let there = at("assistant", STARTED_THERE).expect("what the checkpoint says was done");
    assert!(brief < there, "{messages:?}");
}
