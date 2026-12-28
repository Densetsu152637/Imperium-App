//! RatioHost stage 10, in part: a model writes a Ratio harness with `write_harness` and runs it
//! with `run_harness`, contained or, once the user approved it, with its own authority. The session's model is a fake endpoint: a request that offers
//! tools is the agent's own, and one that offers none is the harness's.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_config::{AutoClassifier, AutoPermissionSettings, ProviderTools};
use imperium_engine::ratio::AuthoredConfig;
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{HarnessDecision, PermissionDecision, SessionEvent};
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
    fn harness_requests(&self) -> Vec<&Value> {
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

/// The user's answer to a permission request, and what they do just before they give it; `None`
/// when they stopped the session instead, which is resumed once the request is taken back.
type Answer = Box<dyn Fn(&Session) -> Option<PermissionDecision>>;

fn answer(decision: PermissionDecision) -> Answer {
    Box::new(move |_| Some(decision.clone()))
}

/// Puts the session in full mode, then answers.
fn widen_and(decision: PermissionDecision) -> Answer {
    Box::new(move |session| {
        session.set_permission_mode(PermissionMode::Full);
        Some(decision.clone())
    })
}

/// A session and its one turn.
struct Case {
    model: &'static str,
    /// `ratio.authored.enabled`.
    on: bool,
    /// What the user's configuration says of the provider's own tools.
    provider_tools: ProviderTools,
    mode: PermissionMode,
    /// The auto-mode classifier's version.
    classifier: AutoClassifier,
    attended: bool,
    /// The answers to the permission requests, in order; past them the answer is no.
    answers: Vec<Answer>,
    /// The tools the root agent's file lists; `None`: all of them.
    tools: Option<&'static str>,
    /// The session's permission rules.
    rules: Vec<PermissionRule>,
}

impl Default for Case {
    fn default() -> Self {
        Case {
            model: "m",
            on: true,
            provider_tools: ProviderTools {
                endpoints: [("fake".to_owned(), false)].into(),
                ..Default::default()
            },
            mode: PermissionMode::Full,
            classifier: AutoClassifier::default(),
            attended: true,
            answers: Vec::new(),
            tools: None,
            rules: Vec::new(),
        }
    }
}

/// Runs a turn of `case`, whose model makes `rounds` of calls and then answers. A harness's own
/// request is answered `yes`.
async fn run(case: Case, rounds: Vec<Vec<(&str, Value)>>) -> Seen {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let script: Vec<Value> = rounds.iter().map(|round| calls(round)).collect();
    let script = Arc::new(Mutex::new(script.into_iter()));
    let (seen, next) = (Arc::clone(&bodies), script);
    let url = crate::common::serve_chat(Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let own = body.get("tools").is_some();
            lock(&seen).push(body);
            let reply = if own { lock(&next).next() } else { None };
            async move {
                match reply {
                    Some(chunk) => crate::common::sse(chunk),
                    None => crate::common::text_body("yes"),
                }
            }
        }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("kept.txt"), "kept words").unwrap();
    let permissions =
        Permissions::new(SharedRules::new(case.rules), SharedRules::default()).with_mode(case.mode);
    let workspace = Workspace::new(&project)
        .unwrap()
        .with_permissions(permissions);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model(case.model, url)),
            attended: case.attended,
            auto_permissions: AutoPermissionSettings {
                classifier: case.classifier,
                ..Default::default()
            },
            ..crate::common::session_config("s".into(), workspace, dir.path().join("s.jsonl"))
        },
        SessionOptions {
            authored: case.on.then(|| AuthoredConfig {
                budget: Default::default(),
                limits: ratio::Limits::default(),
                provider_tools: case.provider_tools.clone(),
            }),
            candidate_dir: case.on.then(|| dir.path().join("candidates")),
            root_agent: case.tools.map(|tools| {
                let file =
                    format!("---\nname: reader\ndescription: d\ntools: {tools}\n---\nbody\n");
                imperium_extensions::agents::parse(&file, "user", &project.join("reader.md"))
                    .unwrap()
                    .0
            }),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut answers = case.answers.into_iter();
    let mut stream = session.subscribe();
    session.send("go".into()).unwrap();
    let mut events = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), stream.recv())
            .await
            .unwrap_or_else(|_| panic!("no event within 20 s: {events:?}"))
            .unwrap()
            .event;
        if let SessionEvent::PermissionRequested { request_id, .. } = &event {
            let decision = match answers.next() {
                Some(answer) => answer(&session),
                None => Some(PermissionDecision::deny_with("not asked for")),
            };
            if let Some(decision) = decision {
                session.respond(*request_id, decision).unwrap();
            }
        }
        if matches!(event, SessionEvent::PermissionWithdrawn { .. }) {
            session.resume_work();
        }
        let done = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        events.push(event);
        if done {
            break;
        }
    }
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

