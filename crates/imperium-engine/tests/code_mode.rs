//! Code mode: `run_script` runs a program whose functions are the agent's own tools. Every call
//! the program makes goes through the agent's real dispatch (the refusals, hooks, permission
//! rules, approvals and events of a direct call), only the bounded output comes back to the
//! model, and with the setting off nothing changes. The model is a script and the interpreter is
//! the scripted fake runner of `imperium-script`, which can also send what a real worker never
//! would.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{AcquireFuture, Availability, LocalLease, LocalModels, PermissionMode};
use imperium_config::{HarnessMode, HarnessSettings};
use imperium_engine::{ResolvedModel, Session, SessionConfig, SessionOptions};
use imperium_extensions::{ConfiguredHook, Sources};
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_policy::{AgentProfile, Allowlist, ProfileRules};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_script::{
    Call, FakeAnswer, FakeRunner, FakeStep, MontyObject, ScriptError, ScriptRunner,
};
use imperium_tools::Workspace;
use serde_json::{Value, json};

/// The sentence the system prompt carries while `run_script` is offered (its start).
const SENTENCE: &str = "write a run_script program that calls your tools";

type Step = Option<(&'static str, Value)>;

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// What one model request carried.
#[derive(Debug, Clone)]
struct Seen {
    /// The request came from a subagent.
    subagent: bool,
    names: Vec<String>,
    /// The `tools` array as sent.
    tools_json: String,
    /// The system prompt as sent.
    system: String,
    /// The latest tool result in the conversation, as the model reads it.
    last_result: Option<String>,
}

/// A model that answers the root agent's requests with the next of `root` (a tool call, or
/// `None` for a final answer), recording what each carried.
async fn model(root: Vec<Step>, sub: Vec<Step>, seen: Arc<Mutex<Vec<Seen>>>) -> String {
    let step = Arc::new(AtomicUsize::new(0));
    let sub_step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let step = Arc::clone(&step);
            let sub_step = Arc::clone(&sub_step);
            let seen = Arc::clone(&seen);
            let (root, sub) = (root.clone(), sub.clone());
            async move {
                let subagent = body["messages"][0]["content"]
                    .as_str()
                    .is_some_and(|system| system.contains("Imperium subagent"));
                seen.lock().unwrap().push(Seen {
                    subagent,
                    names: body["tools"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                        .collect(),
                    tools_json: body["tools"].to_string(),
                    system: body["messages"][0]["content"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    last_result: body["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .rev()
                        .find(|message| message["role"] == "tool")
                        .and_then(|message| message["content"].as_str().map(str::to_string)),
                });
                let (script, counter) = if subagent {
                    (&sub, &sub_step)
                } else {
                    (&root, &step)
                };
                let index = counter.fetch_add(1, Ordering::SeqCst);
                let chunk = match script.get(index).cloned().flatten() {
                    Some((name, arguments)) => json!({"choices":[{"delta":{"tool_calls":[{
                        "index": 0, "id": format!("call{index}"),
                        "function": {"name": name, "arguments": arguments.to_string()}}]}}]}),
                    None => json!({"choices":[{"delta":{"content":"done"}}]}),
                };
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    format!("{}/v1", serve(app).await)
}

/// How a session is set up.
struct Options {
    root: Vec<Step>,
    /// What a subagent's requests are answered with.
    sub: Vec<Step>,
    /// Agent files (file name, text) in the user's config.
    agents: Vec<(&'static str, String)>,
    mode: PermissionMode,
    code_mode: HarnessMode,
    /// The model runs on this machine (so `auto` means on).
    local: bool,
    runner: Option<FakeRunner>,
    profile: ProfileRules,
    hooks: Vec<ConfiguredHook>,
    /// No tool may start a process on this machine.
    no_host_processes: bool,
    /// Changes to the harness settings.
    tweak: fn(&mut HarnessSettings),
    /// A harness variant's edits of the root's tools (its drops leave the root's tools).
    edits: imperium_protocol::methods::ToolEdits,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            root: Vec::new(),
            sub: Vec::new(),
            agents: Vec::new(),
            mode: PermissionMode::Full,
            code_mode: HarnessMode::On,
            local: false,
            runner: None,
            profile: ProfileRules::default(),
            hooks: Vec::new(),
            no_host_processes: false,
            tweak: |_| {},
            edits: Default::default(),
        }
    }
}

struct Setup {
    project: tempfile::TempDir,
    /// Kept so the folder the extensions were loaded from stays for the session's life.
    _config: tempfile::TempDir,
    session: Session,
    seen: Arc<Mutex<Vec<Seen>>>,
    runner: FakeRunner,
}

/// A session in a new project folder with the fake runner.
async fn start(options: Options) -> Setup {
    let project = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    for (name, text) in &options.agents {
        let path = config.path().join("agents").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let extensions = imperium_extensions::load(&Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: project.path().to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: options.hooks,
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    });
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = model(options.root, options.sub, Arc::clone(&seen)).await;
    let permissions = Permissions::new(SharedRules::default(), SharedRules::default());
    let mut workspace = Workspace::new(project.path())
        .unwrap()
        .with_permissions(permissions)
        .with_profile(AgentProfile::new(options.profile));
    if options.no_host_processes {
        workspace = workspace.without_host_processes();
    }
    workspace.permissions().set_mode(options.mode);
    let runner = options.runner.unwrap_or_default();
    let mut harness = HarnessSettings {
        dereference: HarnessMode::Off,
        state: HarnessMode::Off,
        hints: HarnessMode::Off,
        clarify: HarnessMode::Off,
        code_mode: options.code_mode,
        ..HarnessSettings::default()
    };
    (options.tweak)(&mut harness);
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(ResolvedModel {
                spec: "fake:model".into(),
                endpoint: Endpoint {
                    base_url: url.clone(),
                    api_key: None,
                },
                model: "model".into(),
                pricing: None,
                local: options.local,
                context_window: None,
                kind: "openai".into(),
                reasoning: None,
            }),
            // A local model is served by a stand-in runtime at the fake server.
            local: options
                .local
                .then(|| Arc::new(FakeRuntime { url: url.clone() }) as Arc<dyn LocalModels>),
            extensions,
            max_steps: 20,
            harness,
            ..common::session_config(
                "code-mode".into(),
                workspace,
                project.path().join(".journal.jsonl"),
            )
        },
        SessionOptions {
            script: Some(Arc::new(runner.clone()) as Arc<dyn ScriptRunner>),
            tool_edits: options.edits,
            ..SessionOptions::default()
        },
    )
    .unwrap();
    Setup {
        project,
        _config: config,
        session,
        seen,
        runner,
    }
}

/// Sends `text` and collects the root's events of the turn; `answer` may reply to an approval
/// request as it arrives.
async fn run_turn(
    session: &Session,
    text: &str,
    mut answer: impl FnMut(&SessionEvent) -> Option<PermissionDecision>,
) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        if let SessionEvent::PermissionRequested { request_id, .. } = &event.event
            && let Some(decision) = answer(&event.event)
        {
            session.respond(*request_id, decision).unwrap();
        }
        match event.event {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            other => seen.push(other),
        }
    }
    seen
}

