//! The permission rules and the permission mode decide every call of the agent's own tools
//! (subagents, sessions, memory, `run_script` and the rest) when it runs: a rule or a mode changed
//! during a turn holds for the next call, on the native loop, in a Ratio program and in a script.
//! A tool of a server (`mcp__srv__flip`) makes the change, so it falls between two calls.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    PermissionMode, PermissionRule, RuleAction, ToolCheck, ToolContext, ToolFuture, ToolGroup,
    ToolProvider, ToolSpec,
};
use imperium_config::{HarnessMode, HarnessSettings, MemorySettings, MemoryWrite, WritePolicy};
use imperium_engine::ratio::{
    AuthoredConfig, Harness, HarnessTurn, HarnessWatch, Keys, MemoryJournal, Program, compile,
};
use imperium_engine::requests::{book_path, read, record};
use imperium_engine::{
    LaunchFuture, LoopGuardConfig, Session, SessionConfig, SessionLauncher, SessionMemory,
    SessionOptions,
};
use imperium_memory::Store;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_script::{Call, FakeAnswer, FakeRunner, FakeStep, MontyObject, ScriptRunner};
use imperium_tools::Workspace;
use imperium_workflow::{ContextIndex, Pack};
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::{Value, json};

/// The agent's own tools that read, wait, ask or keep its notes: an ask rule asks about them in
/// every mode, plan mode too.
const READS: [&str; 15] = [
    "update_plan",
    "update_state",
    "begin_task",
    "end_task",
    "done_with",
    "await_tasks",
    "list_agents",
    "list_knowledge_agents",
    "ask_user",
    "request_clarification",
    "load_skill",
    "context_load",
    "memory_search",
    "memory_read",
    "recall_scope",
];

/// The agent's own tools that change something outside the conversation, or run a program: with an
/// ask rule they are tools that would ask, which plan mode refuses.
const CHANGES: [&str; 16] = [
    "run_script",
    "spawn_agent",
    "run_board",
    "write_harness",
    "run_harness",
    "steer_agent",
    "queue_agent",
    "resume_agent",
    "keep_as_knowledge",
    "ask_agent",
    "delegate_chunks",
    "activate_plugin",
    "start_session",
    "memory_remember",
    "memory_edit",
    "memory_forget",
];

/// The tools only a subagent of one kind of run has, which this session's root agent is never
/// offered: a board run's two, and the report a task owes (which no rule decides: it changes
/// nothing outside the conversation).
const OF_A_RUN: [&str; 3] = ["board_read", "board_post", "submit_report"];

/// The candidate tools, offered only to an agent that can run no command and start no agent, which
/// this session's root agent can. `ratio_authored` checks that the rules decide their calls.
const CANDIDATES: [&str; 5] = [
    "harness_knobs",
    "propose_overlay",
    "propose_tool",
    "propose_patch",
    "candidate_status",
];

/// Offered only in a turn a user client offered it to, which no turn here is. `run_workflow`
/// (tests/run_workflow.rs) covers its offering; no test yet puts a permission rule on its calls.
const OF_AN_OFFERED_TURN: [&str; 1] = ["run_workflow"];

/// Offered only while a request of the user's is there to settle, which the turns here are not,
/// but in `the_rules_decide_request_update`.
const OF_A_REQUEST: [&str; 1] = ["request_update"];

/// The loader tools, offered with `harness.tool_loading` on.
const LOADERS: [&str; 2] = ["tool_search", "call_tool"];

const FLIP: &str = "mcp__srv__flip";
const SEND: &str = "mcp__srv__send";

/// Of the agent's own tools, those offered only where a person reads the turns. A session that can
/// start sessions counts as one nobody reads, so none offers these and `start_session`.
const ATTENDED: [&str; 2] = ["update_state", "request_clarification"];

/// The native loop and a Ratio program, each in a session that can start sessions and in one that
/// cannot (`Case::ratio`, `Case::launches`).
const RUNS: [(Option<Option<&str>>, bool); 4] = [
    (None, true),
    (None, false),
    (Some(None), true),
    (Some(None), false),
];

/// The agent's own tools in a session that can start sessions (`launches`), or in one that cannot.
fn own_tools(launches: bool) -> impl Iterator<Item = &'static str> {
    READS
        .into_iter()
        .chain(CHANGES)
        .filter(move |tool| match *tool {
            "start_session" => launches,
            tool => !(launches && ATTENDED.contains(&tool)),
        })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `mcp__srv__flip` does.
type Change = Arc<dyn Fn(&SharedRules, &Permissions) + Send + Sync>;

fn no_change() -> Change {
    Arc::new(|_, _| {})
}

fn to_mode(mode: PermissionMode) -> Change {
    Arc::new(move |_, permissions| permissions.set_mode(mode))
}

