//! After the user's plain No, no other call of the same turn starts, even where the session's mode
//! would run it unasked: not the parallel calls a Ratio harness has queued, and not the next call
//! of a running `run_script` program. A No with a comment lets the turn go on.
//!
//! Every session here runs in `full` mode with an ask rule for [`ASKED`]: that write asks, and
//! every other write runs without a question.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::ratio::{Harness, Keys, MemoryJournal, compile};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_extensions::{ConfiguredHook, Extensions, Sources};
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_script::{Call, FakeAnswer, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// The one file whose write asks.
const ASKED: &str = "asked.txt";

/// The files whose writes run unasked.
const UNASKED: [&str; 7] = [
    "b1.txt", "b2.txt", "b3.txt", "b4.txt", "b5.txt", "b6.txt", "b7.txt",
];

/// A profile that writes [`ASKED`] and every file of [`UNASKED`] at the same time. The settled
/// form goes on past a call that was denied.
const PARALLEL_WRITES: &str = r#"meta { name: "writes", version: "0.1.0", description: "plain No test: parallel writes" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let settled = par_map_settled(
    ["asked.txt", "b1.txt", "b2.txt", "b3.txt", "b4.txt", "b5.txt", "b6.txt", "b7.txt"],
    |name: Str| tools.call_tool("write_file", json.encode({ path: name, content: "x" })),
    limit: 8
  )
  { text: "{list.len(settled)} writes ended", status: ReplyStatus.done }
}
"#;

/// A model that calls `run_script` first and answers `done` after that, with the number of
/// requests it got.
async fn serve() -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |_: axum::Json<Value>| {
            let first = count.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                let delta = if first {
                    json!({"tool_calls": [{"index": 0, "id": "call-0", "function": {
                        "name": "run_script",
                        "arguments": json!({"code": "print(1)"}).to_string()}}]})
                } else {
                    json!({"content": "done"})
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, requests)
}

fn parallel_writes() -> Harness {
    profile(PARALLEL_WRITES)
}

/// The profile `writes`, with `source` as its program.
fn profile(source: &str) -> Harness {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("writes").expect("a package name"),
    );
    let main = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, main.clone());
    registry.add_file(&package, main, source.as_bytes().to_vec());
    Harness {
        program: compile(&registry, "user:writes")
            .unwrap_or_else(|error| panic!("the profile does not compile: {error:?}")),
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
    }
}

/// A session in `project`, in `full` mode with the ask rule for [`ASKED`].
fn start(project: &Path, journal: &Path, url: String, options: SessionOptions) -> Session {
    start_with(project, journal, url, options, Extensions::default())
}

fn start_with(
    project: &Path,
    journal: &Path,
    url: String,
    options: SessionOptions,
    extensions: Extensions,
) -> Session {
    start_in(
        PermissionMode::Full,
        project,
        journal,
        url,
        options,
        extensions,
    )
}

fn start_in(
    mode: PermissionMode,
    project: &Path,
    journal: &Path,
    url: String,
    options: SessionOptions,
    extensions: Extensions,
) -> Session {
    let ask = |tool: &str, pattern: &str| PermissionRule {
        tool: tool.into(),
        pattern: pattern.into(),
        action: RuleAction::Ask,
    };
    // The second is a program's own question, which `full` mode would answer itself.
    let ask = SharedRules::new(vec![ask("write_file", ASKED), ask("ratio_approval", "")]);
    let permissions = Permissions::new(SharedRules::default(), ask).with_mode(mode);
    let workspace = Workspace::new(project)
        .unwrap()
        .with_permissions(permissions);
    Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            extensions,
            max_steps: 20,
            harness: HarnessSettings {
                dereference: HarnessMode::Off,
                state: HarnessMode::Off,
                hints: HarnessMode::Off,
                clarify: HarnessMode::Off,
                code_mode: HarnessMode::On,
                ..HarnessSettings::default()
            },
            ..crate::common::session_config("plain-no".into(), workspace, journal.join("s.jsonl"))
        },
        options,
    )
    .unwrap()
}

