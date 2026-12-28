//! A Ratio harness's own model calls count against the session's budget gate, which is what holds
//! a scheduled run to its token and cost limits.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, compile};
use imperium_engine::{BudgetGate, BudgetVerdict, Session, SessionConfig, SessionOptions};
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::json;

const TWICE: &str = r#"meta { name: "twice", version: "0.1.0", description: "two model calls" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let first = model.chat(conv)
  let second = model.chat(conv)
  { text: second.text, status: ReplyStatus.done }
}
"#;

#[derive(Debug, Default)]
struct Counted(Mutex<Vec<u64>>);

impl BudgetGate for Counted {
    fn check(&self, _spec: &str) -> BudgetVerdict {
        BudgetVerdict::Go
    }

    fn used(&self, tokens: u64, _cost_usd: f64) {
        self.0.lock().unwrap().push(tokens);
    }

    fn confirm(&self, _key: &str) {}
}

#[tokio::test]
async fn each_model_call_of_a_harness_is_counted_once() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let text = json!({"choices": [{"delta": {"content": "ok"}}]});
            let usage = json!({"choices": [],
                "usage": {"prompt_tokens": 600, "completion_tokens": 400}});
            (
                [("content-type", "text/event-stream")],
                format!("data: {text}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
            )
        }),
    );
    let url = crate::common::serve_chat(app).await;

    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(Source::User, ratio::PackageName::parse("twice").unwrap());
    let main = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, TWICE.as_bytes().to_vec());
    let program = compile(&registry, "user:twice").expect("the program compiles");

    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(Counted::default());
    let harness = Harness {
        program,
        source: "user".into(),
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
        keys: Keys::derive(&[3; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    };
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            budget_gate: Some(Arc::clone(&gate) as Arc<dyn BudgetGate>),
            ..crate::common::session_config(
                "s".into(),
                Workspace::new(dir.path()).unwrap(),
                dir.path().join(".journal/s.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: Some(Arc::new(harness)),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!(*gate.0.lock().unwrap(), vec![1000, 1000]);
    session.stop();
}
