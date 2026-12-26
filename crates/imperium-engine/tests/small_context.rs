//! A session on a small context: compaction keeps the user's task word for word, the files'
//! paths and the open steps while loaded reference text gives way; tools are loaded on demand up
//! to a threshold; and the prompt names the shell that runs commands. The models are scripts.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_api::{
    AcquireFuture, Availability, FunctionCall, LocalLease, LocalModels, LocalRequest,
    PermissionMode, ToolCall, ToolSpec, Usage,
};
use imperium_config::{Enforce, HarnessMode, HarnessSettings};
use imperium_engine::{ChatClient, ChatClients, ResolvedModel, Session, SessionConfig};
use imperium_models::{ChatFuture, ChatRequest, Completion, Endpoint};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use imperium_tools::{CommandShell, Workspace};
use imperium_workflow::{ContextIndex, Pack};
use serde_json::{Value, json};

/// More than a line long, so a paraphrase would not pass for it.
const TASK: &str = "Port the number parser to the new lexer: keep `1_000` and `0x1F` working, \
                    keep the message \"digit expected\", and leave src/generated.rs alone.";
const REFERENCE: &str = "workflows/AGENTS.debugging.md";
/// A sentence of the reference's text, repeated to about 4,000 tokens.
const RULE: &str = "Reproduce the failure before you change anything. ";

fn completion(text: &str, call: Option<(String, &str, Value)>) -> Completion {
    Completion {
        text: text.into(),
        tool_calls: call
            .into_iter()
            .map(|(id, name, arguments)| ToolCall {
                id,
                kind: "function".into(),
                function: FunctionCall {
                    name: name.into(),
                    arguments: arguments.to_string(),
                },
            })
            .collect(),
        finish_reason: Some("stop".into()),
        ..Completion::default()
    }
}

/// Loads the reference, sets a plan, then reads one file after another until it was summarised
/// twice (at most 35 files), and ends.
#[derive(Debug, Default)]
struct Worker {
    /// The reference as the pack serves it.
    reference: String,
    /// The messages of each call but the summaries', as JSON.
    turns: Mutex<Vec<Value>>,
    summaries: Mutex<usize>,
}

impl ChatClient for Worker {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let messages = serde_json::to_value(request.messages).unwrap();
            if messages[0]["content"]
                .as_str()
                .is_some_and(|text| text.starts_with("You summarise"))
            {
                let mut summaries = self.summaries.lock().unwrap();
                *summaries += 1;
                // As little as a small model wrote: no task, no path.
                return Ok(completion("Some files were read.", None));
            }
            let mut turns = self.turns.lock().unwrap();
            turns.push(messages);
            let step = turns.len();
            let call = match step {
                1 => ("context_load", json!({"references": [self.reference]})),
                2 => (
                    "update_plan",
                    json!({"goal": "port the parser", "steps": [
                        {"title": "read the old parser", "status": "in_progress"},
                        {"title": "write the port", "status": "pending"},
                    ]}),
                ),
                _ if *self.summaries.lock().unwrap() < 2 && step < 38 => (
                    "read_file",
                    json!({"path": format!("src/part_{}.rs", step - 3)}),
                ),
                _ => return Ok(completion("Done.", None)),
            };
            Ok(completion(
                "",
                Some((format!("call-{step}"), call.0, call.1)),
            ))
        })
    }
}

fn model(local: bool, window: Option<u64>) -> ResolvedModel {
    ResolvedModel {
        spec: if local { "llamacpp:m" } else { "cloud:m" }.into(),
        endpoint: Endpoint {
            base_url: if local { "" } else { "http://hosted/v1" }.into(),
            api_key: None,
        },
        model: "m".into(),
        pricing: None,
        local,
        context_window: window,
        kind: "scripted".into(),
        reasoning: None,
    }
}