/// Sets `action` rules, without a pattern, on `tools`.
fn to_rules(action: RuleAction, tools: Vec<&'static str>) -> Change {
    Arc::new(move |rules, _| rules.set(on_each(action, &tools)))
}

fn on_each(action: RuleAction, tools: &[&str]) -> Vec<PermissionRule> {
    tools
        .iter()
        .map(|tool| PermissionRule {
            tool: (*tool).into(),
            pattern: String::new(),
            action,
        })
        .collect()
}

/// A server whose `flip` makes the change and whose `send` counts its runs. Neither asks.
struct Server {
    change: Change,
    rules: SharedRules,
    permissions: Permissions,
    sent: Arc<AtomicUsize>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Server")
    }
}

impl ToolProvider for Server {
    fn group(&self) -> ToolGroup {
        ToolGroup::External
    }

    fn specs(&self) -> Vec<ToolSpec> {
        [FLIP, SEND]
            .map(|name| ToolSpec {
                name: name.into(),
                description: "Act on the server.".into(),
                parameters: json!({"type": "object", "properties": {"to": {"type": "string"}}}),
            })
            .into()
    }

    fn handles(&self, name: &str) -> bool {
        [FLIP, SEND].contains(&name)
    }

    fn server_of(&self, _name: &str) -> Option<String> {
        Some("srv".into())
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "act on the server".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        if name == FLIP {
            (self.change)(&self.rules, &self.permissions);
        } else {
            self.sent.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(async { Ok("acted".to_string()) })
    }
}

#[derive(Debug)]
struct Launcher;

impl SessionLauncher for Launcher {
    fn launch<'a>(&'a self, _brief: &'a str, _model: Option<&'a str>) -> LaunchFuture<'a> {
        Box::pin(async { Ok("started-1".to_string()) })
    }
}

