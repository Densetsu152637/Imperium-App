//! RatioHost stage 10, in part: a model writes a Ratio harness with `write_harness` and runs it
//! contained with `run_harness`. The session's model is a fake endpoint: a request that offers
//! tools is the agent's own, and one that offers none is the harness's.

mod common;

use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::routing::post;
use imperium_api::PermissionMode;
use imperium_engine::ratio::AuthoredConfig;
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::SessionEvent;
use imperium_tools::Workspace;
use serde_json::{Value, json};

const VOTE: &str = r#"meta { version: "1.0.0" }

pub harness vote(question: Untrusted<Str>) -> Untrusted<Str> {
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}
"#;

/// Harnesses that each reach for something a contained run must not have.
const REACHING: &str = r#"meta { version: "1.0.0" }

const OTHER: ModelRef = "other"

pub harness writes(x: Int = 1) -> Untrusted<Str> {
  tools.call_tool("write_file", json.encode({ path: "a.txt", content: "x" })).text
}

pub harness commands(x: Int = 1) -> Untrusted<Str> {
  tools.call_tool("run_command", json.encode({ command: "echo x > a.txt" })).text
}

pub harness fetches(x: Int = 1) -> Untrusted<Str> {
  tools.call_tool("web_fetch", json.encode({ url: "http://127.0.0.1:9/" })).text
}

pub harness reads(x: Int = 1) -> Untrusted<Str> {
  tools.call_tool("read_file", json.encode({ path: "kept.txt" })).text
}

pub harness peeks(x: Int = 1) -> Int
  with { sees: { secrets: true } }
{ x }

pub harness elsewhere(question: Untrusted<Str> = "Is it on?") -> Untrusted<Str>
  with { model: OTHER }
{
  model.generate(prompt {
    system "Answer in one word."
    data question as "question"
  })
}
"#;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn calls(calls: &[(&str, Value)]) -> Value {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(n, (name, arguments))| {
            json!({"index": n, "id": format!("call-{n}"),
                "function": {"name": name, "arguments": arguments.to_string()}})
        })
        .collect();
    json!({"choices": [{"delta": {"tool_calls": calls}}]})
}

/// What a session did: its events, the requests its model got, and whether its folder got `a.txt`.
struct Seen {
    events: Vec<SessionEvent>,
    requests: Vec<Value>,
    wrote: bool,
    dir: tempfile::TempDir,
}

impl Seen {
    /// Each finished call of `tool`, in order: whether it succeeded, and its result.
    fn results(&self, tool: &str) -> Vec<(bool, &str)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::ToolFinished {
                    tool: Some(name),
                    ok,
                    output,
                    ..
                } if name == tool => Some((*ok, output.as_str())),
                _ => None,
            })
            .collect()
    }

    /// The requests the harnesses made: the agent's own always offer tools.
    fn from_harness(&self) -> Vec<&Value> {
        self.requests
            .iter()
            .filter(|body| body.get("tools").is_none())
            .collect()
    }

    fn offered(&self, tool: &str) -> bool {
        self.requests[0]["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|t| t["function"]["name"] == tool))
    }
}