fn config(
    dir: &std::path::Path,
    client: Arc<dyn ChatClient>,
    model: ResolvedModel,
    tool_loading: HarnessMode,
) -> SessionConfig {
    let mut clients = ChatClients::default();
    clients.register("scripted", move |_http, _endpoint| Arc::clone(&client));
    SessionConfig {
        model: Some(model),
        clients,
        max_steps: 40,
        loop_guard: imperium_engine::LoopGuardConfig::off(),
        auto_compact_at: Some(0.85),
        harness: HarnessSettings {
            dereference: HarnessMode::Off,
            state: HarnessMode::Off,
            hints: HarnessMode::Off,
            clarify: HarnessMode::Off,
            tool_loading,
            ..HarnessSettings::default()
        },
        ..common::session_config(
            "small".into(),
            Workspace::new(dir).unwrap(),
            dir.join(".journal/small.jsonl"),
        )
    }
}

/// Runs one turn and returns its events.
async fn turn(session: &Session, text: &str) -> Vec<SessionEvent> {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut seen = Vec::new();
    loop {
        let AgentEvent { event, .. } = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        assert!(
            !matches!(event, SessionEvent::TurnFailed { .. }),
            "turn failed: {event:?}"
        );
        let done = matches!(event, SessionEvent::TurnCompleted { .. });
        seen.push(event);
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn a_small_context_compacted_twice_still_holds_the_task_the_paths_and_the_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let pack = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pack.path().join("workflows")).unwrap();
    std::fs::write(
        pack.path().join("AGENTS.md"),
        format!("- Incorrect behavior or incidents: [Debugging]({REFERENCE}).\n"),
    )
    .unwrap();
    std::fs::write(
        pack.path().join(REFERENCE),
        format!("# Debugging\n\n{}\n", RULE.repeat(370)),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    for part in 0..36 {
        let path = dir.path().join(format!("src/part_{part}.rs"));
        std::fs::write(path, "word ".repeat(1_000)).unwrap();
    }
    let pack_name = pack.path().file_name().unwrap().to_string_lossy();
    let worker = Arc::new(Worker {
        reference: format!("{pack_name}:{REFERENCE}"),
        ..Worker::default()
    });
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], dir.path());
    let session = Session::spawn(SessionConfig {
        context: Some(Arc::new(index)),
        ..config(
            dir.path(),
            Arc::clone(&worker) as Arc<dyn ChatClient>,
            model(false, Some(20_000)),
            HarnessMode::Off,
        )
    })
    .unwrap();

    let events = turn(&session, TASK).await;

    let compacted = events
        .iter()
        .filter(|event| matches!(event, SessionEvent::ContextCompacted { .. }))
        .count();
    assert_eq!((*worker.summaries.lock().unwrap(), compacted), (2, 2));
    let turns = worker.turns.lock().unwrap();
    // The reference was read whole before the first compaction.
    assert!(turns[1].to_string().contains(RULE.trim()));
    let last = turns.last().unwrap();
    let kept = last[1]["content"].as_str().unwrap();
    // The task word for word and once, though the model's summaries never mention it.
    assert_eq!(kept.matches(TASK).count(), 1, "{kept}");
    // The full paths, from before the first compaction on.
    for path in ["src/part_0.rs", "src/part_1.rs"] {
        assert!(kept.contains(&format!("- read: {path}\n")), "{kept}");
    }
    // The open steps.
    assert!(
        kept.contains("write the port") && kept.contains("read the old parser"),
        "{kept}"
    );
    // The reference text gave way first; its name says how to load it again.
    assert!(!last.to_string().contains(RULE.trim()), "{kept}");
    assert!(
        kept.contains(&format!("- context_load: {}", worker.reference)),
        "{kept}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::Notice { message } if message.contains("can load them again")
    )));
}