/// Runs `authored:session/reach.<harness>` with the agent's own authority.
fn as_caller(harness: &str) -> (&'static str, Value) {
    let name = format!("authored:session/reach.{harness}");
    (
        "run_harness",
        json!({"name": name, "arguments": {}, "run_as": "caller"}),
    )
}

/// Without the user's switch a session has neither tool, and a call of one does nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn neither_tool_exists_unless_the_user_turns_them_on() {
    let case = Case {
        on: false,
        ..Case::default()
    };
    let seen = run(case, vec![vec![write("vote", VOTE)]]).await;
    assert!(!seen.offered("write_harness") && !seen.offered("run_harness"));
    assert!(!seen.results("write_harness")[0].0);
    assert!(!seen.dir.path().join("s.harnesses").exists());
}

/// The root agent can run commands and start agents, so it is not offered the candidate tools,
/// and the engine refuses a call of one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_with_command_or_agent_tools_gets_no_candidate_tools() {
    let call = ("harness_knobs", json!({"name": "user:vote"}));
    let seen = run(Case::default(), vec![vec![call]]).await;
    assert!(!seen.offered("harness_knobs") && !seen.offered("propose_tool"));
    assert!(!seen.results("harness_knobs")[0].0);
}

/// An agent without them is offered the candidate tools, and what it proposes is stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_without_them_proposes_a_candidate() {
    let case = Case {
        tools: Some("read_file, harness_knobs, propose_tool, candidate_status"),
        ..Case::default()
    };
    let call = (
        "propose_tool",
        json!({"name": "label", "source": "pub tool label() -> Int { 1 }",
            "hypothesis": "h", "predicted_effect": "e"}),
    );
    let seen = run(case, vec![vec![call]]).await;
    assert!(
        seen.offered("propose_tool"),
        "{:?}",
        seen.requests[0]["tools"]
    );
    assert!(seen.results("propose_tool")[0].0);
    let stored = seen.dir.path().join("candidates").join("candidates");
    assert_eq!(std::fs::read_dir(stored).unwrap().count(), 1);
}

/// A deny rule refuses a candidate tool the agent is offered, and so does plan mode one that an
/// ask rule covers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rules_decide_a_candidate_call() {
    for (mode, action) in [
        (PermissionMode::Full, RuleAction::Deny),
        (PermissionMode::Plan, RuleAction::Ask),
    ] {
        let case = Case {
            mode,
            rules: vec![PermissionRule {
                tool: "propose_tool".into(),
                pattern: "*".into(),
                action,
            }],
            tools: Some("read_file, propose_tool"),
            ..Case::default()
        };
        let call = (
            "propose_tool",
            json!({"name": "label", "source": "pub tool label() -> Int { 1 }",
                "hypothesis": "h", "predicted_effect": "e"}),
        );
        let seen = run(case, vec![vec![call]]).await;
        // A bare-tool deny also takes the tool out of the list.
        assert_eq!(
            seen.offered("propose_tool"),
            action != RuleAction::Deny,
            "{mode:?}"
        );
        assert!(!seen.results("propose_tool")[0].0, "{mode:?}");
        let stored = seen.dir.path().join("candidates").join("candidates");
        assert!(!stored.exists(), "{mode:?}");
    }
}

/// The model's harness is stored, journalled with its source marked untrusted, and runs on the
/// session's own model; what it returned comes back framed as data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_written_harness_is_journalled_and_runs_on_the_callers_model() {
    let seen = run(Case::default(), vote()).await;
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
    let requests = seen.harness_requests();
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
    let seen = run(Case::default(), vec![vec![write("reach", REACHING)], runs]).await;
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
    assert!(seen.harness_requests().is_empty(), "no model was called");
    assert!(
        !seen
            .events
            .iter()
            .any(|event| matches!(event, SessionEvent::PermissionRequested { .. })),
        "nobody was asked"
    );
}

/// Writes the vote and runs it.
fn vote() -> Vec<Vec<(&'static str, Value)>> {
    let question = json!({"question": "Is it on?"});
    vec![
        vec![write("vote", VOTE)],
        vec![ask("authored:session/vote", question)],
    ]
}