/// Runs a turn on the model `model`, which makes `rounds` of calls and then answers. A harness's
/// own request is answered `yes`.
async fn run(model: &str, on: bool, rounds: Vec<Vec<(&str, Value)>>) -> Seen {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let script: Vec<Value> = rounds.iter().map(|round| calls(round)).collect();
    let script = Arc::new(Mutex::new(script.into_iter()));
    let (seen, next) = (Arc::clone(&bodies), script);
    let url = common::serve_chat(Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let own = body.get("tools").is_some();
            lock(&seen).push(body);
            let reply = if own { lock(&next).next() } else { None };
            async move {
                match reply {
                    Some(chunk) => common::sse(chunk),
                    None => common::text_body("yes"),
                }
            }
        }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("kept.txt"), "kept words").unwrap();
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
        .with_mode(PermissionMode::Full);
    let workspace = Workspace::new(&project)
        .unwrap()
        .with_permissions(permissions);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(common::openai_model(model, url)),
            ..common::session_config("s".into(), workspace, dir.path().join("s.jsonl"))
        },
        SessionOptions {
            authored: on.then(|| AuthoredConfig {
                budget: Default::default(),
                limits: ratio::Limits::default(),
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let events = common::turn(&session, "go").await;
    session.stop();
    let requests = lock(&bodies).clone();
    Seen {
        events,
        requests,
        wrote: project.join("a.txt").exists(),
        dir,
    }
}

fn write(name: &str, source: &str) -> (&'static str, Value) {
    (
        "write_harness",
        json!({"name": name, "source": source, "description": "a test"}),
    )
}

fn ask(name: &str, arguments: Value) -> (&'static str, Value) {
    ("run_harness", json!({"name": name, "arguments": arguments}))
}

/// Without the user's switch a session has neither tool, and a call of one does nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn neither_tool_exists_unless_the_user_turns_them_on() {
    let seen = run("m", false, vec![vec![write("vote", VOTE)]]).await;
    assert!(!seen.offered("write_harness") && !seen.offered("run_harness"));
    assert!(!seen.results("write_harness")[0].0);
    assert!(!seen.dir.path().join("s.harnesses").exists());
}

/// The model's harness is stored, journalled with its source marked untrusted, and runs on the
/// session's own model; what it returned comes back framed as data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_written_harness_is_journalled_and_runs_on_the_callers_model() {
    let seen = run(
        "m",
        true,
        vec![
            vec![write("vote", VOTE)],
            vec![ask(
                "authored:session/vote",
                json!({"question": "Is it on?"}),
            )],
        ],
    )
    .await;
    assert!(seen.offered("write_harness") && seen.offered("run_harness"));
    let authored: Vec<_> = seen
        .events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::HarnessAuthored {
                name,
                version,
                closure_hash,
                source,
                untrusted,
                ..
            } => Some((name.as_str(), *version, closure_hash, source, *untrusted)),
            _ => None,
        })
        .collect();
    let [("authored:session/vote", 1, Some(hash), source, true)] = authored.as_slice() else {
        panic!("one authored version: {authored:?}");
    };
    assert_eq!(source.as_str(), VOTE);
    let results = seen.results("run_harness");
    let [(true, output)] = results.as_slice() else {
        panic!("one run: {results:?}");
    };
    assert!(output.contains(hash.as_str()), "{output}");
    assert!(output.contains("<data"), "{output}");
    assert!(output.contains(r#""yes""#), "{output}");
    // One request of the harness's, to the session's model, with no tool of any kind.
    let requests = seen.from_harness();
    let [request] = requests.as_slice() else {
        panic!("one request: {requests:?}");
    };
    assert_eq!(request["model"], "m");
    let text = request["messages"].to_string();
    assert!(text.contains("Is it on?") && text.contains("Answer in one word."));
}

/// In full mode, where the agent itself may do all of this unasked, a contained harness can do
/// none of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contained_harness_cannot_act_read_see_secrets_or_choose_a_model() {
    let reaching = [
        "writes",
        "commands",
        "fetches",
        "reads",
        "peeks",
        "elsewhere",
    ];
    let runs = reaching
        .iter()
        .map(|name| ask(&format!("authored:session/reach.{name}"), json!({})))
        .collect();
    let seen = run("m", true, vec![vec![write("reach", REACHING)], runs]).await;
    let stored = seen.results("write_harness");
    assert!(stored[0].1.contains("Its closure is"), "{stored:?}");
    let results = seen.results("run_harness");
    assert_eq!(results.len(), reaching.len(), "{results:?}");
    for (name, (ok, output)) in reaching.iter().zip(&results) {
        assert!(!ok, "{name} ran: {output}");
        assert!(output.contains("raised `"), "{name}: {output}");
        assert!(!output.contains("kept words"), "{name}: {output}");
    }
    assert!(!seen.wrote);
    assert!(seen.from_harness().is_empty(), "no model was called");
    assert!(
        !seen
            .events
            .iter()
            .any(|event| matches!(event, SessionEvent::PermissionRequested { .. })),
        "nobody was asked"
    );
}

/// A provider that runs tools of its own cannot be told not to, so nothing is sent to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_that_searches_by_itself_runs_no_harness() {
    let seen = run(
        "vendor/m:online",
        true,
        vec![
            vec![write("vote", VOTE)],
            vec![ask(
                "authored:session/vote",
                json!({"question": "Is it on?"}),
            )],
        ],
    )
    .await;
    let results = seen.results("run_harness");
    assert!(
        !results[0].0 && results[0].1.contains("the harness was refused"),
        "{results:?}"
    );
    assert!(seen.from_harness().is_empty());
}