fn no_answers(_: &SessionEvent) -> Option<PermissionDecision> {
    None
}

/// The root's `run_script` call with `code`.
fn script_step() -> Step {
    Some(("run_script", json!({"code": "print(1)"})))
}

fn call(function: &str, kwargs: Vec<(&str, Value)>) -> FakeStep {
    FakeStep::Call(Call {
        function: function.into(),
        args: Vec::new(),
        kwargs: kwargs
            .into_iter()
            .map(|(key, value)| {
                let value = match value {
                    Value::String(text) => MontyObject::string(text),
                    Value::Number(number) => MontyObject::int(number.as_i64().unwrap()),
                    Value::Bool(flag) => MontyObject::bool(flag),
                    other => panic!("not a test argument: {other}"),
                };
                (MontyObject::string(key), value)
            })
            .collect(),
    })
}

/// What the model read as the result of the program: the last tool result of its last request.
fn result_of(setup: &Setup) -> String {
    let seen = setup.seen.lock().unwrap();
    seen.last()
        .and_then(|request| request.last_result.clone())
        .expect("the model read a result")
}

fn started(events: &[SessionEvent]) -> Vec<(String, String, Option<String>)> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolStarted {
                call_id,
                tool,
                parent_call_id,
                ..
            } => Some((call_id.clone(), tool.clone(), parent_call_id.clone())),
            _ => None,
        })
        .collect()
}

fn finished(events: &[SessionEvent]) -> Vec<(String, bool, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolFinished {
                call_id,
                ok,
                output,
                ..
            } => Some((call_id.clone(), *ok, output.clone())),
            _ => None,
        })
        .collect()
}

fn error_text(answer: &FakeAnswer) -> &str {
    match answer {
        FakeAnswer::Error(message) => message,
        other => panic!("expected an error answer, got {other:?}"),
    }
}