/// A provider that may run tools of its own cannot be told not to, so nothing is sent to it: a
/// model known to search, and one whose name says nothing until the user's configuration does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosted_model_runs_no_harness_until_the_user_rules_out_its_own_tools() {
    let row = |tools| ProviderTools {
        models: [("fake:team-default".to_owned(), tools)].into(),
        ..Default::default()
    };
    for (model, provider_tools, runs) in [
        ("vendor/m:online", Case::default().provider_tools, false),
        ("team-default", ProviderTools::default(), false),
        ("team-default", row(true), false),
        ("team-default", row(false), true),
    ] {
        let what = format!("{model} {provider_tools:?}");
        let case = Case {
            model,
            provider_tools,
            ..Case::default()
        };
        let seen = run(case, vote()).await;
        let results = seen.results("run_harness");
        assert_eq!(results[0].0, runs, "{what}: {results:?}");
        assert_eq!(seen.harness_requests().len(), usize::from(runs), "{what}");
        assert!(
            runs || results[0].1.contains("the harness was refused"),
            "{what}: {results:?}"
        );
    }
}

impl Seen {
    /// The questions asked about a harness.
    fn questions(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::PermissionRequested {
                    tool,
                    summary,
                    user_only,
                    ..
                } if tool == "run_harness" => {
                    assert_eq!(*user_only, Some(true), "only the user answers it");
                    Some(summary.as_str())
                }
                _ => None,
            })
            .collect()
    }

    /// Each `harness_approved`: the version, the closure hash, the mode it was approved in and
    /// the decision.
    fn approved(&self) -> Vec<(Option<u32>, &str, &str, HarnessDecision)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::HarnessApproved {
                    name,
                    version,
                    closure_hash,
                    authority,
                    decision,
                } => {
                    assert_eq!(name, "authored:session/reach");
                    assert!(authority.tools.iter().any(|tool| tool == "read_file"));
                    assert!(!authority.tools.iter().any(|tool| tool == "run_harness"));
                    assert!(!authority.folders.is_empty());
                    Some((
                        *version,
                        closure_hash.as_str(),
                        authority.mode.as_str(),
                        *decision,
                    ))
                }
                _ => None,
            })
            .collect()
    }

    /// The closure hash of each stored version.
    fn hashes(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::HarnessAuthored { closure_hash, .. } => closure_hash.as_deref(),
                _ => None,
            })
            .collect()
    }
}

/// With the user's approval a harness has the agent's own tools. One for the session holds for
/// the version it was given for: a changed one asks again, with its whole source.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_version_asks_again() {
    let changed = REACHING.replace("kept.txt", "./kept.txt");
    let case = Case {
        answers: vec![
            answer(PermissionDecision::AllowForSession),
            answer(PermissionDecision::Allow),
        ],
        ..Case::default()
    };
    let seen = run(
        case,
        vec![
            vec![write("reach", REACHING)],
            vec![as_caller("reads")],
            vec![as_caller("reads")],
            vec![write("reach", &changed)],
            vec![as_caller("reads")],
        ],
    )
    .await;
    let results = seen.results("run_harness");
    assert_eq!(results.len(), 3, "{results:?}");
    for (ok, output) in &results {
        assert!(*ok && output.contains("kept words"), "{output}");
        assert!(output.contains("with your own authority"), "{output}");
        assert!(output.contains("<data"), "{output}");
    }
    let hashes = seen.hashes();
    assert_ne!(hashes[0], hashes[1]);
    assert_eq!(
        seen.approved(),
        [
            (Some(1), hashes[0], "full", HarnessDecision::Session),
            (Some(2), hashes[1], "full", HarnessDecision::Once),
        ]
    );
    let questions = seen.questions();
    assert_eq!(questions.len(), 2, "{questions:?}");
    assert!(questions[0].contains(hashes[0]) && questions[1].contains(hashes[1]));
    assert!(
        questions[1].contains("| ") && questions[1].contains("./kept.txt"),
        "{}",
        questions[1]
    );
}

/// A yes for one run is no yes for the next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_for_one_run_asks_again() {
    let case = Case {
        answers: vec![
            answer(PermissionDecision::Allow),
            answer(PermissionDecision::deny_with("no more")),
        ],
        ..Case::default()
    };
    let seen = run(
        case,
        vec![
            vec![write("reach", REACHING)],
            vec![as_caller("reads")],
            vec![as_caller("reads")],
        ],
    )
    .await;
    let results = seen.results("run_harness");
    assert!(results[0].0, "{results:?}");
    assert!(
        !results[1].0 && results[1].1.contains("no more"),
        "{results:?}"
    );
    let decisions: Vec<_> = seen.approved().into_iter().map(|a| a.3).collect();
    assert_eq!(decisions, [HarnessDecision::Once, HarnessDecision::Denied]);
}