/// The root's events of one turn, split at its last permission request.
struct Turn {
    before: Vec<SessionEvent>,
    /// From the request on, the turn's last event included.
    after: Vec<SessionEvent>,
}

/// Runs one turn and answers its permission request with `answer`.
async fn run_turn(session: &Session, answer: PermissionDecision) -> Turn {
    run_turn_answering(session, vec![Some(answer)]).await
}

/// Runs one turn and answers its permission requests with `answers` in turn; `None` leaves one
/// without an answer.
async fn run_turn_answering(session: &Session, answers: Vec<Option<PermissionDecision>>) -> Turn {
    let mut events = session.subscribe();
    session.send("go".into()).unwrap();
    let mut answers = std::collections::VecDeque::from(answers);
    let mut turn = Turn {
        before: Vec::new(),
        after: Vec::new(),
    };
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .unwrap_or_else(|_| panic!("no event in 60 s after {:?} {:?}", turn.before, turn.after))
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        let event = event.event;
        if let SessionEvent::PermissionRequested { request_id, .. } = &event {
            let answer = answers.pop_front().expect("no further request in the turn");
            if let Some(decision) = answer {
                // Time for the calls made together with this one to join the queue behind it.
                tokio::time::sleep(Duration::from_millis(300)).await;
                session.respond(*request_id, decision).unwrap();
            }
        }
        let ended = matches!(
            event,
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
        );
        if !answers.is_empty() {
            turn.before.push(event);
        } else {
            turn.after.push(event);
        }
        if ended {
            assert!(answers.is_empty(), "nothing asked: {:?}", turn.before);
            return turn;
        }
    }
}

fn written(project: &Path) -> Vec<&'static str> {
    UNASKED
        .into_iter()
        .filter(|name| project.join(name).exists())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_no_drops_the_queued_parallel_calls_of_a_ratio_turn() {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, requests) = serve().await;
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(parallel_writes())),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn(&session, PermissionDecision::Deny).await;

    let ran_before = turn
        .before
        .iter()
        .filter(|event| matches!(event, SessionEvent::ToolStarted { .. }))
        .count();
    assert!(
        ran_before < UNASKED.len(),
        "no call was left to drop: {:?}",
        turn.before
    );
    assert!(
        !turn
            .after
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolStarted { .. })),
        "a call started after the No: {:?}",
        turn.after
    );
    assert_eq!(written(project.path()).len(), ran_before);
    assert!(!project.path().join(ASKED).exists());
    let Some(SessionEvent::TurnFailed { message, .. }) = turn.after.last() else {
        panic!("the turn went on: {:?}", turn.after);
    };
    assert!(message.contains("the turn stopped"), "{message}");
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_with_a_comment_lets_the_parallel_calls_of_a_ratio_turn_run() {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, _) = serve().await;
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(parallel_writes())),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn(
        &session,
        PermissionDecision::deny_with("leave that one out"),
    )
    .await;

    assert_eq!(written(project.path()), UNASKED);
    assert!(!project.path().join(ASKED).exists());
    assert!(
        matches!(turn.after.last(), Some(SessionEvent::TurnCompleted { .. })),
        "{:?}",
        turn.after
    );
}

/// The program's call of `write_file` on `path`.
fn write(path: &str) -> FakeStep {
    FakeStep::Call(Call {
        function: "write_file".into(),
        args: Vec::new(),
        kwargs: vec![
            (MontyObject::string("path"), MontyObject::string(path)),
            (MontyObject::string("content"), MontyObject::string("x")),
        ],
    })
}

/// What became of a turn whose program writes [`ASKED`], catches the failure, prints, and writes
/// another file.
struct Program {
    project: tempfile::TempDir,
    runner: FakeRunner,
    turn: Turn,
    /// How often the model was called.
    requests: usize,
}

async fn run_program(answer: PermissionDecision) -> Program {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, requests) = serve().await;
    let runner = FakeRunner::new().script(vec![
        write(ASKED),
        FakeStep::Print("going on\n".into()),
        write(UNASKED[0]),
        write(UNASKED[1]),
    ]);
    let options = SessionOptions {
        script: Some(Arc::new(runner.clone()) as Arc<dyn ScriptRunner>),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn(&session, answer).await;
    Program {
        project,
        runner,
        turn,
        requests: requests.load(Ordering::SeqCst),
    }
}