#[tokio::test]
async fn it_is_offered_only_when_the_setting_the_model_and_the_workspace_allow() {
    let offered = |setup: &Setup| setup.seen.lock().unwrap()[0].clone();
    // On: after run_command, with its sentence in the system prompt.
    let on = start(Options {
        root: vec![None],
        ..Options::default()
    })
    .await;
    run_turn(&on.session, "go", no_answers).await;
    let request = offered(&on);
    let at = request.names.iter().position(|name| name == "run_script");
    assert_eq!(
        at,
        request
            .names
            .iter()
            .position(|name| name == "run_command")
            .map(|index| index + 1),
        "{:?}",
        request.names
    );
    assert!(request.system.contains(SENTENCE), "{}", request.system);
    // Off, `auto` with a hosted model, no runner's host processes, and a model that is on
    // this machine with `auto`: only the last is on.
    let cases = [
        (HarnessMode::Off, false, false, false),
        (HarnessMode::Auto, false, false, false),
        (HarnessMode::On, false, true, false),
        (HarnessMode::Auto, true, false, true),
    ];
    for (mode, local, no_host, expected) in cases {
        let setup = start(Options {
            root: vec![None],
            code_mode: mode,
            local,
            no_host_processes: no_host,
            ..Options::default()
        })
        .await;
        run_turn(&setup.session, "go", no_answers).await;
        let request = offered(&setup);
        assert_eq!(
            request.names.iter().any(|name| name == "run_script"),
            expected,
            "{mode:?} local {local} no_host {no_host}"
        );
        assert_eq!(request.system.contains(SENTENCE), expected);
    }
}

#[tokio::test]
async fn with_code_mode_off_the_tools_and_prompt_are_those_of_a_session_without_it() {
    // Off with a runner and `auto` for a hosted model send the same bytes as each other, and
    // neither mentions the tool.
    let mut sent = Vec::new();
    for mode in [HarnessMode::Off, HarnessMode::Auto] {
        let setup = start(Options {
            root: vec![None],
            code_mode: mode,
            ..Options::default()
        })
        .await;
        run_turn(&setup.session, "go", no_answers).await;
        sent.push(setup.seen.lock().unwrap()[0].clone());
    }
    assert_eq!(sent[0].tools_json, sent[1].tools_json);
    assert!(!sent[0].tools_json.contains("run_script"));
    assert!(!sent[0].system.contains("run_script"));
}

#[tokio::test]
async fn a_program_reads_through_real_calls_and_only_its_output_comes_back() {
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            FakeStep::NameLookup("read_file".into()),
            call("read_file", vec![("path", json!("big.txt"))]),
            FakeStep::Print("50000\n".into()),
        ])),
        ..Options::default()
    })
    .await;
    std::fs::write(setup.project.path().join("big.txt"), "x".repeat(50_000)).unwrap();
    let events = run_turn(&setup.session, "count", no_answers).await;
    // The inner call is a call of its own, with the program's id as its parent; the program's
    // own call finishes last.
    assert_eq!(
        started(&events),
        vec![
            ("call0".to_string(), "run_script".to_string(), None),
            (
                "call0:1".to_string(),
                "read_file".to_string(),
                Some("call0".to_string())
            ),
        ]
    );
    let done = finished(&events);
    assert_eq!(done.len(), 2);
    assert_eq!(done[0].0, "call0:1");
    assert!(done[0].1);
    assert_eq!(done[1].0, "call0");
    assert!(done[1].1, "{done:?}");
    // The 50 KB the program read never reaches the conversation.
    let result = result_of(&setup);
    assert!(result.len() < 400, "{result}");
    assert!(result.contains("50000"), "{result}");
    assert!(result.contains("(1 tool call: read_file ×1)"), "{result}");
    // The program was given the file's text, as a value.
    assert!(matches!(
        setup.runner.answers().as_slice(),
        [FakeAnswer::Name(Some(_)), FakeAnswer::Value(_)]
    ));
    assert_eq!(setup.runner.live(), 0);
}

#[tokio::test]
async fn the_tools_a_program_may_not_call_raise_and_never_reach_dispatch() {
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            // Looked up, then called.
            FakeStep::NameLookup("spawn_agent".into()),
            call("spawn_agent", vec![("brief", json!("do it"))]),
            // Never looked up: a worker that sends a call for a tool it was not given.
            call("ask_user", vec![]),
            call("memory_remember", vec![]),
            // Another spelling of the same refusal, and one that names nothing.
            call("call_tool", vec![("name", json!("ask_user"))]),
            call("no_such_tool", vec![]),
            // A name the program reads that is no tool.
            FakeStep::NameLookup("no_such_tool".into()),
        ])),
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    assert_eq!(answers.len(), 7, "{answers:?}");
    assert!(matches!(&answers[0], FakeAnswer::Name(Some(name)) if name == "spawn_agent"));
    for index in [1, 2, 3, 4] {
        assert!(
            error_text(&answers[index])
                .contains("cannot be called from a program; call it directly"),
            "{index}: {answers:?}"
        );
    }
    assert!(error_text(&answers[5]).contains("not a function this program may call"));
    assert_eq!(answers[6], FakeAnswer::Name(None));
    // Nothing but the program's own call ran.
    assert_eq!(
        started(&events)
            .into_iter()
            .map(|(_, tool, _)| tool)
            .collect::<Vec<_>>(),
        ["run_script"]
    );
}