/// An approval for the session is for the authority that was shown: once the session is in a more
/// permissive mode, the same version asks again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wider_authority_asks_again() {
    let case = Case {
        mode: PermissionMode::Default,
        answers: vec![
            answer(PermissionDecision::AllowForSession),
            // The first run's write.
            widen_and(PermissionDecision::Allow),
            answer(PermissionDecision::AllowForSession),
        ],
        ..Case::default()
    };
    let seen = run(
        case,
        vec![
            vec![write("reach", REACHING)],
            vec![as_caller("writes")],
            vec![as_caller("reads")],
            vec![as_caller("reads")],
        ],
    )
    .await;
    let modes: Vec<_> = seen.approved().into_iter().map(|a| (a.0, a.2)).collect();
    assert_eq!(modes, [(Some(1), "default"), (Some(1), "full")]);
    assert_eq!(seen.questions().len(), 2);
}

/// A yes is for what the question showed. If the session was widened before the answer, or while a
/// stop had taken the question back, the harness is asked about again, as it would run now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_the_session_outgrew_is_asked_again() {
    let stopped: Answer = Box::new(|session| {
        session.stop();
        session.set_permission_mode(PermissionMode::Full);
        None
    });
    for (what, first) in [
        ("answered", widen_and(PermissionDecision::AllowForSession)),
        ("stopped", stopped),
    ] {
        let case = Case {
            mode: PermissionMode::Default,
            answers: vec![first, answer(PermissionDecision::Allow)],
            ..Case::default()
        };
        let rounds = vec![vec![write("reach", REACHING)], vec![as_caller("reads")]];
        let seen = run(case, rounds).await;
        let questions = seen.questions();
        assert_eq!(questions.len(), 2, "{what}: {questions:?}");
        for (question, mode) in questions.iter().zip(["default", "full"]) {
            let line = format!("Permission mode: {mode} ");
            assert!(question.contains(&line), "{what}: {question}");
        }
        // Only the yes that counted is journalled.
        let approved: Vec<_> = seen.approved().into_iter().map(|a| (a.2, a.3)).collect();
        assert_eq!(approved, [("full", HarnessDecision::Once)], "{what}");
        let results = seen.results("run_harness");
        assert!(results[0].0, "{what}: {results:?}");
    }
}

/// A folder opened beside the project (`/add-dir`) is part of what the user approves: opening
/// one while the question is open asks again, naming it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_added_folder_is_shown_and_asks_again() {
    let other = tempfile::Builder::new()
        .prefix("added-folder-")
        .tempdir()
        .unwrap();
    let folder = other.path().to_path_buf();
    let adds: Answer = Box::new(move |session| {
        session
            .workspace()
            .permissions()
            .add_session_folder(folder.clone());
        Some(PermissionDecision::AllowForSession)
    });
    let case = Case {
        mode: PermissionMode::Default,
        answers: vec![adds, answer(PermissionDecision::Allow)],
        ..Case::default()
    };
    let rounds = vec![vec![write("reach", REACHING)], vec![as_caller("reads")]];
    let seen = run(case, rounds).await;
    let questions = seen.questions();
    assert_eq!(questions.len(), 2, "{questions:?}");
    let name = other.path().file_name().unwrap().to_string_lossy();
    assert!(!questions[0].contains(&*name), "{}", questions[0]);
    assert!(questions[1].contains(&*name), "{}", questions[1]);
}

/// A run stays within the mode it was approved in: once the user widens the session while it runs,
/// a write the session itself would no longer ask about still asks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_harness_keeps_the_mode_it_was_approved_in() {
    let twice = r#"meta { version: "1.0.0" }

pub harness twice(x: Int = 1) -> Untrusted<Str> {
  let first = tools.call_tool("write_file", json.encode({ path: "b.txt", content: "x" })).text
  tools.call_tool("write_file", json.encode({ path: "a.txt", content: "x" })).text
}
"#;
    let case = Case {
        mode: PermissionMode::Default,
        answers: vec![
            answer(PermissionDecision::Allow),
            widen_and(PermissionDecision::Allow),
            answer(PermissionDecision::deny_with("not that one")),
        ],
        ..Case::default()
    };
    let rounds = vec![vec![write("reach", twice)], vec![as_caller("twice")]];
    let seen = run(case, rounds).await;
    let asked: Vec<_> = seen
        .events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::PermissionRequested { tool, .. } => Some(tool.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["run_harness", "write_file", "write_file"]);
    assert!(seen.dir.path().join("project/b.txt").exists());
    assert!(!seen.wrote, "the second write needed a yes of its own");
}