/// A model that makes `calls` one at a time, then answers. Returns the URL and every request.
async fn serve(calls: Vec<(&'static str, Value)>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let n = {
                let mut seen = lock(&seen);
                seen.push(body);
                seen.len() - 1
            };
            let delta = match calls.get(n) {
                Some((name, arguments)) => json!({"tool_calls": [{"index": 0,
                    "id": format!("call-{n}"),
                    "function": {"name": name, "arguments": arguments.to_string()}}]}),
                None => json!({"content": "done"}),
            };
            let chunk = json!({"choices": [{"delta": delta}]});
            async move {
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
    (url, bodies)
}

/// One session and its turn.
struct Case {
    mode: PermissionMode,
    rules: Vec<PermissionRule>,
    change: Change,
    /// The calls, in order: the model's, or the Ratio program's.
    calls: Vec<(&'static str, Value)>,
    /// A Ratio program makes the calls. `Some(Some(..))`: from a child frame with these fields.
    ratio: Option<Option<&'static str>>,
    script: FakeRunner,
    loading: bool,
    memory: WritePolicy,
    answer: PermissionDecision,
    /// Whether the session can start sessions.
    launches: bool,
    /// Whether two requests of an earlier message are open (`r1`, `r2`).
    open_requests: bool,
}

impl Case {
    fn new(mode: PermissionMode, calls: Vec<(&'static str, Value)>) -> Case {
        Case {
            launches: true,
            open_requests: false,
            mode,
            rules: Vec::new(),
            change: no_change(),
            calls,
            ratio: None,
            script: FakeRunner::new(),
            loading: false,
            memory: WritePolicy::Auto,
            // With a comment: a bare No ends the turn, and the next calls matter here.
            answer: PermissionDecision::deny_with("no"),
        }
    }
}

/// What the root agent's turn showed.
#[derive(Debug, Default)]
struct Seen {
    /// The tool and the text of each permission request.
    asked: Vec<(String, String)>,
    started: Vec<String>,
    /// The tool, whether it went well, and its output.
    finished: Vec<(String, bool, String)>,
    reply: String,
    offered: BTreeSet<String>,
    sent: usize,
    wrote: bool,
    /// The state of each of the user's requests after the first turn.
    requests: Vec<String>,
}

impl Seen {
    fn of(&self, tool: &str) -> &(String, bool, String) {
        let mut ends = self.finished.iter().filter(|(name, ..)| name == tool);
        let end = ends
            .next()
            .unwrap_or_else(|| panic!("{tool} did not end: {self:?}"));
        assert!(ends.next().is_none(), "{tool} ended twice: {self:?}");
        end
    }

    fn questions(&self, tool: &str) -> Vec<&str> {
        self.asked
            .iter()
            .filter(|(name, _)| name == tool)
            .map(|(_, question)| question.as_str())
            .collect()
    }
}

/// A Ratio program that makes `calls` in one turn, in a child frame when `frame` gives its fields,
/// and replies with how each ended.
fn program(calls: &[(&'static str, Value)], frame: Option<&str>) -> Program {
    let mut body = String::new();
    let mut said = Vec::new();
    for (n, (tool, arguments)) in calls.iter().enumerate() {
        let fields: Vec<String> = arguments
            .as_object()
            .expect("an object")
            .iter()
            .map(|(k, v)| format!("{k}: {:?}", v.as_str().expect("a text value")))
            .collect();
        body.push_str(&format!(
            r#"  let r{n} = result(|| tools.call_tool("{tool}", json.encode({{ {} }})))
  let said{n} = match r{n} {{
    Ok {{ value }} => "ok {{value.text}}",
    Err {{ error }} => "err {{text.show(error)}}",
  }}
"#,
            fields.join(", ")
        ));
        said.push(format!("{{said{n}}}"));
    }
    let said = said.join("; ");
    let meta = r#"meta { name: "rules_probe", version: "0.1.0", description: "Test probe: tool calls in one turn" }"#;
    let source = match frame {
        None => format!(
            "{meta}\n\n@turn\npub harness turn(turn: Turn) -> Reply\n  with {{ context: main }}\n{{\n{body}  {{ text: \"{said}\", status: ReplyStatus.done }}\n}}\n"
        ),
        Some(frame) => format!(
            "{meta}\n\nharness framed() -> Untrusted<Str>\n  with {{ {frame} }}\n{{\n{body}  \"{said}\"\n}}\n\n@turn\npub harness turn(turn: Turn) -> Reply\n  with {{ context: main }}\n{{\n  {{ text: framed(), status: ReplyStatus.done }}\n}}\n"
        ),
    };
    compile_source(&source)
}

fn compile_source(source: &str) -> Program {
    let mut registry = MemoryRegistry::new();
    let package = PackageId::new(
        Source::User,
        ratio::PackageName::parse("rules_probe").expect("a package name"),
    );
    let file = RelPath::parse("main.ratio").unwrap();
    registry.set_entry(&package, file.clone());
    registry.add_file(&package, file, source.as_bytes().to_vec());
    match compile(&registry, "user:rules_probe") {
        Ok(program) => program,
        Err(e) => panic!("the probe does not compile: {e:?}\n{source}"),
    }
}

/// Keeps the reply of each Ratio turn.
#[derive(Debug, Default)]
struct Watch(Mutex<Vec<String>>);

impl HarnessWatch for Watch {
    fn turn(&self, turn: &HarnessTurn) {
        lock(&self.0).push(match &turn.reply {
            Ok(reply) => reply.text.clone(),
            Err((kind, message)) => format!("raised {kind}: {message}"),
        });
    }
}

fn harness(program: Program, watch: &Arc<Watch>) -> Arc<Harness> {
    Arc::new(Harness {
        program,
        source: "user".into(),
        aliases: [("princeps".to_owned(), None)].into(),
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
        watch: Some(Arc::clone(watch) as Arc<dyn HarnessWatch>),
        keys: Keys::derive(&[7; 32]),
        journal: Arc::new(MemoryJournal::default()),
        tape: None,
        store: Arc::default(),
        limits: ratio::Limits::default(),
    })
}

/// A skill, and a plugin that is not active, so `load_skill` and `activate_plugin` are offered.
fn extensions(config: &Path, project: &Path) -> imperium_extensions::Extensions {
    let skill = config.join("skills/guide");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: guide\ndescription: House rules\n---\nThe rules.\n",
    )
    .unwrap();
    let plugin = config.join("plugins/words");
    std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    std::fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name": "words", "description": "Dictionary tools"}"#,
    )
    .unwrap();
    std::fs::write(
        plugin.join(".mcp.json"),
        r#"{"mcpServers": {"dict": {"type": "http", "url": "http://127.0.0.1:9/mcp"}}}"#,
    )
    .unwrap();
    imperium_extensions::load(&imperium_extensions::Sources {
        config_dir: config.to_path_buf(),
        project_dir: project.to_path_buf(),
        plugin_dirs: Vec::new(),
        user_plugin_dirs: Vec::new(),
        disabled_plugins: Vec::new(),
        hooks: Vec::new(),
        server_timeout: Duration::from_secs(5),
        lazy: true,
        eager: Vec::new(),
        downloaded: Vec::new(),
        allowed: None,
        skill_gate: imperium_extensions::SkillGate::default(),
    })
}

fn canonical(dir: &Path) -> PathBuf {
    PathBuf::from(imperium_tools::plain_path(&dir.canonicalize().unwrap()))
}

/// Runs the case's turn in a session that offers every one of the agent's own tools.
async fn run(mut case: Case) -> Seen {
    let program = case.ratio.map(|frame| program(&case.calls, frame));
    if program.is_some() {
        case.calls.clear();
    }
    run_with(case, program).await
}

fn session_memory(data: &Path, policy: WritePolicy) -> SessionMemory {
    SessionMemory {
        embedder: None,
        store: Store::new(data),
        settings: MemorySettings {
            write: MemoryWrite {
                global: policy,
                ..MemoryWrite::default()
            },
            ..MemorySettings::default()
        },
        environment: None,
    }
}

fn harness_settings(loading: bool) -> HarnessSettings {
    HarnessSettings {
        dereference: HarnessMode::Off,
        hints: HarnessMode::Off,
        state: HarnessMode::On,
        clarify: HarnessMode::On,
        task_scope: HarnessMode::On,
        code_mode: HarnessMode::On,
        peer_board: 1,
        tool_loading: if loading {
            HarnessMode::On
        } else {
            HarnessMode::Off
        },
        ..HarnessSettings::default()
    }
}

async fn observe_turn(session: &Session, open_requests: bool, answer: PermissionDecision) -> Seen {
    let mut events = session.subscribe();
    if open_requests {
        // Only a typed turn offers the user's open requests to the root agent.
        session.send_typed("go".into()).unwrap();
    } else {
        session.send("go".into()).unwrap();
    }
    let mut seen = Seen::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap_or_else(|_| panic!("no event within 30 s: {seen:?}"))
            .unwrap();
        if event.agent_id != ROOT_AGENT {
            continue;
        }
        match event.event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } => {
                seen.asked.push((tool, summary));
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::ToolStarted { tool, .. } => seen.started.push(tool),
            SessionEvent::ToolFinished {
                tool, ok, output, ..
            } => seen.finished.push((tool.unwrap_or_default(), ok, output)),
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => {
                panic!("the turn failed: {message}\n{seen:?}")
            }
            _ => {}
        }
    }
    session.stop();
    seen
}

/// Runs the case's turn, with `program` as the session's harness. The model makes the case's calls.
async fn run_with(case: Case, program: Option<Program>) -> Seen {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let pack = tempfile::tempdir().unwrap();
    std::fs::write(pack.path().join("AGENTS.md"), "Rules.\n").unwrap();
    let root = canonical(project.path());
    let (url, bodies) = serve(case.calls).await;
    let rules = SharedRules::new(case.rules);
    let permissions = Permissions::new(rules.clone(), SharedRules::default()).with_mode(case.mode);
    let workspace = Workspace::new(&root)
        .unwrap()
        .with_permissions(permissions.clone());
    let sent = Arc::new(AtomicUsize::new(0));
    let server = Arc::new(Server {
        change: case.change,
        rules,
        permissions,
        sent: Arc::clone(&sent),
    });
    let watch = Arc::new(Watch::default());
    let book = book_path(&data.path().join("journal.jsonl"));
    if case.open_requests {
        // Two, so the turn's end answers neither by itself.
        let words = ["Tidy up", "Write it down"].map(|words| (words.to_owned(), None));
        record(&book, "an earlier message", words.into()).unwrap();
    }
    let session = Session::spawn_with(
        SessionConfig {
            model: Some(crate::common::openai_model("m", url)),
            tools: vec![server as Arc<dyn ToolProvider>],
            extensions: extensions(config.path(), &root),
            memory: Some(session_memory(data.path(), case.memory)),
            context: Some(Arc::new(ContextIndex::new(
                vec![Pack::load(pack.path()).unwrap()],
                &root,
            ))),
            launcher: case
                .launches
                .then(|| Arc::new(Launcher) as Arc<dyn SessionLauncher>),
            max_steps: 0,
            loop_guard: LoopGuardConfig::off(),
            harness: harness_settings(case.loading),
            ..crate::common::session_config(
                "rules".into(),
                workspace,
                data.path().join("journal.jsonl"),
            )
        },
        SessionOptions {
            ratio_harness: program.map(|program| harness(program, &watch)),
            authored: Some(AuthoredConfig {
                budget: Default::default(),
                limits: ratio::Limits::default(),
                provider_tools: Default::default(),
            }),
            script: Some(Arc::new(case.script) as Arc<dyn ScriptRunner>),
            ..SessionOptions::default()
        },
    )
    .unwrap();
    let mut seen = observe_turn(&session, case.open_requests, case.answer).await;
    seen.reply = lock(&watch.0).concat();
    seen.sent = sent.load(Ordering::SeqCst);
    seen.wrote = root.join("a.txt").exists();
    seen.requests = read(&book).into_iter().map(|r| r.state).collect();
    seen.offered = lock(&bodies)
        .first()
        .and_then(|body| body["tools"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned))
        .collect();
    seen
}

/// The rules decide before a tool reads its arguments, so one set does for all (`run_script`
/// takes a program).
fn arguments() -> Value {
    json!({"code": "pass"})
}

/// A call of each of the agent's own tools, after the server's change.
fn flip_then_each(launches: bool) -> Vec<(&'static str, Value)> {
    std::iter::once((FLIP, json!({"to": "x"})))
        .chain(own_tools(launches).map(|tool| (tool, arguments())))
        .collect()
}

/// Every tool the agent has of its own is in the lists above, which the other tests go through: a
/// tool added to the agent fails here until it is listed, and then there until the rules decide
/// its calls.
#[tokio::test]
async fn every_tool_of_the_agents_own_is_listed_here() {
    for launches in [true, false] {
        let mut case = Case::new(PermissionMode::Default, Vec::new());
        case.launches = launches;
        let seen = run(case).await;
        let mut own = seen.offered;
        for spec in imperium_tools::specs() {
            own.remove(&spec.name);
        }
        own.remove(FLIP);
        own.remove(SEND);
        let expected: BTreeSet<String> = own_tools(launches).map(str::to_owned).collect();
        assert_eq!(own, expected);

        // Also one behind a setting this session does not turn on: every spec the engine defines.
    }
    let listed: BTreeSet<&str> = READS
        .into_iter()
        .chain(CHANGES)
        .chain(LOADERS)
        .chain(OF_A_RUN)
        .chain(CANDIDATES)
        .chain(OF_AN_OFFERED_TURN)
        .chain(OF_A_REQUEST)
        .collect();
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent")];
    let mut defined = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            for line in source.lines().filter(|line| line.contains("-> ToolSpec")) {
                let Some(name) = line
                    .split_once("fn ")
                    .and_then(|(_, rest)| rest.split_once('('))
                    .and_then(|(name, _)| name.strip_suffix("_spec"))
                    // `tool_spec` builds a spec from its definition; it is no tool.
                    .filter(|name| *name != "tool")
                else {
                    continue;
                };
                defined += 1;
                assert!(
                    listed.contains(name),
                    "{name} ({}) is not listed",
                    path.display()
                );
            }
        }
    }
    // The candidate tools are built from the protocol definitions, with no function of their own.
    assert!(
        defined >= listed.len() - CANDIDATES.len(),
        "only {defined} specs were found"
    );
}