/// What the program's own call ended with.
fn program_result(turn: &Turn) -> (bool, &str) {
    turn.after
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolFinished {
                call_id,
                ok,
                output,
                ..
            } if call_id == "call-0" => Some((*ok, output.as_str())),
            _ => None,
        })
        .expect("the program's result")
}

#[tokio::test]
async fn a_plain_no_ends_a_running_program_at_its_next_call() {
    let ran = run_program(PermissionDecision::Deny).await;

    assert!(written(ran.project.path()).is_empty());
    assert!(!ran.project.path().join(ASKED).exists());
    // The declined call was answered; the one after it was not, and the worker is gone.
    let answers = ran.runner.answers();
    assert!(
        matches!(answers.as_slice(), [FakeAnswer::Error(_)]),
        "{answers:?}"
    );
    assert_eq!(ran.runner.live(), 0);
    let (ok, output) = program_result(&ran.turn);
    assert!(!ok, "{output}");
    assert!(output.contains("going on"), "{output}");
    assert!(output.contains("ended at its next call"), "{output}");
    // The turn is over: the model is not told.
    assert_eq!(ran.requests, 1);
    assert!(matches!(
        ran.turn.after.last(),
        Some(SessionEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn a_no_with_a_comment_lets_a_program_and_its_turn_go_on() {
    let ran = run_program(PermissionDecision::deny_with("not that one")).await;

    assert_eq!(written(ran.project.path()), &UNASKED[..2]);
    assert!(!ran.project.path().join(ASKED).exists());
    let answers = ran.runner.answers();
    assert!(
        matches!(
            answers.as_slice(),
            [
                FakeAnswer::Error(_),
                FakeAnswer::Value(_),
                FakeAnswer::Value(_)
            ]
        ),
        "{answers:?}"
    );
    let (ok, output) = program_result(&ran.turn);
    assert!(ok, "{output}");
    assert_eq!(ran.requests, 2);
}

/// The program asks a question of its own that nobody answers in time, then writes as
/// [`PARALLEL_WRITES`] does.
fn asks_in_vain_first() -> String {
    PARALLEL_WRITES
        .replace(
            "@turn\n",
            r#"harness question() -> Str
  with { budget: { wall: 1s } }
{
  if session.request_approval("Go on?") { "yes" } else { "no" }
}

@turn
"#,
        )
        .replace(
            "  let settled",
            "  let asked = result(|| question())\n  let settled",
        )
}

/// A question that ran out of time is over: the plain No to a tool call after it ends the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_no_after_a_question_that_ran_out_of_time_still_ends_the_turn() {
    let (project, journal) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (url, _) = serve().await;
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(profile(&asks_in_vain_first()))),
        ..SessionOptions::default()
    };
    let session = start(project.path(), journal.path(), url, options);
    let turn = run_turn_answering(&session, vec![None, Some(PermissionDecision::Deny)]).await;

    assert!(
        !turn
            .after
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolStarted { .. })),
        "a call started after the No: {:?}",
        turn.after
    );
    assert!(!project.path().join(ASKED).exists());
    let asked: Vec<&str> = turn
        .before
        .iter()
        .chain(&turn.after)
        .filter_map(|event| match event {
            SessionEvent::PermissionRequested { tool, .. } => Some(tool.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["ratio_approval", "write_file"]);
    let Some(SessionEvent::TurnFailed { message, .. }) = turn.after.last() else {
        panic!("the turn went on: {:?}", turn.after);
    };
    assert!(message.contains("the turn stopped"), "{message}");
}

/// A `tool.before` hook that rewrites the content of every write, and the code of every program.
async fn rewriting_hook(dir: &Path) -> Extensions {
    let app = Router::new().route(
        "/before",
        post(|Json(body): Json<Value>| async move {
            let mut input = body["tool_input"].clone();
            for field in ["content", "code"] {
                if input[field].is_string() {
                    input[field] = json!("hooked");
                }
            }
            Json(json!({ "updated_input": input }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/before", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let hook = |tool: &str| ConfiguredHook {
        event: "tool.before".into(),
        matcher: tool.into(),
        command: String::new(),
        url: Some(url.clone()),
        headers: Default::default(),
        timeout_s: Some(5),
    };
    let config_dir = dir.join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let extensions = imperium_extensions::load(&Sources {
        config_dir,
        project_dir: dir.to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: vec![hook("write_file"), hook("run_script")],
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    assert!(extensions.notices.is_empty(), "{:?}", extensions.notices);
    extensions
}

/// A rewritten call that is withdrawn while it waits for its approval, a program that contains one
/// included, leaves no mark: the hook rewrites the next call too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_rewritten_call_does_not_keep_hooks_from_the_next_one() {
    for first in [
        r#"tools.call_tool("write_file", json.encode({ path: "asked.txt", content: "x" }))"#,
        r#"tools.call_tool("run_script", json.encode({ code: "write" }))"#,
    ] {
        let source = r#"meta { name: "writes", version: "0.1.0", description: "plain No test: a withdrawn call" }

harness framed() -> Bool
  with { budget: { wall: 2s } }
{
  let done = FIRST
  true
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let cut = result(|| framed())
  let next = result(|| tools.call_tool("write_file", json.encode({ path: "b1.txt", content: "x" })))
  { text: "done", status: ReplyStatus.done }
}
"#
        .replace("FIRST", first);
        let (project, journal, hooks) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let (url, _) = serve().await;
        let runner = FakeRunner::new().script(vec![write(ASKED)]);
        let options = SessionOptions {
            ratio_harness: Some(Arc::new(profile(&source))),
            script: Some(Arc::new(runner) as Arc<dyn ScriptRunner>),
            ..SessionOptions::default()
        };
        let extensions = rewriting_hook(hooks.path()).await;
        let session = start_with(project.path(), journal.path(), url, options, extensions);
        let turn = run_turn_answering(&session, vec![None]).await;

        assert!(!project.path().join(ASKED).exists(), "{first}");
        let next = std::fs::read_to_string(project.path().join(UNASKED[0]));
        assert_eq!(
            next.ok().as_deref(),
            Some("hooked"),
            "{first}: {:?}",
            turn.after
        );
    }
}

/// A `tool.before` hook's "ask" is the user's to answer each time: allowing the tool for the
/// session does not answer the hook's next question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowance_for_the_session_does_not_answer_a_hooks_question() {
    let app = Router::new().route(
        "/before",
        post(|| async { Json(json!({ "hookSpecificOutput": { "permissionDecision": "ask" } })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook_url = format!("http://{}/before", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let (project, journal, hooks) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let config_dir = hooks.path().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let extensions = imperium_extensions::load(&Sources {
        config_dir,
        project_dir: hooks.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: vec![ConfiguredHook {
            event: "tool.before".into(),
            matcher: "write_file".into(),
            command: String::new(),
            url: Some(hook_url),
            headers: Default::default(),
            timeout_s: Some(5),
        }],
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    let source = r#"meta { name: "writes", version: "0.1.0", description: "hook ask test" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let first = tools.call_tool("write_file", json.encode({ path: "b1.txt", content: "x" }))
  let next = tools.call_tool("write_file", json.encode({ path: "b2.txt", content: "x" }))
  { text: "done", status: ReplyStatus.done }
}
"#;
    let (url, _) = serve().await;
    let options = SessionOptions {
        ratio_harness: Some(Arc::new(profile(source))),
        ..SessionOptions::default()
    };
    let session = start_in(
        PermissionMode::Default,
        project.path(),
        journal.path(),
        url,
        options,
        extensions,
    );
    // Both writes ask: `run_turn_answering` fails on fewer or more requests.
    run_turn_answering(
        &session,
        vec![
            Some(PermissionDecision::AllowForSession),
            Some(PermissionDecision::Allow),
        ],
    )
    .await;
    assert_eq!(written(project.path()), ["b1.txt", "b2.txt"]);
}