#[tokio::test]
async fn a_program_cannot_nest_a_program_or_reach_the_loader() {
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            call("run_script", vec![("code", json!("print(1)"))]),
            call("tool_search", vec![("query", json!("x"))]),
        ])),
        ..Options::default()
    })
    .await;
    run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    assert_eq!(answers.len(), 2, "{answers:?}");
    for answer in &answers {
        assert!(error_text(answer).contains("cannot be called from a program"));
    }
    // Only the first program was started.
    assert_eq!(setup.runner.started().len(), 1);
}

#[tokio::test]
async fn the_tool_function_calls_a_tool_by_any_name() {
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            FakeStep::NameLookup("tool".into()),
            FakeStep::Call(Call {
                function: "tool".into(),
                args: vec![MontyObject::string("list_dir"), MontyObject::string(".")],
                kwargs: vec![],
            }),
            // A call through `tool` to a refused name, and to one that is no tool.
            FakeStep::Call(Call {
                function: "tool".into(),
                args: vec![MontyObject::string("update_plan")],
                kwargs: vec![],
            }),
            FakeStep::Call(Call {
                function: "tool".into(),
                args: vec![MontyObject::string("no.such-tool")],
                kwargs: vec![],
            }),
        ])),
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    assert!(matches!(&answers[1], FakeAnswer::Value(_)), "{answers:?}");
    assert!(error_text(&answers[2]).contains("cannot be called from a program"));
    assert!(error_text(&answers[3]).contains("not a tool this program may call"));
    assert!(
        started(&events)
            .iter()
            .any(|(_, tool, _)| tool == "list_dir")
    );
}

#[tokio::test]
async fn plan_mode_refuses_an_inner_write_and_a_locked_profile_leaves_the_shell_out_of_reach() {
    // Plan mode: an inner write is refused, a read runs.
    let planning = start(Options {
        root: vec![script_step(), None],
        mode: PermissionMode::Plan,
        runner: Some(FakeRunner::new().script(vec![
            call(
                "write_file",
                vec![("path", json!("a.txt")), ("content", json!("x"))],
            ),
            call("list_dir", vec![("path", json!("."))]),
        ])),
        ..Options::default()
    })
    .await;
    run_turn(&planning.session, "go", no_answers).await;
    let answers = planning.runner.answers();
    assert!(error_text(&answers[0]).contains("plan mode"), "{answers:?}");
    assert!(matches!(&answers[1], FakeAnswer::Value(_)), "{answers:?}");
    assert!(!planning.project.path().join("a.txt").exists());
    // A permission profile that locks the session to local files hides the shell: a program
    // that calls it finds it is no function it may call.
    let locked = start(Options {
        root: vec![script_step(), None],
        profile: ProfileRules {
            mcp: Allowlist::All,
            plugins: Allowlist::All,
            local_files_only: true,
        },
        runner: Some(FakeRunner::new().script(vec![call(
            "run_command",
            vec![("command", json!("echo hi"))],
        )])),
        ..Options::default()
    })
    .await;
    run_turn(&locked.session, "go", no_answers).await;
    let answers = locked.runner.answers();
    assert!(
        error_text(&answers[0]).contains("run_command is not a function this program may call"),
        "{answers:?}"
    );
}

/// A `tool.before` hook on `matcher` that answers with `answer`, and the payloads it received.
async fn hook(matcher: &str, answer: Value) -> (ConfiguredHook, Arc<Mutex<Vec<Value>>>) {
    slow_hook(matcher, answer, Duration::ZERO).await
}

/// [`hook`] that takes `delay` to answer.
async fn slow_hook(
    matcher: &str,
    answer: Value,
    delay: Duration,
) -> (ConfiguredHook, Arc<Mutex<Vec<Value>>>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let app = Router::new().route(
        "/hook",
        post(move |axum::Json(body): axum::Json<Value>| {
            let recorded = Arc::clone(&recorded);
            let answer = answer.clone();
            async move {
                recorded.lock().unwrap().push(body);
                tokio::time::sleep(delay).await;
                axum::Json(answer)
            }
        }),
    );
    let url = format!("{}/hook", serve(app).await);
    (
        ConfiguredHook {
            event: "tool.before".into(),
            matcher: matcher.into(),
            command: String::new(),
            url: Some(url),
            headers: Default::default(),
            timeout_s: Some(5),
        },
        bodies,
    )
}