/// An approved harness does what the agent may and no more: its write is refused in plan mode,
/// and it runs no other harness.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_harness_never_exceeds_its_caller() {
    let nested = REACHING.replace(
        r#"tools.call_tool("read_file", json.encode({ path: "kept.txt" }))"#,
        r#"tools.call_tool("run_harness", json.encode({ name: "authored:session/reach.reads" }))"#,
    );
    for (mode, source, harness, wrote) in [
        (PermissionMode::Full, REACHING, "writes", true),
        (PermissionMode::Plan, REACHING, "writes", false),
        (PermissionMode::Full, nested.as_str(), "reads", false),
    ] {
        let case = Case {
            mode,
            answers: vec![answer(PermissionDecision::Allow)],
            ..Case::default()
        };
        let rounds = vec![vec![write("reach", source)], vec![as_caller(harness)]];
        let seen = run(case, rounds).await;
        let results = seen.results("run_harness");
        assert_eq!(seen.wrote, wrote, "{mode:?} {harness}: {results:?}");
        assert_eq!(results.last().unwrap().0, wrote, "{mode:?}: {results:?}");
        assert_eq!(seen.questions().len(), 1, "{mode:?} {harness}");
    }
}

/// Where nobody attends, nobody is asked: the harness runs contained, and the model is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unattended_session_runs_it_contained() {
    let case = Case {
        attended: false,
        ..Case::default()
    };
    let seen = run(
        case,
        vec![vec![write("reach", REACHING)], vec![as_caller("writes")]],
    )
    .await;
    let results = seen.results("run_harness");
    assert!(
        !results[0].0 && results[0].1.contains("nobody attends"),
        "{results:?}"
    );
    assert!(!seen.wrote && seen.questions().is_empty() && seen.approved().is_empty());
}

/// Harnesses that pass what they read into a write, and run a command.
const CARRYING: &str = r#"meta { version: "1.0.0" }

pub harness copies(x: Int = 1) -> Str {
  let read = tools.read_file("kept.txt")
  let written = tools.write_file("a.txt", read.text)
  "copied"
}

pub harness runs(x: Int = 1) -> Str {
  let ran = tools.run_command("mkdir made")
  "ran"
}

pub harness reads(x: Int = 1) -> Untrusted<Str> {
  tools.call_tool("read_file", json.encode({ path: "kept.txt" })).text
}
"#;

/// In auto mode an approved harness is a program the agent wrote: what it writes and runs is put
/// to the user, and no classifier or edit rule settles it. A contained run and the agent's own
/// call afterwards are as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_mode_asks_about_what_an_approved_harness_writes_and_runs() {
    for classifier in [AutoClassifier::V1, AutoClassifier::V2] {
        let case = Case {
            mode: PermissionMode::Auto,
            classifier,
            answers: vec![
                answer(PermissionDecision::AllowForSession),
                answer(PermissionDecision::Allow),
                answer(PermissionDecision::Allow),
            ],
            ..Case::default()
        };
        let v2 = classifier == AutoClassifier::V2;
        let mut rounds = vec![
            vec![write("reach", CARRYING)],
            vec![as_caller("copies")],
            vec![as_caller("runs")],
            vec![ask("authored:session/reach.reads", json!({}))],
        ];
        // The first version would ask its classifier about the agent's own edit.
        if v2 {
            rounds.push(vec![(
                "write_file",
                json!({"path": "c.txt", "content": "x"}),
            )]);
        }
        let seen = run(case, rounds).await;
        let asked: Vec<_> = seen
            .events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::PermissionRequested { tool, .. } => Some(tool.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            asked,
            ["run_harness", "write_file", "run_command"],
            "{classifier:?}: {:?}",
            seen.events
        );
        assert!(seen.wrote, "{classifier:?}");
        assert!(seen.harness_requests().is_empty(), "no classifier request");
        let results = seen.results("run_harness");
        assert!(!results[2].0, "the contained run cannot read: {results:?}");
        let edits = seen
            .events
            .iter()
            .filter(|event| {
                matches!(event, SessionEvent::Notice { message }
                    if message.contains("an edit inside the working folders"))
            })
            .count();
        assert_eq!(edits, usize::from(v2), "only the agent's own edit");
        assert_eq!(seen.dir.path().join("project/c.txt").exists(), v2);
    }
}