/// `request_update` is offered only over an open request, and the rules decide its calls too: a
/// deny rule refuses one, an ask rule asks first, and without either it settles the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rules_decide_request_update() {
    let tool = OF_A_REQUEST[0];
    for rule in [None, Some(RuleAction::Deny), Some(RuleAction::Ask)] {
        let call = json!({"id": "r1", "state": "done", "note": "tidied"});
        let mut case = Case::new(PermissionMode::Default, vec![(tool, call)]);
        case.open_requests = true;
        case.rules = rule.map_or_else(Vec::new, |action| on_each(action, &[tool]));
        let seen = run(case).await;
        assert!(seen.offered.contains(tool), "{rule:?}: {seen:?}");
        let (_, ok, output) = seen.of(tool);
        assert_eq!(*ok, rule.is_none(), "{rule:?}: {output}");
        let asked = usize::from(rule == Some(RuleAction::Ask));
        assert_eq!(seen.questions(tool).len(), asked, "{rule:?}: {seen:?}");
        let first = if rule.is_none() { "done" } else { "new" };
        assert_eq!(seen.requests, [first, "new"], "{rule:?}");
        if rule == Some(RuleAction::Deny) {
            assert!(
                output.contains("A permission rule denies this action"),
                "{output}"
            );
        }
    }
}