#[tokio::test]
async fn a_hook_on_an_inner_call_blocks_or_rewrites_it_and_sees_where_it_came_from() {
    let (blocker, blocked_bodies) =
        hook("write_file", json!({"decision": "block", "reason": "nope"})).await;
    let rewrite = json!({"updated_input": {"path": "other.txt"}});
    let (rewriter, rewritten_bodies) = hook("read_file", rewrite).await;
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            call(
                "write_file",
                vec![("path", json!("a.txt")), ("content", json!("x"))],
            ),
            call("read_file", vec![("path", json!("orig.txt"))]),
        ])),
        hooks: vec![blocker, rewriter],
        ..Options::default()
    })
    .await;
    std::fs::write(setup.project.path().join("other.txt"), "other-content").unwrap();
    run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    // The program sees the hook's refusal as an exception.
    assert!(error_text(&answers[0]).contains("nope"), "{answers:?}");
    assert!(!setup.project.path().join("a.txt").exists());
    // The hook was told the call came from the program that made it.
    let bodies = blocked_bodies.lock().unwrap();
    let text = bodies[0].to_string();
    assert!(text.contains("from_program"), "{text}");
    assert!(text.contains("call0"), "{text}");
    // The rewriting hook ran on the inner call: the same tool read the other file, and the
    // program's value is the file's text without the note that a hook rewrote the call.
    assert!(!rewritten_bodies.lock().unwrap().is_empty());
    let FakeAnswer::Value(read) = &answers[1] else {
        panic!("expected the read's text, got {answers:?}");
    };
    let text = read.to_string();
    assert!(text.contains("other-content"), "{text}");
    assert!(!text.contains("hook rewrote"), "{text}");
}

#[tokio::test]
async fn an_inner_call_that_asks_says_it_came_from_a_program_and_is_allowed_or_denied() {
    let setup = start(Options {
        root: vec![script_step(), None],
        mode: PermissionMode::Default,
        runner: Some(FakeRunner::new().script(vec![
            call(
                "write_file",
                vec![("path", json!("a.txt")), ("content", json!("x"))],
            ),
            call(
                "write_file",
                vec![("path", json!("b.txt")), ("content", json!("y"))],
            ),
        ])),
        ..Options::default()
    })
    .await;
    let mut asked = Vec::new();
    let events = run_turn(&setup.session, "go", |event| {
        let SessionEvent::PermissionRequested { summary, .. } = event else {
            return None;
        };
        asked.push(summary.clone());
        // The first is allowed, the second denied.
        Some(if asked.len() == 1 {
            PermissionDecision::Allow
        } else {
            PermissionDecision::deny_with("no")
        })
    })
    .await;
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked
            .iter()
            .all(|summary| summary.starts_with("From a program: ")),
        "{asked:?}"
    );
    let answers = setup.runner.answers();
    assert!(matches!(&answers[0], FakeAnswer::Value(_)), "{answers:?}");
    assert!(error_text(&answers[1]).contains("denied"), "{answers:?}");
    assert!(setup.project.path().join("a.txt").exists());
    assert!(!setup.project.path().join("b.txt").exists());
    // The program itself asked nothing: only its two calls did.
    assert!(
        finished(&events)
            .iter()
            .any(|(id, ok, _)| id == "call0" && *ok)
    );
}

