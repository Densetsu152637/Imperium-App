//! Item 64 scenarios through `std:consul_escalation` (RH-13/ITEM64), with a scripted model:
//! the root and its subagent both run the package, and the critic is the one the user's
//! `[harness.settings."std:consul_escalation"]` names. `user:consul` here is a stand-in with the
//! type the package asks for, so a script can tell its requests from the inline critic's.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_engine::ratio::{
    Declarable, Harness, HarnessNamer, Keys, MemoryJournal, Program, SubagentHarness,
    SubagentHarnesses, compile,
};
use imperium_engine::{LoopGuardConfig, Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

const CRITIC: &str = r#"meta { version: "1.0.0" }

pub harness critic(work: Untrusted<Str>, goals: Untrusted<Str>, kind: Str) -> Untrusted<Critique>
  with { context: none, tools: [], permissions: { mode: plan } }
{
  model.generate_as::<Critique>(prompt {
    system "STAND-IN CRITIC"
    data work as "work"
    data goals as "goals"
    format Critique
  })
}
"#;

const NAMED: &str = "STAND-IN CRITIC";
const INLINE: &str = "You are Consul, a critic";
const BRIEF: &str = "do the job";
const TAKEN_OVER: &str = "From here you are Consul";
const FALLBACK: &str = "`user:missing` is not declared: it does not load";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn program(critic: &str) -> Program {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(Source::User, ratio::PackageName::parse("consul").unwrap());
    let file = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, file.clone());
    registry.add_file(&package, file, critic.as_bytes().to_vec());
    let mut program = compile(&MemoryRegistry::new(), "std:consul_escalation")
        .unwrap_or_else(|e| panic!("the package does not compile: {e:?}"));
    program.declare_from(Declarable::new(registry));
    program
}

fn harness(setting: &str) -> Harness {
    let settings = BTreeMap::from([(
        "std:consul_escalation".to_owned(),
        BTreeMap::from([("critic".to_owned(), setting.to_owned())]),
    )]);
    Harness {
        program: program(CRITIC),
        source: "std".into(),
        aliases: [("princeps".to_owned(), None)].into(),
        settings,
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
    }
}

#[derive(Debug)]
struct Registry(String);

impl SubagentHarnesses for Registry {
    fn resolve(&self, _: &str, _: HarnessNamer<'_>) -> Result<SubagentHarness, String> {
        Ok(SubagentHarness {
            harness: harness(&self.0),
            notices: Vec::new(),
        })
    }
}

/// What the scripted model does next, for the root and for the subagent.
struct Script {
    root: Vec<(&'static str, Value)>,
    sub: Vec<Turn>,
    /// The named critic's verdicts, in order; past them it passes.
    verdicts: Vec<bool>,
}

enum Turn {
    Call(&'static str, Value),
    Say(&'static str),
}

struct Seen {
    requests: Vec<String>,
    events: Vec<String>,
}

fn verdict(pass: bool) -> Value {
    let issues = if pass {
        json!([])
    } else {
        json!([{"severity": "major", "problem": "not done"}])
    };
    json!({"choices": [{"delta": {"content":
        json!({"pass": pass, "issues": issues, "summary": "judged"}).to_string()}}]})
}

fn tool(n: usize, name: &str, arguments: &Value) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": format!("call-{n}"),
        "function": {"name": name, "arguments": arguments.to_string()}}]}}]})
}

async fn run(setting: &str, script: Script) -> Seen {
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let state = Arc::new(Mutex::new((script, 0_usize)));
    let seen = Arc::clone(&requests);
    let url = crate::common::serve_chat(Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let text = body.to_string();
            lock(&seen).push(text.clone());
            let mut guard = lock(&state);
            let (script, n) = &mut *guard;
            *n += 1;
            let done = |text: &str| json!({"choices": [{"delta": {"content": text}}]});
            let chunk = if text.contains(NAMED) || text.contains(INLINE) {
                verdict(script.verdicts.is_empty() || script.verdicts.remove(0))
            } else if body.get("tools").is_none() {
                verdict(true)
            } else if !text.contains("ROOT-REQUEST") {
                match (!script.sub.is_empty()).then(|| script.sub.remove(0)) {
                    Some(Turn::Call(name, arguments)) => tool(*n, name, &arguments),
                    Some(Turn::Say(words)) => done(words),
                    None => done("finished"),
                }
            } else if script.root.is_empty() {
                done("finished")
            } else {
                let (name, arguments) = script.root.remove(0);
                tool(*n, name, &arguments)
            };
            async move { crate::common::sse(chunk) }
        }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Default);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            max_steps: 0,
            loop_guard: LoopGuardConfig::off(),
            ..crate::common::session_config(
                "consul".into(),
                Workspace::new(&project)
                    .unwrap()
                    .with_permissions(permissions),
                dir.path().join("s.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: Some(Arc::new(harness(setting))),
            subagent_harnesses: Some(Arc::new(Registry(setting.to_owned()))),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut stream = session.subscribe();
    session.send("ROOT-REQUEST".into()).unwrap();
    let mut events = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), stream.recv())
            .await
            .unwrap_or_else(|_| panic!("no event within 30 s: {events:?}"))
            .unwrap();
        let root = event.agent_id == imperium_protocol::session::ROOT_AGENT;
        if let SessionEvent::PermissionRequested {
            request_id, tool, ..
        } = &event.event
        {
            // Delegating is allowed; what the subagent asks for is declined with a comment.
            let decision = if tool == "spawn_agent" {
                PermissionDecision::Allow
            } else {
                PermissionDecision::deny_with("no")
            };
            session.respond(*request_id, decision).unwrap();
        }
        let done = root
            && matches!(
                event.event,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
            );
        events.push(format!("{:?}", event.event));
        if done {
            break;
        }
    }
    session.stop();
    let requests = lock(&requests).clone();
    Seen { requests, events }
}