/// A deny rule added during a turn refuses the next call of each of the agent's own tools, for the
/// model on the native loop and for a Ratio program.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deny_rule_added_during_a_turn_refuses_the_next_call() {
    for (ratio, launches) in RUNS {
        let mut case = Case::new(PermissionMode::Full, flip_then_each(launches));
        case.launches = launches;
        case.change = to_rules(RuleAction::Deny, own_tools(launches).collect());
        case.ratio = ratio;
        let seen = run(case).await;
        assert!(seen.asked.is_empty(), "{ratio:?}: {seen:?}");
        assert_eq!(seen.started, [FLIP], "{ratio:?}");
        for tool in own_tools(launches) {
            let (_, ok, output) = seen.of(tool);
            assert!(!ok, "{ratio:?}: {tool} ran");
            assert!(
                output.contains("A permission rule denies this action"),
                "{ratio:?}: {tool}: {output}"
            );
        }
    }
}

/// An ask rule asks before each call of the agent's own tools in every mode, with what the call
/// was given, and the user's no refuses it. Plan mode refuses those that change something without
/// asking, as it does every tool that would ask.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ask_rule_asks_before_each_call_in_every_mode() {
    for mode in [
        PermissionMode::Ask,
        PermissionMode::Default,
        PermissionMode::Auto,
        PermissionMode::AcceptEdits,
        PermissionMode::Full,
        PermissionMode::Plan,
    ] {
        for (ratio, launches) in RUNS {
            let mut case = Case::new(mode, flip_then_each(launches));
            case.launches = launches;
            case.change = to_rules(RuleAction::Ask, own_tools(launches).collect());
            case.ratio = ratio;
            let seen = run(case).await;
            assert_eq!(seen.started, [FLIP], "{mode:?}, {ratio:?}");
            for tool in own_tools(launches) {
                let what = format!("{mode:?}, {ratio:?}, {tool}");
                let questions = seen.questions(tool);
                let (_, ok, output) = seen.of(tool);
                assert!(!ok, "{what}: it ran");
                if mode == PermissionMode::Plan && CHANGES.contains(&tool) {
                    assert!(questions.is_empty(), "{what}: {questions:?}");
                    assert!(output.contains("plan mode"), "{what}: {output}");
                } else {
                    assert_eq!(questions.len(), 1, "{what}: {questions:?}");
                    assert!(
                        questions[0]
                            .replace(' ', "")
                            .contains(&arguments().to_string()),
                        "{what}: {questions:?}"
                    );
                    assert!(output.contains("denied"), "{what}: {output}");
                }
            }
        }
    }
}