#[tokio::test]
async fn in_auto_mode_an_inner_write_is_asked_not_classified() {
    let setup = start(Options {
        root: vec![script_step(), None],
        mode: PermissionMode::Auto,
        runner: Some(FakeRunner::new().script(vec![call(
            "write_file",
            vec![("path", json!("a.txt")), ("content", json!("x"))],
        )])),
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", |event| {
        matches!(event, SessionEvent::PermissionRequested { .. })
            .then(|| PermissionDecision::deny_with("no"))
    })
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::PermissionRequested { .. })),
        "the write should have asked"
    );
    // The classifier was never consulted, so no decision of auto mode was recorded.
    assert!(
        !events.iter().any(|event| matches!(
            event,
            SessionEvent::Notice { message } if message.contains("Auto mode")
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_program_waits_for_approvals_only_so_long_and_then_asks_nothing_more() {
    let setup = start(Options {
        root: vec![script_step(), None],
        mode: PermissionMode::Default,
        runner: Some(FakeRunner::new().script(vec![
            call(
                "write_file",
                vec![("path", json!("a.txt")), ("content", json!("x"))],
            ),
            call(
                "write_file",
                vec![("path", json!("b.txt")), ("content", json!("y"))],
            ),
        ])),
        tweak: |harness| harness.script_approval_wait_secs = 1,
        ..Options::default()
    })
    .await;
    // Nobody answers.
    let events = run_turn(&setup.session, "go", no_answers).await;
    let asked: Vec<u64> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::PermissionRequested { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .collect();
    // Only the first call asked; the budget was used up, so the second was denied unasked.
    assert_eq!(asked.len(), 1, "{events:?}");
    let withdrawn: Vec<u64> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::PermissionWithdrawn { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn, asked);
    let answers = setup.runner.answers();
    assert!(error_text(&answers[0]).contains("denied"), "{answers:?}");
    assert!(error_text(&answers[1]).contains("denied"), "{answers:?}");
    // An answer that arrives now is too late.
    assert!(setup.session.request_expired(asked[0]));
    assert!(!setup.project.path().join("a.txt").exists());
}

/// A stop during a program's permission wait takes the request back at once, not when the
/// program's approval budget runs out.
#[tokio::test]
async fn a_stop_during_a_programs_permission_wait_withdraws_the_request() {
    let setup = start(Options {
        root: vec![script_step(), None],
        mode: PermissionMode::Default,
        runner: Some(FakeRunner::new().script(vec![call(
            "write_file",
            vec![("path", json!("a.txt")), ("content", json!("x"))],
        )])),
        tweak: |harness| harness.script_approval_wait_secs = 600,
        ..Options::default()
    })
    .await;
    let mut events = setup.session.subscribe();
    setup.session.send("go".into()).unwrap();
    let asked = loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an event within 30 s")
            .unwrap();
        if let SessionEvent::PermissionRequested { request_id, .. } = event.event {
            break request_id;
        }
    };
    setup.session.stop();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("the request withdrawn within 10 s of the stop")
            .unwrap();
        if matches!(
            event.event,
            SessionEvent::PermissionWithdrawn { request_id, .. } if request_id == asked
        ) {
            break;
        }
    }
    assert!(!setup.project.path().join("a.txt").exists());
}

#[tokio::test]
async fn a_program_that_makes_too_many_calls_is_stopped_and_the_agent_goes_on() {
    let reads = (0..5)
        .map(|_| call("list_dir", vec![("path", json!("."))]))
        .collect();
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(reads)),
        tweak: |harness| harness.script_calls = 2,
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let result = result_of(&setup);
    assert!(result.contains("more than 2 tool calls"), "{result}");
    assert!(result.contains("(2 tool calls: list_dir ×2)"), "{result}");
    let done = finished(&events);
    assert!(done.last().is_some_and(|(id, ok, _)| id == "call0" && !*ok));
    // The program's worker is gone, and the turn finished with the model's own answer.
    assert_eq!(setup.runner.live(), 0);
    assert_eq!(setup.seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_program_that_never_answers_ends_at_its_wall_budget() {
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(
            FakeRunner::new().script(vec![FakeStep::Print("started\n".into()), FakeStep::Stall]),
        ),
        tweak: |harness| harness.script_wall_secs = 1,
        ..Options::default()
    })
    .await;
    run_turn(&setup.session, "go", no_answers).await;
    let result = result_of(&setup);
    assert!(result.contains("started"), "{result}");
    assert!(result.contains("ran out of time"), "{result}");
    assert_eq!(setup.runner.live(), 0);
}

#[tokio::test]
async fn output_past_the_cap_keeps_the_head_and_the_tail_and_a_failure_comes_with_its_traceback() {
    let long = format!("{}{}", "a".repeat(5_000), "z".repeat(5_000));
    let traceback = format!(
        "Traceback (most recent call last):\n{}NameError: x",
        " ".repeat(10)
    );
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            FakeStep::Print(long),
            FakeStep::Done(Err(ScriptError::Program {
                exc_type: "NameError".into(),
                message: "x".into(),
                rendered: traceback.clone(),
            })),
        ])),
        tweak: |harness| harness.script_output_chars = 300,
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let result = result_of(&setup);
    assert!(result.contains(&"a".repeat(200)), "{result}");
    assert!(result.contains(&"z".repeat(100)), "{result}");
    assert!(!result.contains(&"a".repeat(201)), "{result}");
    assert!(result.contains("output cut to 300 characters"), "{result}");
    assert!(result.contains("NameError: x"), "{result}");
    assert!(result.len() < 300 + 300 + 2_000, "{}", result.len());
    // A program that raised is a failed call.
    assert!(finished(&events).last().is_some_and(|(_, ok, _)| !*ok));
}