/// Loads the required rules, reads files until the conversation was summarised, then writes: once
/// as it is, and once after it loaded the rules again (`stubborn`: over and over).
#[derive(Debug, Default)]
struct Gated {
    stubborn: bool,
    rules: String,
    calls: Mutex<usize>,
    /// The step at which the first summary was seen; 0 before.
    summarised: Mutex<usize>,
    /// Loads the rules inside a task, ends it, and writes once after the first summary.
    scoped: bool,
    /// Whether the request that asked for that write still held the rules' text.
    wrote_with_rules: Arc<Mutex<Option<bool>>>,
}

impl ChatClient for Gated {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let messages = serde_json::to_value(request.messages).unwrap();
            let mut calls = self.calls.lock().unwrap();
            let mut summarised = self.summarised.lock().unwrap();
            if messages[0]["content"]
                .as_str()
                .is_some_and(|text| text.starts_with("You summarise"))
            {
                if *summarised == 0 {
                    *summarised = *calls;
                }
                return Ok(completion("Some files were read.", None));
            }
            *calls += 1;
            let load = ("context_load", json!({"references": [self.rules]}));
            // The stubborn one's file is long: it and the rules never fit beside each other.
            let words = if self.stubborn { 4_200 } else { 285 };
            let write = (
                "write_file",
                json!({"path": "out.txt", "content": "ported ".repeat(words)}),
            );
            if self.scoped {
                let call = match (*calls, *summarised) {
                    (1, _) => ("begin_task", json!({"title": "read the rules"})),
                    (2, _) => load,
                    (3, _) => ("end_task", json!({})),
                    (step, 0) if step < 34 => (
                        "read_file",
                        json!({"path": format!("src/part_{}.rs", step - 4)}),
                    ),
                    (step, at) if step == at + 1 => {
                        let held = messages
                            .to_string()
                            .contains(&format!("<loaded reference=\\\"{}", self.rules));
                        *self.wrote_with_rules.lock().unwrap() = Some(held);
                        write
                    }
                    _ => return Ok(completion("Done.", None)),
                };
                return Ok(completion(
                    "",
                    Some((format!("call-{calls}"), call.0, call.1)),
                ));
            }
            let call = match (*calls, *summarised) {
                (1, _) => load,
                (step, 0) if step < 30 => {
                    ("read_file", json!({"path": format!("src/part_{step}.rs")}))
                }
                (step, at) if self.stubborn => {
                    if (step - at) % 2 == 1 {
                        write
                    } else {
                        load
                    }
                }
                (step, at) => match step - at {
                    1 | 3 => write,
                    2 => load,
                    _ => return Ok(completion("Done.", None)),
                },
            };
            Ok(completion(
                "",
                Some((format!("call-{calls}"), call.0, call.1)),
            ))
        })
    }
}