/// The loader tools meet the rules on their own names, and the call that `call_tool` stands for
/// does not run.
#[tokio::test]
async fn the_rules_decide_the_loader_tools() {
    let inner = json!({"name": "update_plan", "arguments": {"goal": "g", "steps": []}});
    for (action, asked) in [(RuleAction::Deny, 0), (RuleAction::Ask, 1)] {
        let calls = vec![
            ("tool_search", json!({"names": ["update_plan"]})),
            ("call_tool", inner.clone()),
        ];
        let mut case = Case::new(PermissionMode::Full, calls);
        case.loading = true;
        case.rules = on_each(action, &LOADERS);
        let seen = run(case).await;
        assert!(seen.started.is_empty(), "{action:?}: {seen:?}");
        for tool in LOADERS {
            assert!(!seen.of(tool).1, "{action:?}: {seen:?}");
            assert_eq!(seen.questions(tool).len(), asked, "{action:?}: {seen:?}");
        }
    }
}

/// A memory's own policy asks before it is saved. With an ask rule on the tool too the user is
/// asked once, and their yes saves it.
#[tokio::test]
async fn an_allowed_call_runs_after_one_question() {
    let memory = json!({"name": "tabs", "description": "Tabs or spaces", "type": "user",
        "scope": "global", "body": "Spaces."});
    let mut case = Case::new(PermissionMode::Default, vec![("memory_remember", memory)]);
    case.memory = WritePolicy::Ask;
    case.rules = on_each(RuleAction::Ask, &["memory_remember"]);
    case.answer = PermissionDecision::Allow;
    let seen = run(case).await;
    let questions = seen.questions("memory_remember");
    assert_eq!(questions.len(), 1, "{seen:?}");
    assert!(questions[0].contains("Spaces."), "{questions:?}");
    assert!(seen.of("memory_remember").1, "{seen:?}");
}

/// A rule added while a script runs decides the script's next call: a deny rule refuses it, an ask
/// rule asks first.
#[tokio::test]
async fn a_rule_added_while_a_script_runs_decides_its_next_call() {
    let call = |function: &str, name: &str, value: &str| {
        FakeStep::Call(Call {
            function: function.into(),
            args: Vec::new(),
            kwargs: vec![(MontyObject::string(name), MontyObject::string(value))],
        })
    };
    for (action, asked) in [(RuleAction::Deny, 0), (RuleAction::Ask, 1)] {
        let runner = FakeRunner::new().script(vec![
            FakeStep::NameLookup("memory_search".into()),
            FakeStep::NameLookup(FLIP.into()),
            call("memory_search", "query", "tabs"),
            call(FLIP, "to", "x"),
            call("memory_search", "query", "spaces"),
        ]);
        let mut case = Case::new(PermissionMode::Full, vec![("run_script", arguments())]);
        case.script = runner.clone();
        case.change = to_rules(action, vec!["memory_search"]);
        let seen = run(case).await;
        assert_eq!(
            seen.started,
            ["run_script", "memory_search", FLIP],
            "{action:?}: {seen:?}"
        );
        let questions = seen.questions("memory_search");
        assert_eq!(questions.len(), asked, "{action:?}: {questions:?}");
        assert!(
            questions.iter().all(|q| q.starts_with("From a program: ")),
            "{questions:?}"
        );
        let answers = runner.answers();
        assert!(
            matches!(answers.last(), Some(FakeAnswer::Error(_))),
            "{action:?}: {answers:?}"
        );
    }
}