#[tokio::test]
async fn a_program_that_names_eval_or_a_program_over_the_code_limit_never_starts() {
    let setup = start(Options {
        root: vec![
            Some(("run_script", json!({"code": "x = eval('1')"}))),
            Some(("run_script", json!({"code": "y".repeat(100)}))),
            None,
        ],
        runner: Some(FakeRunner::new()),
        tweak: |harness| harness.script_code_chars = 50,
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let done = finished(&events);
    assert_eq!(done.len(), 2, "{done:?}");
    assert!(!done[0].1 && !done[1].1);
    assert!(done[1].2.contains("limit is 50"), "{}", done[1].2);
    // The first reached the runner, which refused it; the second never did.
    assert!(setup.runner.started().is_empty());
}

#[tokio::test]
async fn a_stalled_program_leaves_the_agent_able_to_make_direct_calls_after_it() {
    // The program ends by its wall budget; the next direct call of the same agent is a direct
    // call (it can still ask a subagent-only tool, which a program may not).
    let setup = start(Options {
        root: vec![script_step(), Some(("list_agents", json!({}))), None],
        runner: Some(FakeRunner::new().script(vec![FakeStep::Stall])),
        tweak: |harness| harness.script_wall_secs = 1,
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let done = finished(&events);
    let last = done.last().expect("a result");
    assert!(last.1, "list_agents after a program should run: {done:?}");
}

#[tokio::test]
async fn a_program_may_not_install_or_remove_extensions() {
    let setup = start(Options {
        root: vec![script_step(), None],
        runner: Some(FakeRunner::new().script(vec![
            FakeStep::NameLookup("install_extension".into()),
            call("install_extension", vec![("name", json!("x"))]),
            call("uninstall_extension", vec![("name", json!("x"))]),
            FakeStep::Call(Call {
                function: "tool".into(),
                args: vec![MontyObject::string("install_extension")],
                kwargs: vec![],
            }),
        ])),
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    assert_eq!(answers.len(), 4, "{answers:?}");
    for answer in &answers[1..3] {
        assert!(
            error_text(answer).contains("cannot be called from a program; call it directly"),
            "{answers:?}"
        );
    }
    // `tool` was never looked up, so the call through it is refused either way.
    assert!(matches!(&answers[3], FakeAnswer::Error(_)), "{answers:?}");
    assert_eq!(
        started(&events)
            .into_iter()
            .map(|(_, tool, _)| tool)
            .collect::<Vec<_>>(),
        ["run_script"]
    );
}

#[tokio::test]
async fn a_tool_that_left_the_agents_tools_is_out_of_a_programs_reach() {
    // The variant drops write_file from the root's tools: a program can neither look it up
    // nor call it, by name or through `tool`.
    let setup = start(Options {
        root: vec![script_step(), None],
        edits: imperium_protocol::methods::ToolEdits {
            drop: vec!["write_file".into()],
            ..Default::default()
        },
        runner: Some(FakeRunner::new().script(vec![
            FakeStep::NameLookup("write_file".into()),
            call(
                "write_file",
                vec![("path", json!("a.txt")), ("content", json!("x"))],
            ),
            FakeStep::NameLookup("tool".into()),
            FakeStep::Call(Call {
                function: "tool".into(),
                args: vec![MontyObject::string("write_file")],
                kwargs: vec![
                    (MontyObject::string("path"), MontyObject::string("b.txt")),
                    (MontyObject::string("content"), MontyObject::string("y")),
                ],
            }),
        ])),
        ..Options::default()
    })
    .await;
    let events = run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    assert_eq!(answers.len(), 4, "{answers:?}");
    assert_eq!(answers[0], FakeAnswer::Name(None));
    assert!(
        error_text(&answers[1]).contains("write_file is not a function this program may call"),
        "{answers:?}"
    );
    assert!(
        error_text(&answers[3]).contains("write_file is not a tool this program may call"),
        "{answers:?}"
    );
    assert!(!setup.project.path().join("a.txt").exists());
    assert!(!setup.project.path().join("b.txt").exists());
    assert_eq!(
        started(&events)
            .into_iter()
            .map(|(_, tool, _)| tool)
            .collect::<Vec<_>>(),
        ["run_script"]
    );
}

#[tokio::test]
async fn an_inner_call_past_the_wall_budget_is_dropped_and_the_agent_goes_on_directly() {
    // The inner read waits on a slow hook longer than the program's whole wall budget: it is
    // stopped there, the program ends, and the agent's next call is a direct one (list_agents,
    // which a program may not call, runs).
    let (slow, _) = slow_hook("read_file", json!({}), Duration::from_secs(4)).await;
    let setup = start(Options {
        root: vec![script_step(), Some(("list_agents", json!({}))), None],
        runner: Some(FakeRunner::new().script(vec![
            call("read_file", vec![("path", json!("a.txt"))]),
            FakeStep::Print("never\n".into()),
        ])),
        hooks: vec![slow],
        tweak: |harness| harness.script_wall_secs = 1,
        ..Options::default()
    })
    .await;
    std::fs::write(setup.project.path().join("a.txt"), "a").unwrap();
    let events = run_turn(&setup.session, "go", no_answers).await;
    let done = finished(&events);
    // The inner call is reported finished (failed), then the program, then the direct call.
    let ids: Vec<&str> = done.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(ids, ["call0:1", "call0", "call1"], "{done:?}");
    assert!(!done[0].1);
    assert!(done[0].2.contains("ran out of time"), "{}", done[0].2);
    assert!(!done[1].1);
    assert!(
        done[1].2.contains("ran out of time") && done[1].2.contains("while read_file ran"),
        "{}",
        done[1].2
    );
    assert!(!done[1].2.contains("never"), "{}", done[1].2);
    assert!(
        done[2].1,
        "list_agents after the program should run: {done:?}"
    );
    // Its started event has no parent: it is not taken for a call of the program.
    assert!(
        started(&events)
            .iter()
            .any(|(id, tool, parent)| id == "call1" && tool == "list_agents" && parent.is_none())
    );
    assert_eq!(setup.runner.live(), 0);
}

/// A local runtime with every model loaded, all served at `url`.
#[derive(Debug)]
struct FakeRuntime {
    url: String,
}

impl LocalModels for FakeRuntime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.url.clone(), Some(0), None, ())) })
    }
}