/// A session whose pack requires rules of `sentences` sentences, on a window of `window` tokens
/// that is compacted from the share `at` on. The pack's folder has to outlive it.
fn gated_session(
    dir: &std::path::Path,
    window: u64,
    at: f64,
    sentences: usize,
    stubborn: bool,
    scoped: Option<Arc<Mutex<Option<bool>>>>,
) -> (Session, String, tempfile::TempDir) {
    let pack = tempfile::tempdir().unwrap();
    std::fs::write(
        pack.path().join("AGENTS.md"),
        format!("# Rules\n\n{}\n", RULE.repeat(sentences)),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for part in 0..30 {
        let path = dir.join(format!("src/part_{part}.rs"));
        std::fs::write(path, "word ".repeat(1_000)).unwrap();
    }
    let pack_name = pack.path().file_name().unwrap().to_string_lossy();
    let rules = format!("{pack_name}:AGENTS.md");
    let task_scope = if scoped.is_some() {
        HarnessMode::On
    } else {
        HarnessMode::Off
    };
    let gated = Gated {
        stubborn,
        rules: rules.clone(),
        scoped: scoped.is_some(),
        wrote_with_rules: scoped.unwrap_or_default(),
        ..Gated::default()
    };
    let index = ContextIndex::new(vec![Pack::load(pack.path()).unwrap()], dir);
    let mut settings = config(
        dir,
        Arc::new(gated) as Arc<dyn ChatClient>,
        model(false, Some(window)),
        HarnessMode::Off,
    );
    settings.harness.task_scope = task_scope;
    let session = Session::spawn(SessionConfig {
        context: Some(Arc::new(index)),
        enforce: Enforce::RequiredBeforeAction,
        auto_compact_at: Some(at),
        ..settings
    })
    .unwrap();
    session
        .workspace()
        .permissions()
        .set_mode(PermissionMode::Full);
    (session, rules, pack)
}

/// A required rule loaded inside a task that has ended does not leave with the task: either the
/// request still holds it, or the next write is held until it is loaded again.
#[tokio::test]
async fn a_required_rule_loaded_inside_a_finished_task_is_kept_or_holds_the_next_write() {
    let dir = tempfile::tempdir().unwrap();
    let held = Arc::new(Mutex::new(None));
    let (session, _, _pack) = gated_session(
        dir.path(),
        17_500,
        0.75,
        320,
        false,
        Some(Arc::clone(&held)),
    );

    let events = turn(&session, TASK).await;

    let write = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolFinished {
                tool, ok, output, ..
            } if tool.as_deref() == Some("write_file") => Some((*ok, output.clone())),
            _ => None,
        })
        .expect("the write after the compaction");
    let held = held.lock().unwrap().expect("a summary was made");
    assert!(
        held || (!write.0 && write.1.contains("load the required context first")),
        "the rules left the conversation and the write went through: {write:?}"
    );
}

/// The rules take about a quarter of the window: more than fits beside the task after a
/// compaction, and loading them again passes the trigger while the budget still holds them.
#[tokio::test]
async fn required_rules_a_compaction_dropped_hold_the_next_write_until_they_are_loaded_again() {
    let dir = tempfile::tempdir().unwrap();
    let (session, rules, _pack) = gated_session(dir.path(), 17_500, 0.75, 320, false, None);

    let events = turn(&session, TASK).await;

    let writes: Vec<(bool, &str)> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolFinished {
                tool, ok, output, ..
            } if tool.as_deref() == Some("write_file") => Some((*ok, output.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert!(!writes[0].0 && writes[0].1.contains("load the required context first"));
    assert!(writes[0].1.contains(&rules), "{writes:?}");
    assert!(writes[1].0, "{writes:?}");
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::Notice { message } if message.contains("has to load them again")
    )));
}

#[tokio::test]
async fn a_turn_whose_required_rules_never_fit_ends_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (session, _, _pack) = gated_session(dir.path(), 16_000, 0.85, 315, true, None);
    let mut events = session.subscribe();
    session.send(TASK.into()).unwrap();
    let message = loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::TurnFailed { message, .. } => break message,
            SessionEvent::TurnCompleted { .. } => panic!("the turn went on without the rules"),
            _ => {}
        }
    };
    assert!(message.contains("required rules do not fit"), "{message}");
}

/// A runtime that plans its one model with a given context.
#[derive(Debug)]
struct Runtime(Option<u64>);

impl LocalModels for Runtime {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Fits
    }

    fn has_model(&self, model: &str) -> bool {
        model == "m"
    }

    fn planned_context(&self, _model: &str) -> Option<u64> {
        self.0
    }

    fn acquire<'a>(&'a self, model: &'a str, holder: &'a str) -> AcquireFuture<'a> {
        self.acquire_with(model, holder, LocalRequest::default())
    }

    fn acquire_with<'a>(
        &'a self,
        _model: &'a str,
        _holder: &'a str,
        _request: LocalRequest,
    ) -> AcquireFuture<'a> {
        Box::pin(async { Ok(LocalLease::new("http://fake/v1".into(), Some(0), None, ())) })
    }
}