/// A mode the user sets between two calls of one Ratio turn decides the next one: full mode runs
/// a write and a server's tool without asking, plan mode refuses the write.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mode_changed_during_a_ratio_turn_decides_the_next_call() {
    let calls = || {
        vec![
            (FLIP, json!({"to": "x"})),
            ("write_file", json!({"path": "a.txt", "content": "x"})),
            (SEND, json!({"to": "x"})),
        ]
    };
    // In a frame that sets no mode of its own, or a wider one, as in the turn's own.
    for frame in [
        None,
        Some(r#"title: "inner""#),
        Some("permissions: { mode: full }"),
    ] {
        let mut case = Case::new(PermissionMode::Default, calls());
        case.change = to_mode(PermissionMode::Full);
        case.ratio = Some(frame);
        let seen = run(case).await;
        assert!(seen.asked.is_empty(), "{frame:?}: {seen:?}");
        assert!(seen.wrote, "{frame:?}: {seen:?}");
        assert_eq!(seen.sent, 1, "{frame:?}: {seen:?}");

        let mut case = Case::new(PermissionMode::Default, calls());
        case.change = to_mode(PermissionMode::Plan);
        case.ratio = Some(frame);
        let seen = run(case).await;
        assert!(seen.asked.is_empty(), "{frame:?}: {seen:?}");
        assert!(!seen.wrote, "{frame:?}: {seen:?}");
        let (_, _, output) = seen.of("write_file");
        assert!(
            output.contains("The session is in plan mode"),
            "{frame:?}: {output}"
        );
    }
}

/// A mode the program itself set for a frame holds when the user widens the session's, also one
/// equal to the mode the session had when the turn began.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_programs_own_mode_holds_when_the_session_is_widened() {
    for (mode, frame, asked) in [
        (PermissionMode::Default, "permissions: { mode: default }", 1),
        (PermissionMode::Plan, "permissions: { mode: plan }", 0),
    ] {
        let calls = vec![
            (FLIP, json!({"to": "x"})),
            ("write_file", json!({"path": "a.txt", "content": "x"})),
            (SEND, json!({"to": "x"})),
        ];
        let mut case = Case::new(mode, calls);
        case.change = to_mode(PermissionMode::Full);
        case.ratio = Some(Some(frame));
        let seen = run(case).await;
        assert!(seen.of(FLIP).1, "{mode:?}: {seen:?}");
        assert_eq!(
            seen.questions("write_file").len(),
            asked,
            "{mode:?}: {seen:?}"
        );
        assert!(!seen.of("write_file").1, "{mode:?}: {seen:?}");
        assert!(!seen.wrote, "{mode:?}: {seen:?}");
        // What a server does cannot be checked against the frame's mode.
        assert!(seen.of(SEND).2.contains("frame"), "{mode:?}: {seen:?}");
        assert_eq!(seen.sent, 0, "{mode:?}: {seen:?}");
    }
}

/// A script that has the user change the mode, then writes `a.txt`.
fn flip_then_write() -> FakeRunner {
    let call = |function: &str, arguments: &[(&str, &str)]| {
        FakeStep::Call(Call {
            function: function.into(),
            args: Vec::new(),
            kwargs: arguments
                .iter()
                .map(|(name, value)| (MontyObject::string(*name), MontyObject::string(*value)))
                .collect(),
        })
    };
    FakeRunner::new().script(vec![
        FakeStep::NameLookup(FLIP.into()),
        FakeStep::NameLookup("write_file".into()),
        call(FLIP, &[("to", "x")]),
        call("write_file", &[("path", "a.txt"), ("content", "x")]),
    ])
}

/// The modes a session and a frame of its program share in the tests below.
const SHARED_MODES: [(PermissionMode, &str); 2] = [
    (PermissionMode::Default, "permissions: { mode: default }"),
    (PermissionMode::Plan, "permissions: { mode: plan }"),
];

/// A script's calls do not pass through the frame that started it, so a frame with a mode of its
/// own starts none, also while the session is in that same mode: the user may widen the session
/// while the script runs, and its next write would then run without a question.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_programs_own_mode_holds_for_a_scripts_calls() {
    for (mode, frame) in SHARED_MODES {
        let case = |frame| {
            let mut case = Case::new(mode, vec![("run_script", arguments())]);
            case.change = to_mode(PermissionMode::Full);
            case.script = flip_then_write();
            case.ratio = Some(frame);
            case
        };
        let seen = run(case(Some(frame))).await;
        assert!(!seen.wrote, "{mode:?}: {seen:?}");
        assert!(seen.started.is_empty(), "{mode:?}: {seen:?}");
        assert!(seen.asked.is_empty(), "{mode:?}: {seen:?}");
        let (_, ok, output) = seen.of("run_script");
        assert!(!ok && output.contains("frame"), "{mode:?}: {output}");
        // A frame that sets no mode follows the session's: the same script writes.
        let seen = run(case(Some(r#"title: "inner""#))).await;
        assert!(seen.wrote, "{mode:?}: {seen:?}");
    }
}

/// The same for every tool that starts something with calls of its own (saving a memory and storing
/// a harness start nothing).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_with_a_mode_of_its_own_refuses_the_tools_that_run_other_tools() {
    let tools = CHANGES
        .into_iter()
        .filter(|tool| !tool.starts_with("memory_") && *tool != "write_harness");
    for (mode, frame) in SHARED_MODES {
        let calls = tools.clone().map(|tool| (tool, arguments())).collect();
        let mut case = Case::new(mode, calls);
        case.ratio = Some(Some(frame));
        let seen = run(case).await;
        assert!(seen.started.is_empty(), "{mode:?}: {seen:?}");
        assert!(seen.asked.is_empty(), "{mode:?}: {seen:?}");
        for tool in tools.clone() {
            let (_, ok, output) = seen.of(tool);
            assert!(
                !ok && output.contains("the harness's frame"),
                "{mode:?}, {tool}: {output}"
            );
        }
    }
}

/// A program that runs the model's calls in a child frame with `frame`'s fields.
fn model_loop(frame: &str) -> Program {
    let source = r#"meta { name: "rules_probe", version: "0.1.0", description: "Test probe: the model's calls in a frame" }

harness framed(turn: Turn) -> Reply
  with { context: fork, FRAME }
{
  let conv = context.current()
  var steps = 0
  loop {
    if steps >= 8 {
      break { text: "step limit", status: ReplyStatus.step_limit }
    }
    let reply = model.chat(conv)
    steps += 1
    if list.is_empty(reply.tool_calls) {
      break { text: "{reply.text}", status: ReplyStatus.done }
    }
    tools.dispatch_all(conv, reply.tool_calls)
  }
}

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  context.append_turn(context.main(), turn)
  framed(turn)
}
"#;
    compile_source(&source.replace("FRAME", frame))
}

