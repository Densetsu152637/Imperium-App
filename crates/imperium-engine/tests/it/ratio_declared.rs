//! `meta.harness` (RH-10): a turn declares the harnesses the session's model wrote in earlier
//! turns and those the user's settings name. An authored one runs contained and its result is
//! untrusted; anything else is a named error that runs nothing.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_config::ProviderTools;
use imperium_engine::ratio::{AuthoredConfig, Harness, Keys, MemoryJournal, Program, compile};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// The root: the model's calls are dispatched, then the named harness is run.
const ROOT: &str = r#"meta { version: "1.0.0" }

type Echo = harness(Untrusted<Str>) -> Untrusted<Str>

@turn @allow(model_guard)
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let conv = context.main()
  context.append_turn(conv, turn)
  let reply = model.chat(conv)
  if not reply.tool_calls.is_empty() {
    tools.dispatch_all(conv, reply.tool_calls)
  }
  let said = match result(|| meta.harness::<Echo>("NAME")) {
    Ok { value } => match result(|| value("hi")) {
      Ok { value } => "ran {value}",
      Err { error } => "raised {text.show(error)}",
    },
    Err { error } => "refused {text.show(error)}",
  }
  { text: said, status: ReplyStatus.done }
}
"#;

const ECHO: &str = r#"meta { version: "1.0.0" }

pub harness echo(x: Untrusted<Str>) -> Untrusted<Str> {
  x
}
"#;

const NEWER: &str = r#"meta { version: "2.0.0" }

pub harness echo(x: Untrusted<Str>) -> Untrusted<Str> {
  "newer {x}"
}
"#;

const READS: &str = r#"meta { version: "1.0.0" }

pub harness echo(x: Untrusted<Str>) -> Untrusted<Str> {
  tools.call_tool("read_file", json.encode({ path: "kept.txt" })).text
}
"#;

fn program(name: &str) -> Program {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(Source::User, ratio::PackageName::parse("root").unwrap());
    let file = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, file.clone());
    registry.add_file(&package, file, ROOT.replace("NAME", name).into_bytes());
    compile(&registry, "user:root").unwrap_or_else(|e| panic!("the root does not compile: {e:?}"))
}

fn harness(program: Program) -> Arc<Harness> {
    Arc::new(Harness {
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
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    })
}

/// Runs one turn per entry of `writes`: the model first writes that source as `echo`, when it
/// is one. Gives each turn's reply.
async fn run(name: &str, on: bool, writes: &[Option<&str>]) -> Vec<String> {
    let turns: Arc<Mutex<std::collections::VecDeque<Option<String>>>> = Arc::new(Mutex::new(
        writes.iter().map(|w| w.map(str::to_owned)).collect(),
    ));
    let url = crate::common::serve_chat(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let next = turns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()
                .flatten();
            let chunk: Value = match next {
                Some(source) => json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                    "id": "call-0", "function": {"name": "write_harness", "arguments":
                    json!({"name": "echo", "source": source, "description": "a test"})
                        .to_string()}}]}}]}),
                None => json!({"choices": [{"delta": {"content": "ok"}}]}),
            };
            async move { crate::common::sse(chunk) }
        }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("kept.txt"), "kept words").unwrap();
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Full);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            ..crate::common::session_config(
                "declared".into(),
                Workspace::new(&project)
                    .unwrap()
                    .with_permissions(permissions),
                dir.path().join("s.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: Some(harness(program(name))),
            authored: on.then(|| AuthoredConfig {
                budget: Default::default(),
                limits: ratio::Limits::default(),
                provider_tools: ProviderTools {
                    endpoints: [("fake".to_owned(), false)].into(),
                    ..Default::default()
                },
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut events = session.subscribe();
    let mut replies = Vec::new();
    for _ in writes {
        session.send("go".into()).unwrap();
        let mut said = String::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("an event")
                .unwrap();
            if event.agent_id != ROOT_AGENT {
                continue;
            }
            let done = matches!(
                event.event,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
            );
            // Streamed text is joined: the key mask splits one reply over several deltas.
            match &event.event {
                SessionEvent::TextDelta { text } => said.push_str(text),
                other => said.push_str(&format!("\n{other:?}\n")),
            }
            if done {
                break;
            }
        }
        replies.push(said);
    }
    session.stop();
    replies
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_written_harness_loads_from_the_next_turn() {
    let turns = run("authored:session/echo", true, &[Some(ECHO), None]).await;
    assert!(turns[0].contains("refused"), "{}", turns[0]);
    assert!(turns[0].contains("next turn"), "{}", turns[0]);
    assert!(turns[1].contains("ran hi"), "{}", turns[1]);
    let turns = run(
        "authored:session/echo",
        true,
        &[Some(ECHO), Some(NEWER), None],
    )
    .await;
    assert!(turns[2].contains("ran newer hi"), "{}", turns[2]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_authored_harness_runs_contained() {
    let turns = run("authored:session/echo", true, &[Some(READS), None]).await;
    assert!(turns[1].contains("raised"), "{}", turns[1]);
    assert!(!turns[1].contains("ran kept words"), "{}", turns[1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_undeclared_loads() {
    for (name, on) in [
        ("authored:session/echo", false),
        ("plugin:acme/tools.echo", true),
        ("project:probe.echo", true),
        ("user:unknown.echo", true),
    ] {
        let turns = run(name, on, &[None]).await;
        assert!(turns[0].contains("refused"), "{name}: {}", turns[0]);
    }
}