/// The root delegates and collects the report: a turn does not wait for its subagents by itself.
fn delegate() -> Vec<(&'static str, Value)> {
    vec![
        (
            "spawn_agent",
            json!({"brief": BRIEF, "harness": "std:consul_escalation"}),
        ),
        ("await_tasks", json!({"task_ids": ["t1"]})),
    ]
}

impl Seen {
    fn took_over(&self) -> bool {
        self.events
            .iter()
            .any(|e| e.contains("Consul is taking over"))
    }

    fn fallbacks(&self) -> usize {
        self.events.iter().filter(|e| e.contains(FALLBACK)).count()
    }
}

/// A failing tool and a critic's rejection are two rejections of one task: Consul takes over in
/// the same conversation, and the work it directed is reviewed by another critic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_named_critic_rejects_and_consul_takes_over() {
    let first = [
        Turn::Call("read_file", json!({"path": "missing.txt"})),
        Turn::Call(
            "write_file",
            json!({"path": "a.txt", "content": "declined"}),
        ),
    ];
    for rejected in first {
        let seen = run(
            "user:consul.critic",
            Script {
                root: delegate(),
                sub: vec![rejected, Turn::Say("first try"), Turn::Say("second try")],
                verdicts: vec![false],
            },
        )
        .await;
        assert!(seen.took_over(), "{:?}", seen.events);
        assert_eq!(seen.fallbacks(), 0, "{:?}", seen.events);
        let named = seen.requests.iter().filter(|r| r.contains(NAMED)).count();
        assert_eq!(
            named, 1,
            "the named critic reviews only before the takeover"
        );
        let after = seen
            .requests
            .iter()
            .find(|r| r.contains(TAKEN_OVER))
            .expect("a request after the takeover");
        assert!(
            after.contains("first try") && after.contains(BRIEF),
            "{after}"
        );
        assert!(
            seen.requests
                .iter()
                .any(|r| !r.contains(NAMED) && r.contains("claims nothing the transcript")),
            "an independent critic reviews the second report"
        );
    }
}

/// A plan sent alone is reviewed before anything of it runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lone_plan_is_critiqued_before_execution() {
    let seen = run(
        "user:consul.critic",
        Script {
            root: vec![(
                "update_plan",
                json!({"steps": [{"title": "guess", "status": "pending"}]}),
            )],
            sub: Vec::new(),
            verdicts: vec![false],
        },
    )
    .await;
    assert!(
        seen.requests
            .iter()
            .any(|r| r.contains("before any step ran")),
        "{:?}",
        seen.events
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subagents_question_reaches_the_dispatcher() {
    let seen = run(
        "user:consul.critic",
        Script {
            root: delegate(),
            sub: vec![Turn::Say("QUESTION: which file?")],
            verdicts: Vec::new(),
        },
    )
    .await;
    assert!(
        seen.requests
            .iter()
            .any(|r| r.contains("ROOT-REQUEST") && r.contains("which file?")),
        "{:?}",
        seen.events
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unusable_critic_setting_falls_back_to_the_inline_one_with_one_warning() {
    let seen = run(
        "user:missing.critic",
        Script {
            root: delegate(),
            sub: vec![Turn::Say("the work")],
            verdicts: vec![true],
        },
    )
    .await;
    // One warning for each run of the harness: the root's turn and the subagent's.
    assert_eq!(seen.fallbacks(), 2, "{:?}", seen.events);
    assert!(seen.requests.iter().any(|r| r.contains(INLINE)));
}