/// `call_tool` counts as the call it stands for: a script is refused through it too, and a single
/// call, which is judged at once, is left to the session's mode until the user widens that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_programs_own_mode_holds_through_call_tool() {
    for (mode, frame) in SHARED_MODES {
        let wrapped = |name: &str, arguments: Value| {
            ("call_tool", json!({"name": name, "arguments": arguments}))
        };
        let calls = vec![
            wrapped("run_script", arguments()),
            wrapped(FLIP, json!({"to": "x"})),
            wrapped("write_file", json!({"path": "a.txt", "content": "x"})),
        ];
        let mut case = Case::new(mode, calls);
        case.loading = true;
        case.change = to_mode(PermissionMode::Full);
        case.script = flip_then_write();
        let seen = run_with(case, Some(model_loop(frame))).await;
        assert_eq!(seen.started, [FLIP], "{mode:?}: {seen:?}");
        let ended: Vec<(&str, bool)> = seen
            .finished
            .iter()
            .map(|(tool, ok, _)| (tool.as_str(), *ok))
            .collect();
        assert_eq!(
            ended,
            [("call_tool", false), (FLIP, true), ("call_tool", false)],
            "{mode:?}: {seen:?}"
        );
        assert!(!seen.wrote, "{mode:?}: {seen:?}");
    }
}

/// `session.info` answers the session's mode as it is at the time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_info_answers_the_mode_as_it_is_now() {
    let source = format!(
        r#"meta {{ name: "rules_probe", version: "0.1.0", description: "Test probe: the session's mode" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  let before = text.show(session.info().mode)
  let r = result(|| tools.call_tool("{FLIP}", json.encode({{ to: "x" }})))
  let flipped = match r {{
    Ok {{ value }} => "ok {{value.text}}",
    Err {{ error }} => "err {{text.show(error)}}",
  }}
  let after = text.show(session.info().mode)
  {{ text: "before {{before}}, flipped {{flipped}}, after {{after}}", status: ReplyStatus.done }}
}}
"#
    );
    let mut case = Case::new(PermissionMode::Plan, Vec::new());
    case.change = to_mode(PermissionMode::AcceptEdits);
    let seen = run_with(case, Some(compile_source(&source))).await;
    let (before, after) = seen
        .reply
        .split_once(" after ")
        .unwrap_or_else(|| panic!("the reply: {seen:?}"));
    assert!(before.contains("plan"), "{seen:?}");
    assert!(after.contains("accept_edits"), "{seen:?}");
}

/// A move is held by the rules for reading and editing its source, for writing its destination
/// and by those that name it; plan mode refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_is_held_by_the_rules_of_both_its_paths() {
    // The source need not exist: a rule refuses before the files are looked at.
    let call = (
        "move_file",
        json!({"source": "kept.txt", "destination": "out.txt"}),
    );
    for (tool, pattern) in [
        ("read_file", "kept.txt"),
        ("edit_file", "kept.txt"),
        ("write_file", "out.txt"),
        ("move_file", "kept.txt"),
    ] {
        let mut case = Case::new(PermissionMode::Full, vec![call.clone()]);
        case.rules = vec![PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action: RuleAction::Deny,
        }];
        let seen = run(case).await;
        let (_, ok, output) = seen.of("move_file");
        assert!(
            !ok && output.contains("A permission rule denies this action"),
            "{tool}: {output}"
        );
    }
    let seen = run(Case::new(PermissionMode::Plan, vec![call])).await;
    assert!(!seen.of("move_file").1, "{seen:?}");
}