/// Answers "done" and records the tools, the system prompt and the latest message of each call.
#[derive(Debug, Default)]
struct Recorder {
    seen: Mutex<Vec<(Vec<ToolSpec>, String)>>,
    asked: Mutex<Vec<String>>,
}

impl ChatClient for Recorder {
    fn stream<'a>(
        &'a self,
        request: ChatRequest<'a>,
        _on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let messages = serde_json::to_value(request.messages).unwrap();
            let system = messages[0]["content"].as_str().unwrap_or_default();
            let latest = messages.as_array().and_then(|all| all.last()).unwrap();
            self.asked
                .lock()
                .unwrap()
                .push(latest["content"].as_str().unwrap_or_default().to_string());
            self.seen
                .lock()
                .unwrap()
                .push((request.tools.to_vec(), system.to_string()));
            Ok(Completion {
                usage: Some(Usage {
                    prompt_tokens: 100,
                    completion_tokens: 1,
                    ..Usage::default()
                }),
                ..completion("done", None)
            })
        })
    }
}

/// The tools and the system prompt of a session's first call.
async fn first_call(
    local: bool,
    planned: Option<u64>,
    tool_loading: HarnessMode,
) -> (Vec<ToolSpec>, String) {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::default());
    let runtime: Arc<dyn LocalModels> = Arc::new(Runtime(planned));
    let session = Session::spawn(SessionConfig {
        local: Some(runtime),
        ..config(
            dir.path(),
            Arc::clone(&recorder) as Arc<dyn ChatClient>,
            model(local, if local { None } else { planned }),
            tool_loading,
        )
    })
    .unwrap();
    turn(&session, "hello").await;
    recorder.seen.lock().unwrap()[0].clone()
}

#[tokio::test]
async fn tools_are_loaded_on_demand_by_default_up_to_the_small_context_threshold() {
    let default = HarnessSettings::default().tool_loading;
    assert_eq!(default, HarnessMode::Auto);
    for (local, window, mode, on_demand) in [
        (true, Some(43_008), default, true),
        (true, Some(65_536), default, true),
        (true, Some(65_537), default, false),
        (true, Some(131_072), default, false),
        // Nobody knows the window: the safe side.
        (true, None, default, true),
        (false, Some(43_008), default, false),
        // What the user set wins on every window.
        (true, Some(43_008), HarnessMode::Off, false),
        (true, Some(131_072), HarnessMode::On, true),
    ] {
        let case = format!("local {local}, window {window:?}, {mode:?}");
        let (tools, system) = first_call(local, window, mode).await;
        let offers = |name: &str| tools.iter().any(|tool| tool.name == name);
        // What the agent sees: two loader tools and a sentence about them, or every tool.
        assert_eq!(offers("tool_search"), on_demand, "{case}");
        assert_eq!(offers("call_tool"), on_demand, "{case}");
        assert_eq!(offers("spawn_agent"), !on_demand, "{case}");
        assert!(offers("read_file") && offers("run_command"), "{case}");
        assert_eq!(
            system.contains("Tools that are not in your tool list are used in two steps"),
            on_demand,
            "{case}"
        );
    }
}

#[tokio::test]
async fn the_prompt_and_the_tool_name_the_shell_of_this_system() {
    let (tools, system) = first_call(false, None, HarnessMode::Off).await;
    let run_command = tools
        .iter()
        .find(|tool| tool.name == "run_command")
        .unwrap();
    assert!(
        system.contains(CommandShell::HOST.prompt_sentence()),
        "{system}"
    );
    let shell = if cfg!(windows) { "cmd.exe" } else { "sh -c" };
    assert!(
        run_command.description.contains(shell),
        "{}",
        run_command.description
    );
    assert!(system.contains("Find files with glob and search their text with grep"));
}