fn spawn(agent: Option<&str>) -> Step {
    let mut arguments = json!({"brief": "look at the project"});
    if let Some(agent) = agent {
        arguments["agent"] = json!(agent);
    }
    Some(("spawn_agent", arguments))
}

fn subagent_requests(setup: &Setup) -> Vec<Seen> {
    setup
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.subagent)
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_subagent_with_a_local_model_gets_run_script_and_keeps_its_own_profile() {
    let setup = start(Options {
        root: vec![spawn(None), Some(("await_tasks", json!({}))), None],
        sub: vec![script_step(), None],
        // `auto` is on for a model that runs on this machine; the subagent has the same model.
        code_mode: HarnessMode::Auto,
        local: true,
        profile: ProfileRules {
            mcp: Allowlist::All,
            plugins: Allowlist::All,
            local_files_only: true,
        },
        runner: Some(FakeRunner::new().script(vec![
            call("list_dir", vec![("path", json!("."))]),
            call("run_command", vec![("command", json!("echo hi"))]),
        ])),
        ..Options::default()
    })
    .await;
    run_turn(&setup.session, "go", no_answers).await;
    let sub = subagent_requests(&setup);
    assert!(!sub.is_empty());
    assert!(sub[0].names.iter().any(|name| name == "run_script"));
    assert!(sub[0].system.contains(SENTENCE));
    let answers = setup.runner.answers();
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(matches!(&answers[0], FakeAnswer::Value(_)), "{answers:?}");
    assert!(
        error_text(&answers[1]).contains("run_command is not a function this program may call"),
        "{answers:?}"
    );
}

#[tokio::test]
async fn a_named_agent_has_run_script_only_if_its_file_lists_it_and_calls_only_listed_tools() {
    let file = |tools: &str| {
        format!("---\nname: scout\ndescription: Reads.\ntools: {tools}\n---\nRead only.\n")
    };
    // Without `run_script` in its list the agent is not offered it, and a call is refused.
    let without = start(Options {
        root: vec![spawn(Some("scout")), Some(("await_tasks", json!({}))), None],
        sub: vec![script_step(), None],
        agents: vec![("scout.md", file("read_file"))],
        runner: Some(FakeRunner::new()),
        ..Options::default()
    })
    .await;
    run_turn(&without.session, "go", no_answers).await;
    let sub = subagent_requests(&without);
    assert!(!sub.is_empty());
    assert!(sub[0].names.iter().all(|name| name != "run_script"));
    assert!(without.runner.started().is_empty());
    // With it, an unlisted tool is out of the program's reach.
    let with = start(Options {
        root: vec![spawn(Some("scout")), Some(("await_tasks", json!({}))), None],
        sub: vec![script_step(), None],
        agents: vec![("scout.md", file("read_file, run_script"))],
        runner: Some(FakeRunner::new().script(vec![
            call("list_dir", vec![("path", json!("."))]),
            call("read_file", vec![("path", json!("note.txt"))]),
        ])),
        ..Options::default()
    })
    .await;
    std::fs::write(with.project.path().join("note.txt"), "a note").unwrap();
    run_turn(&with.session, "go", no_answers).await;
    let sub = subagent_requests(&with);
    assert!(sub[0].names.iter().any(|name| name == "run_script"));
    let answers = with.runner.answers();
    assert_eq!(answers.len(), 2, "{answers:?}");
    assert!(
        error_text(&answers[0]).contains("is not a function this program may call")
            || error_text(&answers[0]).contains("not one of the tools of the agent scout"),
        "{answers:?}"
    );
    assert!(matches!(&answers[1], FakeAnswer::Value(_)), "{answers:?}");
}

#[tokio::test]
async fn a_background_command_a_program_started_outlives_it_and_can_be_read() {
    // The program starts the command; later turns read it until the output shows (bounded).
    let mut root = vec![script_step()];
    for _ in 0..25 {
        root.push(Some(("command_output", json!({"id": "p1"}))));
        root.push(None);
    }
    let setup = start(Options {
        root,
        runner: Some(FakeRunner::new().script(vec![call(
            "run_command",
            vec![
                ("command", json!("echo from-program")),
                ("background", json!(true)),
            ],
        )])),
        ..Options::default()
    })
    .await;
    let mut events = run_turn(&setup.session, "go", no_answers).await;
    let answers = setup.runner.answers();
    assert!(matches!(&answers[0], FakeAnswer::Value(_)), "{answers:?}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let found = loop {
        let reads: Vec<_> = finished(&events)
            .into_iter()
            .filter(|(id, _, _)| id != "call0")
            .collect();
        if let Some(read) = reads.iter().find(|read| read.2.contains("from-program")) {
            break read.clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no output from p1 within 5 s: {reads:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        events = run_turn(&setup.session, "again", no_answers).await;
    };
    assert!(found.1, "{found:?}");
}