/// A session on a local model with a context of `window` tokens and the bundled Doctrine.
fn doctrine_session(
    dir: &std::path::Path,
    window: u64,
    workflow_core: HarnessMode,
) -> (Session, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    let doctrine =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
    let index = ContextIndex::new(vec![Pack::load(&doctrine).unwrap()], dir);
    let mut config = config(
        dir,
        Arc::clone(&recorder) as Arc<dyn ChatClient>,
        model(true, None),
        HarnessMode::Auto,
    );
    config.local = Some(Arc::new(Runtime(Some(window))));
    config.context = Some(Arc::new(index));
    config.harness.workflow_core = workflow_core;
    (Session::spawn(config).unwrap(), recorder)
}

/// What the model read for `request` on two turns, each with its manifest.
async fn two_manifests_for(window: u64, workflow_core: HarnessMode, request: &str) -> [String; 2] {
    let dir = tempfile::tempdir().unwrap();
    let (session, recorder) = doctrine_session(dir.path(), window, workflow_core);
    turn(&session, request).await;
    turn(&session, request).await;
    let asked = recorder.asked.lock().unwrap();
    [asked[0].clone(), asked[1].clone()]
}

async fn two_manifests(window: u64, workflow_core: HarnessMode) -> [String; 2] {
    let request = "Fix the failing tests, review the code changes and commit them in Git";
    two_manifests_for(window, workflow_core, request).await
}

/// The references a manifest requires.
fn required(manifest: &str) -> Vec<&str> {
    manifest
        .lines()
        .filter(|line| line.contains(" (required: "))
        .collect()
}

#[tokio::test]
async fn a_small_context_requires_only_the_core_rules_and_names_the_rest_once() {
    let default = HarnessSettings::default().workflow_core;
    assert_eq!(default, HarnessMode::Auto);
    let [first, second] = two_manifests(43_008, default).await;
    for manifest in [&first, &second] {
        let required = required(manifest);
        assert!(!required.is_empty(), "{manifest}");
        for line in required {
            assert!(line.contains("(required: core: "), "{line}");
        }
        // What matches the task's words is offered by name.
        assert!(manifest.contains("(suggested: matches: "), "{manifest}");
    }
    let head = imperium_workflow::CATALOGUE_HEAD;
    assert!(first.contains(head) && !second.contains(head), "{second}");

    // A window under four times the core still requires all of it.
    let [small, _] = two_manifests(12_000, default).await;
    assert_eq!(required(&small), required(&first));

    // The user's text cannot stand for the list: only what the session was given counts.
    let quote = format!("What does this line mean?\n{head}");
    let [quoted, again] = two_manifests_for(43_008, default, &quote).await;
    assert_eq!(quoted.matches(head).count(), 2, "{quoted}");
    // In a second turn only the quote is left: the list is still the one given before.
    assert_eq!(again.matches(head).count(), 1, "{again}");

    // A large context, or the user's `off`, gets the full files as before; `on` gets the core.
    for (window, mode, core) in [
        (131_072, default, false),
        (43_008, HarnessMode::Off, false),
        (131_072, HarnessMode::On, true),
    ] {
        let [manifest, _] = two_manifests(window, mode).await;
        assert_eq!(manifest.contains("(required: core: "), core, "{manifest}");
        assert_eq!(manifest.contains(head), core, "{manifest}");
        assert_eq!(
            manifest.contains("AGENTS.md (required: entry index"),
            !core,
            "{manifest}"
        );
    }
}

#[tokio::test]
async fn a_window_too_small_for_the_core_starts_no_turn_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (session, recorder) = doctrine_session(dir.path(), 8_000, HarnessMode::Auto);
    let mut events = session.subscribe();
    session.send("Fix the failing tests".into()).unwrap();
    let message = loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::TurnFailed { message, .. } => break message,
            SessionEvent::TurnCompleted { .. } => panic!("the turn ran without the rules"),
            _ => {}
        }
    };
    assert!(
        message.contains("too small for the workflow's safety rules"),
        "{message}"
    );
    assert!(recorder.seen.lock().unwrap().is_empty(), "nothing was sent");
}
