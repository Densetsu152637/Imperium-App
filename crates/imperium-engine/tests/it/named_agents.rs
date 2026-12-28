//! Named agents (agent files): `spawn_agent` can run a task as an agent a file defines. The file
//! gives it instructions, may narrow its tools to those the delegator also has, and may choose
//! its model; it never widens a tool list and never grants a permission.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_api::{
    AcquireFuture, Availability, LocalLease, LocalModels, PermissionMode, PermissionRule,
    RuleAction, ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec,
};
use imperium_engine::{CatalogModel, ResolvedModel, Session, SessionConfig};
use imperium_extensions::Sources;
use imperium_models::Endpoint;
use imperium_policy::permissions::{Permissions, SharedRules};
use imperium_policy::{AgentProfile, ProfileRules};
use imperium_protocol::session::{PermissionDecision, ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use serde_json::{Value, json};

type Step = Option<(&'static str, Value)>;

/// A built-in integration (standing in for the web tools): fetches without asking.
#[derive(Debug)]
struct Fetcher;

impl ToolProvider for Fetcher {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "web_fetch".into(),
            description: "Fetch a page.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "web_fetch"
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: "fetch a page".into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async { Ok("fetched".to_string()) })
    }
}

/// What one model request carried.
#[derive(Debug, Clone)]
struct Seen {
    subagent: bool,
    system: String,
    tools: Vec<String>,
}

impl Seen {
    fn offers(&self, tool: &str) -> bool {
        self.tools.iter().any(|name| name == tool)
    }
}

/// A model that answers the root's requests with the next of `root` and a subagent's with the
/// next of `sub` (a tool call, or `None` for a final answer), recording what each carried.
async fn model(root: Vec<Step>, sub: Vec<Step>, seen: Arc<Mutex<Vec<Seen>>>) -> String {
    let root_step = Arc::new(AtomicUsize::new(0));
    let sub_step = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let (root_step, sub_step) = (Arc::clone(&root_step), Arc::clone(&sub_step));
            let seen = Arc::clone(&seen);
            let (root, sub) = (root.clone(), sub.clone());
            async move {
                let system = body["messages"][0]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let subagent = system.contains("Imperium subagent");
                seen.lock().unwrap().push(Seen {
                    subagent,
                    system,
                    tools: body["tools"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                        .collect(),
                });
                let (script, counter) = if subagent {
                    (&sub, &sub_step)
                } else {
                    (&root, &root_step)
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
    crate::common::serve_chat(app).await
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

struct Setup {
    project: tempfile::TempDir,
    session: Session,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// A hosted model of the session's endpoint, for a switch to it.
    hosted: ResolvedModel,
}

/// A session in a new project folder whose user config holds `agents` (file name, text), with
/// a built-in `web_fetch`, in full mode except for what `rules` deny and `initial` hides.
async fn start(
    root: Vec<Step>,
    sub: Vec<Step>,
    agents: &[(&str, &str)],
    rules: Vec<PermissionRule>,
    initial: ProfileRules,
) -> Setup {
    start_with_catalog(root, sub, agents, rules, initial, &[]).await
}

/// A hosted model-table row: id (its spec is `<id>:model`), tier and tags.
type Row<'a> = (&'a str, imperium_config::Tier, &'a str);

/// [`start`] with hosted model-table rows beside the session's model.
async fn start_with_catalog(
    root: Vec<Step>,
    sub: Vec<Step>,
    agents: &[(&str, &str)],
    rules: Vec<PermissionRule>,
    initial: ProfileRules,
    rows: &[Row<'_>],
) -> Setup {
    start_routed(
        root,
        sub,
        agents,
        rules,
        initial,
        rows,
        imperium_config::RoutingSettings::default(),
    )
    .await
}

/// A local runtime with one model, `qwen`, in the state given.
#[derive(Debug, Clone, Copy)]
struct Qwen {
    installed: bool,
    availability: Availability,
    problem: Option<&'static str>,
    /// The session's own model is `qwen`, and it can be served.
    session: bool,
}

/// A runtime that serves every model at the fake endpoint.
#[derive(Debug)]
struct Served(String);

impl LocalModels for Served {
    fn availability(&self, _model: &str) -> Availability {
        Availability::Loaded
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async move { Ok(LocalLease::new(self.0.clone(), Some(0), None, ())) })
    }
}

impl LocalModels for Qwen {
    fn availability(&self, _model: &str) -> Availability {
        self.availability
    }

    fn has_model(&self, _model: &str) -> bool {
        self.installed
    }

    fn problem(&self, _model: &str) -> Option<String> {
        self.problem.map(str::to_string)
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> AcquireFuture<'a> {
        Box::pin(async { Err("not used".to_string()) })
    }
}

/// [`start_with_catalog`] with these routing settings (user rules).
async fn start_routed(
    root: Vec<Step>,
    sub: Vec<Step>,
    agents: &[(&str, &str)],
    rules: Vec<PermissionRule>,
    initial: ProfileRules,
    rows: &[Row<'_>],
    routing: imperium_config::RoutingSettings,
) -> Setup {
    start_local(root, sub, agents, rules, initial, rows, routing, None, None).await
}

/// [`start_routed`] with a local runtime, whose model `qwen` has a row too.
#[allow(clippy::too_many_arguments)]
async fn start_local(
    root: Vec<Step>,
    sub: Vec<Step>,
    agents: &[(&str, &str)],
    rules: Vec<PermissionRule>,
    initial: ProfileRules,
    rows: &[Row<'_>],
    routing: imperium_config::RoutingSettings,
    local: Option<Qwen>,
    launcher: Option<Arc<dyn imperium_engine::SessionLauncher>>,
) -> Setup {
    let config = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    for (name, text) in agents {
        write(&config.path().join("agents").join(name), text);
    }
    write(&project.path().join("note.txt"), "a note");
    std::fs::create_dir(project.path().join("keep")).unwrap();
    write(&project.path().join("keep/file.txt"), "x");
    let extensions = imperium_extensions::load(&Sources {
        config_dir: config.path().to_path_buf(),
        project_dir: project.path().to_path_buf(),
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
    });
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = model(root, sub, Arc::clone(&seen)).await;
    let permissions = Permissions::new(SharedRules::new(rules), SharedRules::default());
    let workspace = Workspace::new(project.path())
        .unwrap()
        .with_permissions(permissions)
        .with_profile(AgentProfile::new(initial));
    workspace.permissions().set_mode(PermissionMode::Full);
    let resolved = |spec: &str| ResolvedModel {
        spec: spec.into(),
        endpoint: Endpoint {
            base_url: url.clone(),
            api_key: None,
        },
        model: "model".into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    };
    let mut catalog: Vec<CatalogModel> = rows
        .iter()
        .map(|(id, tier, tags)| CatalogModel {
            id: (*id).into(),
            model: resolved(&format!("{id}:model")),
            tier: *tier,
            location: imperium_config::Location::Cloud,
            tags: tags
                .split(',')
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect(),
            named_only: false,
            cpu_lane: false,
        })
        .collect();
    if local.is_some() {
        let mut model = resolved("llamacpp:qwen");
        model.model = "qwen".into();
        model.local = true;
        catalog.push(CatalogModel {
            id: "qwen".into(),
            model,
            tier: imperium_config::Tier::Standard,
            location: imperium_config::Location::Local,
            tags: Vec::new(),
            named_only: false,
            cpu_lane: false,
        });
    }
    let own = local.filter(|qwen| qwen.session);
    let session_model = own.map_or_else(
        || resolved("fake:model"),
        |_| {
            let mut model = resolved("llamacpp:qwen");
            model.model = "qwen".into();
            model.local = true;
            model
        },
    );
    let runtime = local.map(|qwen| match own {
        Some(_) => Arc::new(Served(url.clone())) as Arc<dyn LocalModels>,
        None => Arc::new(qwen) as Arc<dyn LocalModels>,
    });
    let hosted = resolved("fake:model");
    let session = Session::spawn(SessionConfig {
        model: Some(session_model),
        catalog,
        routing,
        local: runtime,
        tools: vec![Arc::new(Fetcher)],
        extensions,
        launcher,
        max_steps: 20,
        ..crate::common::session_config(
            "named".into(),
            workspace,
            project.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    Setup {
        project,
        session,
        seen,
        hosted,
    }
}

/// What a turn did.
#[derive(Debug, Default)]
struct Outcome {
    /// The root's tool results, as (ok, output).
    root: Vec<(bool, String)>,
    /// The subagents' tool results, as (ok, output).
    sub: Vec<(bool, String)>,
    /// The tools that asked for permission, and what they asked to run.
    asked: Vec<String>,
    notices: Vec<String>,
    /// The models the subagents were started on.
    started_on: Vec<String>,
}

/// Sends `text` and runs the turn to its end, answering every permission request with `answer`.
async fn turn(session: &Session, text: &str, answer: PermissionDecision) -> Outcome {
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut outcome = Outcome::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => return outcome,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } => {
                outcome.asked.push(format!("{tool}: {summary}"));
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::Notice { message } => outcome.notices.push(message),
            SessionEvent::TaskSpawned { model, .. } => outcome.started_on.push(model),
            SessionEvent::ToolFinished { ok, output, .. } => {
                if event.agent_id == ROOT_AGENT {
                    outcome.root.push((ok, output));
                } else {
                    outcome.sub.push((ok, output));
                }
            }
            _ => {}
        }
    }
}

fn agent_file(name: &str, description: &str, extra: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n{extra}---\n{body}\n")
}

fn spawn(agent: &str) -> Step {
    Some((
        "spawn_agent",
        json!({"brief": "look at note.txt", "agent": agent}),
    ))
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
async fn the_root_is_told_the_names_and_a_subagent_runs_as_the_named_agent() {
    let file = agent_file(
        "scout",
        "Reads files and reports. Use for lookups.",
        "tools: Read, grep\n",
        "SCOUT RULES: only read.",
    );
    let setup = start(
        vec![spawn("scout"), Some(("await_tasks", json!({}))), None],
        vec![Some(("read_file", json!({"path": "note.txt"}))), None],
        &[("scout.md", &file)],
        Vec::new(),
        ProfileRules::default(),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(
        outcome.root[0].0 && outcome.root[0].1.contains("runs as the agent scout"),
        "{outcome:?}"
    );
    assert!(
        outcome.sub[0].0 && outcome.sub[0].1.contains("a note"),
        "{outcome:?}"
    );

    let seen = setup.seen.lock().unwrap();
    // The root has the name and the first line of the description, and not the file's body.
    let root = seen.iter().find(|request| !request.subagent).unwrap();
    assert!(
        root.system
            .contains("- scout: Reads files and reports. Use for lookups."),
        "{}",
        root.system
    );
    assert!(!root.system.contains("SCOUT RULES"));
    assert!(root.offers("spawn_agent"));
    drop(seen);

    // The subagent has the file's instructions after its own, and the listed tools only
    // (Claude Code's `Read` stands for `read_file`).
    for request in subagent_requests(&setup) {
        assert!(request.system.contains("Imperium subagent"));
        assert!(request.system.contains("SCOUT RULES: only read."));
        let mut tools = request.tools.clone();
        tools.sort();
        assert_eq!(tools, ["grep", "read_file"], "{tools:?}");
    }
}

#[tokio::test]
async fn a_file_cannot_give_a_tool_the_delegator_does_not_have() {
    // `local_files_only` takes web_fetch away from every agent of the session, root included.
    let file = agent_file(
        "fetcher",
        "Fetches pages.",
        "tools: web_fetch, read_file, no_such_tool\n",
        "Fetch.",
    );
    let setup = start(
        vec![spawn("fetcher"), Some(("await_tasks", json!({}))), None],
        vec![Some(("web_fetch", json!({}))), None],
        &[("fetcher.md", &file)],
        Vec::new(),
        ProfileRules {
            local_files_only: true,
            ..ProfileRules::default()
        },
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    let root_tools = setup
        .seen
        .lock()
        .unwrap()
        .iter()
        .find(|request| !request.subagent)
        .unwrap()
        .tools
        .clone();
    assert!(!root_tools.iter().any(|tool| tool == "web_fetch"));
    for request in subagent_requests(&setup) {
        assert_eq!(request.tools, ["read_file"], "{:?}", request.tools);
    }
    // The call from memory of a tool it was never offered is refused.
    assert!(
        !outcome.sub[0].0
            && outcome.sub[0]
                .1
                .contains("not one of the tools of the agent"),
        "{outcome:?}"
    );
    // The user is told what was left out.
    for tool in ["web_fetch", "no_such_tool"] {
        assert!(
            outcome
                .notices
                .iter()
                .any(|notice| notice.contains(tool) && notice.contains("left out")),
            "{tool}: {:?}",
            outcome.notices
        );
    }
}

#[tokio::test]
async fn a_tool_outside_the_files_list_is_refused_when_called() {
    let file = agent_file("reader", "Reads.", "tools: read_file\n", "Read.");
    let setup = start(
        vec![spawn("reader"), Some(("await_tasks", json!({}))), None],
        vec![
            Some(("run_command", json!({"command": "echo hi"}))),
            Some(("write_file", json!({"path": "out.txt", "content": "x"}))),
            None,
        ],
        &[("reader.md", &file)],
        Vec::new(),
        ProfileRules::default(),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Allow).await;
    assert_eq!(outcome.sub.len(), 2, "{outcome:?}");
    for result in &outcome.sub {
        assert!(
            !result.0
                && result
                    .1
                    .contains("not one of the tools of the agent reader"),
            "{result:?}"
        );
    }
    assert!(outcome.asked.is_empty(), "{:?}", outcome.asked);
    assert!(!setup.project.path().join("out.txt").exists());
}

#[tokio::test]
async fn a_named_agent_with_a_tool_still_meets_the_rules_and_the_safety_floor() {
    let file = agent_file("shell", "Runs commands.", "tools: Bash\n", "Run things.");
    let deny = PermissionRule {
        tool: "run_command".into(),
        pattern: "echo".into(),
        action: RuleAction::Deny,
    };
    let setup = start(
        vec![spawn("shell"), Some(("await_tasks", json!({}))), None],
        vec![
            Some(("run_command", json!({"command": "echo hi"}))),
            Some(("run_command", json!({"command": "rm -rf keep"}))),
            None,
        ],
        &[("shell.md", &file)],
        vec![deny],
        ProfileRules::default(),
    )
    .await;
    // Nobody approves what asks.
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    // A deny rule refuses the first call, though the file lists the tool.
    assert!(
        !outcome.sub[0].0 && outcome.sub[0].1.contains("permission rule denies"),
        "{outcome:?}"
    );
    // The floor still asks about the destructive one, even in full mode, and a no is a no.
    assert!(
        outcome.asked.iter().any(|ask| ask.contains("rm -rf keep")),
        "{:?}",
        outcome.asked
    );
    assert!(setup.project.path().join("keep/file.txt").exists());
}

#[tokio::test]
async fn a_name_that_is_not_defined_starts_nothing_and_lists_the_names() {
    let file = agent_file("scout", "Looks.", "", "Look.");
    let setup = start(
        vec![spawn("nobody"), None],
        Vec::new(),
        &[("scout.md", &file)],
        Vec::new(),
        ProfileRules::default(),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(
        !outcome.root[0].0
            && outcome.root[0].1.contains("no named agent \"nobody\"")
            && outcome.root[0].1.contains("scout"),
        "{outcome:?}"
    );
    assert!(subagent_requests(&setup).is_empty());

    let none = start(
        vec![spawn("anyone"), None],
        Vec::new(),
        &[],
        Vec::new(),
        ProfileRules::default(),
    )
    .await;
    let outcome = turn(&none.session, "delegate", PermissionDecision::Deny).await;
    assert!(
        !outcome.root[0].0 && outcome.root[0].1.contains("no agent files are defined"),
        "{outcome:?}"
    );
    // With no agents the root's prompt has no list.
    let seen = none.seen.lock().unwrap();
    assert!(!seen[0].system.contains("Named agents"));
}

#[tokio::test]
async fn a_files_model_that_is_not_available_fails_the_delegation() {
    let missing = agent_file(
        "far",
        "Wants a model.",
        "model: nowhere:no-such-model\n",
        "Far.",
    );
    let inherit = agent_file("near", "Inherits.", "model: inherit\n", "Near.");
    let setup = start(
        vec![
            spawn("far"),
            spawn("near"),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[("far.md", &missing), ("near.md", &inherit)],
        Vec::new(),
        ProfileRules::default(),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    refused(&outcome, 0, &["the agent far", "nowhere:no-such-model"]);
    assert!(outcome.root[1].0, "{outcome:?}");
    assert_eq!(outcome.started_on.len(), 1, "{outcome:?}");
    // `inherit` needs no notice.
    assert!(!outcome.notices.iter().any(|notice| notice.contains("near")));
}

#[tokio::test]
async fn a_resumed_named_agent_is_the_same_agent_with_the_same_tools() {
    let file = agent_file("reader", "Reads.", "tools: read_file\n", "READER RULES.");
    let setup = start(
        vec![
            spawn("reader"),
            Some(("await_tasks", json!({}))),
            Some((
                "resume_agent",
                json!({"agent_id": "t1", "text": "once more"}),
            )),
            Some(("await_tasks", json!({}))),
            None,
        ],
        vec![
            // First turn: a plain answer. Resumed: it tries a tool its file does not list.
            None,
            Some(("run_command", json!({"command": "echo hi"}))),
            None,
        ],
        &[("reader.md", &file)],
        Vec::new(),
        ProfileRules::default(),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Allow).await;
    let requests = subagent_requests(&setup);
    assert_eq!(requests.len(), 3, "{outcome:?}");
    for request in &requests {
        assert!(request.system.contains("READER RULES."));
        assert_eq!(request.tools, ["read_file"], "{:?}", request.tools);
    }
    assert!(
        outcome
            .sub
            .iter()
            .any(|result| !result.0 && result.1.contains("not one of the tools of the agent")),
        "{outcome:?}"
    );
}

fn spawn_with(agent: Option<&str>, location: Option<&str>) -> Step {
    let mut arguments = json!({"brief": "look at note.txt"});
    if let Some(agent) = agent {
        arguments["agent"] = json!(agent);
    }
    if let Some(location) = location {
        arguments["location"] = json!(location);
    }
    Some(("spawn_agent", arguments))
}

#[tokio::test]
async fn a_files_model_never_overrides_the_location_the_task_is_confined_to() {
    let hosted = agent_file("far", "Wants a hosted model.", "model: rowx\n", "Far.");
    let inherit = agent_file("near", "Inherits.", "model: inherit\n", "Near.");
    let setup = start_with_catalog(
        vec![
            spawn_with(Some("far"), Some("local")),
            spawn_with(Some("near"), Some("local")),
            spawn_with(Some("far"), None),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[("far.md", &hosted), ("near.md", &inherit)],
        Vec::new(),
        ProfileRules::default(),
        &[("rowx", Default::default(), "")],
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    // Confined to local: the hosted row is refused, and the hosted session model is neither
    // inherited nor routed to; each says why.
    refused(&outcome, 0, &["rowx", "location"]);
    refused(&outcome, 1, &["fake:model", "confined to local"]);
    // With no confinement the file's model is used.
    assert_eq!(outcome.started_on, ["rowx:model"], "{outcome:?}");
}

#[tokio::test]
async fn an_unavailable_files_model_is_not_replaced_by_a_routed_one() {
    let file = agent_file("far", "Wants a model.", "model: nowhere:gone\n", "Far.");
    let outcome = delegate_pair(
        spawn("far"),
        spawn_with(None, None),
        &[("far.md", &file)],
        &[("rowx", Default::default(), "")],
    )
    .await;
    refused(&outcome, 0, &["nowhere:gone", "rowx"]);
    assert_eq!(outcome.started_on.len(), 1, "{outcome:?}");
}

fn spawn_requiring(agent: &str, extra: Value) -> Step {
    let mut arguments = json!({"brief": "look at note.txt", "agent": agent});
    for (key, value) in extra.as_object().unwrap() {
        arguments[key] = value.clone();
    }
    Some(("spawn_agent", arguments))
}

#[tokio::test]
async fn a_files_model_never_overrides_the_tier_the_task_requires() {
    let file = agent_file("cheap", "Wants a basic model.", "model: rowx\n", "Cheap.");
    let setup = start_with_catalog(
        vec![
            spawn_requiring("cheap", json!({"tier": "strong"})),
            spawn_requiring("cheap", json!({})),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[("cheap.md", &file)],
        Vec::new(),
        ProfileRules::default(),
        &[("rowx", imperium_config::Tier::Basic, "")],
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    // Under a strong tier the basic row is refused; without one it is used.
    refused(&outcome, 0, &["rowx", "tier"]);
    assert_eq!(outcome.started_on, ["rowx:model"], "{outcome:?}");
}

#[tokio::test]
async fn inherit_respects_the_capabilities_the_task_requires() {
    let file = agent_file("same", "Inherits.", "model: inherit\n", "Same.");
    let setup = start_with_catalog(
        vec![
            spawn_requiring("same", json!({"tags": ["vision"]})),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[("same.md", &file)],
        Vec::new(),
        ProfileRules::default(),
        // The session's own model is in the table and reads no images (no `vision` tag).
        &[("fake", imperium_config::Tier::Standard, "")],
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("inherits") && n.contains("capabilities")),
        "{:?}",
        outcome.notices
    );
}

/// Rules written for the default (standard) tier, which a call that sets no tier still meets.
fn standard_rule(
    location: Option<imperium_config::Location>,
    require: Vec<imperium_config::Capability>,
) -> imperium_config::RoutingSettings {
    imperium_config::RoutingSettings {
        rules: vec![imperium_config::RoutingRule {
            when_tier: Some(imperium_config::Tier::Standard),
            location,
            require,
            ..imperium_config::RoutingRule::default()
        }],
        ..imperium_config::RoutingSettings::default()
    }
}

#[tokio::test]
async fn a_rule_for_the_default_tier_confines_a_file_model_when_the_call_sets_no_tier() {
    let hosted = agent_file("far", "Wants a hosted model.", "model: rowx\n", "Far.");
    let inherit = agent_file("near", "Inherits.", "model: inherit\n", "Near.");
    let setup = start_routed(
        vec![
            spawn_requiring("far", json!({})),
            spawn_requiring("near", json!({})),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[("far.md", &hosted), ("near.md", &inherit)],
        Vec::new(),
        ProfileRules::default(),
        // The session's own hosted model is in the table too.
        &[
            ("rowx", Default::default(), ""),
            ("fake", Default::default(), ""),
        ],
        standard_rule(Some(imperium_config::Location::Local), Vec::new()),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
    refused(&outcome, 0, &["rowx", "location"]);
    refused(&outcome, 1, &["fake:model", "confined to local"]);
}

#[tokio::test]
async fn a_rules_required_capabilities_apply_to_a_file_model() {
    let file = agent_file("far", "Wants a model.", "model: rowx\n", "Far.");
    let setup = start_routed(
        vec![
            spawn_requiring("far", json!({})),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[("far.md", &file)],
        Vec::new(),
        ProfileRules::default(),
        // No `vision` tag on the row.
        &[("rowx", Default::default(), "")],
        standard_rule(None, vec![imperium_config::Capability::Vision]),
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
    refused(&outcome, 0, &["rowx", "reads no images"]);
}

/// Runs two delegations (`first`, then `second`) of agents defined by `files` over `rows`.
async fn delegate_pair(
    first: Step,
    second: Step,
    files: &[(&str, &str)],
    rows: &[Row<'_>],
) -> Outcome {
    let setup = start_with_catalog(
        vec![first, second, Some(("await_tasks", json!({}))), None],
        Vec::new(),
        files,
        Vec::new(),
        ProfileRules::default(),
        rows,
    )
    .await;
    turn(&setup.session, "delegate", PermissionDecision::Deny).await
}

#[tokio::test]
async fn a_claude_alias_in_a_file_routes_to_a_tier_on_a_catalog_without_that_name() {
    let haiku = agent_file("quick", "Quick.", "model: haiku\n", "Quick.");
    let outcome = delegate_pair(
        spawn("quick"),
        spawn_with(None, None),
        &[("quick.md", &haiku)],
        &[("small", imperium_config::Tier::Basic, "")],
    )
    .await;
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");

    // Sonnet (any case, or a `claude-` id) asks for the standard tier: the basic row will not do.
    let sonnet = agent_file("steady", "Steady.", "model: Claude-Sonnet-4-5\n", "Steady.");
    let outcome = delegate_pair(
        spawn("steady"),
        spawn("steady"),
        &[("steady.md", &sonnet)],
        &[
            ("small", imperium_config::Tier::Basic, ""),
            ("mid", imperium_config::Tier::Standard, ""),
        ],
    )
    .await;
    assert_eq!(outcome.started_on[0], "mid:model", "{outcome:?}");
    assert_eq!(outcome.started_on[1], "mid:model", "{outcome:?}");
}

#[tokio::test]
async fn a_tier_with_no_model_falls_back_to_normal_routing_with_a_notice() {
    let opus = agent_file("deep", "Deep.", "model: opus\n", "Deep.");
    let outcome = delegate_pair(
        spawn("deep"),
        spawn_with(None, None),
        &[("deep.md", &opus)],
        &[("mid", imperium_config::Tier::Standard, "")],
    )
    .await;
    assert_eq!(outcome.started_on.len(), 2, "{outcome:?}");
    assert_eq!(outcome.started_on[0], outcome.started_on[1], "{outcome:?}");
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("deep") && n.contains("frontier") && n.contains("routed normally")),
        "{:?}",
        outcome.notices
    );
}

#[tokio::test]
async fn an_unknown_file_model_fails_the_delegation() {
    let odd = agent_file("odd", "Odd.", "model: sonnetish\n", "Odd.");
    let outcome = delegate_pair(
        spawn("odd"),
        spawn_with(None, None),
        &[("odd.md", &odd)],
        &[("mid", imperium_config::Tier::Standard, "")],
    )
    .await;
    refused(&outcome, 0, &["sonnetish", "mid"]);
    assert_eq!(outcome.started_on.len(), 1, "{outcome:?}");
}

/// The root's `index`th tool call failed, naming each of `wanted`.
fn refused(outcome: &Outcome, index: usize, wanted: &[&str]) {
    let (ok, told) = &outcome.root[index];
    assert!(!ok, "{outcome:?}");
    for text in wanted.iter().chain(&["Available models"]) {
        assert!(told.contains(text), "{text:?} not in {told:?}");
    }
}

/// Delegates to the local model `qwen` in `state`, by the call or by an agent file, with a
/// hosted model configured: nothing starts, and the root reads why.
async fn assert_local_model_is_not_replaced(state: Qwen, reason: &str) {
    let file = agent_file("near", "Wants a local model.", "model: qwen\n", "Near.");
    let named = Some((
        "spawn_agent",
        json!({"brief": "look at note.txt", "model": "llamacpp:qwen"}),
    ));
    let setup = start_local(
        vec![named, spawn("near"), None],
        Vec::new(),
        &[("near.md", &file)],
        Vec::new(),
        ProfileRules::default(),
        &[("rowx", Default::default(), "")],
        imperium_config::RoutingSettings::default(),
        Some(state),
        None,
    )
    .await;
    let outcome = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
    refused(&outcome, 0, &["llamacpp:qwen", reason, "rowx"]);
    refused(&outcome, 1, &["the agent near", "qwen", reason, "rowx"]);
}

#[tokio::test]
async fn an_uninstalled_local_model_is_not_replaced_by_a_hosted_one() {
    let state = Qwen {
        installed: false,
        availability: Availability::Unavailable,
        problem: None,
        session: false,
    };
    assert_local_model_is_not_replaced(state, "not found in the model folders").await;
}

#[tokio::test]
async fn an_unsupported_local_model_is_not_replaced_by_a_hosted_one() {
    let state = Qwen {
        installed: true,
        availability: Availability::Fits,
        problem: Some("needs a newer llama.cpp"),
        session: false,
    };
    assert_local_model_is_not_replaced(state, "needs a newer llama.cpp").await;
}

#[tokio::test]
async fn a_stopped_local_model_is_not_replaced_by_a_hosted_one() {
    let state = Qwen {
        installed: true,
        availability: Availability::Unavailable,
        problem: None,
        session: false,
    };
    assert_local_model_is_not_replaced(state, "cannot run it now").await;
}

#[tokio::test]
async fn inherit_still_means_the_delegators_model_beside_tier_aliases() {
    let inherit = agent_file("same", "Same.", "model: inherit\n", "Same.");
    let outcome = delegate_pair(
        spawn("same"),
        spawn("same"),
        &[("same.md", &inherit)],
        &[("small", imperium_config::Tier::Basic, "")],
    )
    .await;
    assert_eq!(outcome.started_on[0], "fake:model", "{outcome:?}");
}

#[tokio::test]
async fn a_model_named_in_the_call_overrides_a_files_alias() {
    let sonnet = agent_file("steady", "Steady.", "model: sonnet\n", "Steady.");
    let call = Some((
        "spawn_agent",
        json!({"brief": "look at note.txt", "agent": "steady", "model": "small"}),
    ));
    let outcome = delegate_pair(
        call,
        spawn("steady"),
        &[("steady.md", &sonnet)],
        &[
            ("small", imperium_config::Tier::Basic, ""),
            ("mid", imperium_config::Tier::Standard, ""),
        ],
    )
    .await;
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");
    assert_eq!(outcome.started_on[1], "mid:model", "{outcome:?}");
}

#[tokio::test]
async fn a_full_model_id_in_a_file_still_routes_by_name_when_it_exists() {
    // A row whose id looks like an alias is a model, so it is named, not tiered.
    let file = agent_file("exact", "Exact.", "model: claude-sonnet-x\n", "Exact.");
    let outcome = delegate_pair(
        spawn("exact"),
        spawn("exact"),
        &[("exact.md", &file)],
        &[
            ("claude-sonnet-x", imperium_config::Tier::Basic, ""),
            ("mid", imperium_config::Tier::Standard, ""),
        ],
    )
    .await;
    assert_eq!(
        outcome.started_on[0], "claude-sonnet-x:model",
        "{outcome:?}"
    );
}

#[tokio::test]
async fn a_files_tier_routes_to_that_tier_and_wins_over_its_model() {
    // Catalog order decides ties, and the default route (the standard tier) takes `mid`, so each
    // pick below differs from what no tier at all would give.
    let rows = [
        ("small", imperium_config::Tier::Basic, ""),
        ("mid", imperium_config::Tier::Standard, ""),
        ("top", imperium_config::Tier::Frontier, ""),
    ];
    let plain = agent_file("plain", "Plain.", "", "Plain.");
    let outcome = delegate_pair(
        spawn("plain"),
        spawn("plain"),
        &[("plain.md", &plain)],
        &rows,
    )
    .await;
    assert_eq!(outcome.started_on[0], "mid:model", "{outcome:?}");
    // `tier` alone.
    let alone = agent_file("alone", "Alone.", "tier: economy\n", "Alone.");
    let outcome = delegate_pair(
        spawn("alone"),
        spawn("alone"),
        &[("alone.md", &alone)],
        &rows,
    )
    .await;
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");
    // `tier` and `model`: the tier wins (the model would have named the basic row).
    let both = agent_file("both", "Both.", "tier: Frontier\nmodel: small\n", "Both.");
    let outcome = delegate_pair(spawn("both"), spawn("both"), &[("both.md", &both)], &rows).await;
    assert_eq!(outcome.started_on[0], "top:model", "{outcome:?}");
    // Economy with a model of another tier: still the tier's.
    let cheap = agent_file("cheap", "Cheap.", "tier: economy\nmodel: opus\n", "Cheap.");
    let outcome = delegate_pair(
        spawn("cheap"),
        spawn("cheap"),
        &[("cheap.md", &cheap)],
        &[("small", imperium_config::Tier::Basic, "")],
    )
    .await;
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");
}

#[tokio::test]
async fn a_legacy_claude_id_in_a_file_routes_to_a_tier() {
    let file = agent_file("old", "Old.", "model: claude-3-haiku-20240307\n", "Old.");
    let outcome = delegate_pair(
        spawn("old"),
        spawn("old"),
        &[("old.md", &file)],
        &[
            ("small", imperium_config::Tier::Basic, ""),
            ("mid", imperium_config::Tier::Standard, ""),
        ],
    )
    .await;
    // The default route would take `mid`; the haiku tier takes the first row of at least basic.
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");
}

#[tokio::test]
async fn an_unknown_tier_is_told_and_the_files_model_is_used() {
    let file = agent_file("odd", "Odd.", "tier: gold\nmodel: small\n", "Odd.");
    let outcome = delegate_pair(
        spawn("odd"),
        spawn("odd"),
        &[("odd.md", &file)],
        &[
            ("small", imperium_config::Tier::Basic, ""),
            ("mid", imperium_config::Tier::Standard, ""),
        ],
    )
    .await;
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");
    assert!(
        outcome.notices.iter().any(|n| n.contains("\"gold\"")),
        "{:?}",
        outcome.notices
    );
}

#[tokio::test]
async fn a_model_named_in_the_call_overrides_a_files_tier() {
    let file = agent_file("steady", "Steady.", "tier: frontier\nmodel: sonnet\n", "S.");
    let call = Some((
        "spawn_agent",
        json!({"brief": "look at note.txt", "agent": "steady", "model": "small"}),
    ));
    let outcome = delegate_pair(
        call,
        spawn_with(None, None),
        &[("steady.md", &file)],
        &[("small", imperium_config::Tier::Basic, "")],
    )
    .await;
    assert_eq!(outcome.started_on[0], "small:model", "{outcome:?}");
}

const OWN: Qwen = Qwen {
    installed: true,
    availability: Availability::Loaded,
    problem: None,
    session: true,
};

const STOPPED: Qwen = Qwen {
    installed: true,
    availability: Availability::Unavailable,
    problem: None,
    session: false,
};

fn delegate_call(arguments: Value) -> Step {
    Some(("spawn_agent", arguments))
}

/// One delegation in a session with the local model `qwen` and these hosted rows.
async fn delegated(
    qwen: Qwen,
    arguments: Value,
    rows: &[Row<'_>],
    routing: imperium_config::RoutingSettings,
) -> Outcome {
    let setup = start_local(
        vec![
            delegate_call(arguments),
            Some(("await_tasks", json!({}))),
            None,
        ],
        Vec::new(),
        &[],
        Vec::new(),
        ProfileRules::default(),
        rows,
        routing,
        Some(qwen),
        None,
    )
    .await;
    turn(&setup.session, "delegate", PermissionDecision::Deny).await
}

fn rule(use_models: &[&str]) -> imperium_config::RoutingSettings {
    imperium_config::RoutingSettings {
        rules: vec![imperium_config::RoutingRule {
            use_models: use_models.iter().map(|id| id.to_string()).collect(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

const BIG: &[Row<'_>] = &[("rowx", imperium_config::Tier::Frontier, "")];

#[tokio::test]
async fn a_task_confined_to_local_is_not_run_on_a_hosted_session_model() {
    let outcome = delegated(
        STOPPED,
        json!({"brief": "look", "location": "local"}),
        BIG,
        Default::default(),
    )
    .await;
    refused(
        &outcome,
        0,
        &["confined to local", "hosted, so the task would leave"],
    );
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
}

#[tokio::test]
async fn a_rule_that_uses_only_local_models_keeps_the_task_local() {
    let outcome = delegated(STOPPED, json!({"brief": "look"}), BIG, rule(&["qwen"])).await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
}

#[tokio::test]
async fn a_rules_unavailable_models_are_named_when_it_goes_on_to_a_hosted_one() {
    let outcome = delegated(
        STOPPED,
        json!({"brief": "look"}),
        BIG,
        rule(&["qwen", "rowx"]),
    )
    .await;
    assert_eq!(outcome.started_on, ["rowx:model"], "{outcome:?}");
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("qwen are not available")),
        "{:?}",
        outcome.notices
    );
}

#[tokio::test]
async fn a_knowledge_task_under_a_local_knowledge_model_stays_local() {
    let routing = imperium_config::RoutingSettings {
        knowledge_model: "qwen".into(),
        ..Default::default()
    };
    let outcome = delegated(
        STOPPED,
        json!({"brief": "look", "tags": ["knowledge"]}),
        BIG,
        routing,
    )
    .await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
}

#[tokio::test]
async fn a_local_session_is_refused_rather_than_given_a_hosted_model_that_alone_fits() {
    let outcome = delegated(
        OWN,
        json!({"brief": "look", "tier": "frontier"}),
        BIG,
        Default::default(),
    )
    .await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
    refused(&outcome, 0, &["this session is local"]);
}

#[tokio::test]
async fn an_agent_in_a_local_session_cannot_name_a_hosted_model() {
    let outcome = delegated(
        OWN,
        json!({"brief": "look", "model": "rowx"}),
        BIG,
        Default::default(),
    )
    .await;
    assert!(outcome.started_on.is_empty(), "{outcome:?}");
    refused(&outcome, 0, &["only your user"]);
}

#[tokio::test]
async fn a_users_rule_can_send_a_local_sessions_task_to_a_hosted_model() {
    let outcome = delegated(OWN, json!({"brief": "look"}), BIG, rule(&["rowx"])).await;
    assert_eq!(outcome.started_on, ["rowx:model"], "{outcome:?}");
}

#[tokio::test]
async fn switching_to_a_hosted_model_and_back_opens_and_closes_hosted_delegation() {
    let step = || delegate_call(json!({"brief": "look", "tier": "frontier"}));
    let collect = || Some(("await_tasks", json!({})));
    let setup = start_local(
        vec![step(), None, step(), collect(), None, step(), None],
        Vec::new(),
        &[],
        Vec::new(),
        ProfileRules::default(),
        BIG,
        Default::default(),
        Some(OWN),
        None,
    )
    .await;
    let first = turn(&setup.session, "delegate", PermissionDecision::Deny).await;
    assert!(first.started_on.is_empty(), "{first:?}");
    let own = setup.session.model();
    assert_eq!(own.as_deref(), Some("llamacpp:qwen"));
    setup.session.set_model(setup.hosted.clone()).await.unwrap();
    let second = turn(&setup.session, "again", PermissionDecision::Deny).await;
    assert_eq!(second.started_on, ["rowx:model"], "{second:?}");
    let mut local = setup.hosted.clone();
    local.spec = "llamacpp:qwen".into();
    local.model = "qwen".into();
    local.local = true;
    setup.session.set_model(local).await.unwrap();
    let third = turn(&setup.session, "once more", PermissionDecision::Deny).await;
    assert!(third.started_on.is_empty(), "{third:?}");
}

/// A launcher like a project agent's: on an initiative turn it ignores the model named.
#[derive(Debug, Default)]
struct Launcher {
    ignores: bool,
    /// The starting session's model, as it was passed on.
    passed: Arc<Mutex<Vec<Option<String>>>>,
}

impl imperium_engine::SessionLauncher for Launcher {
    fn launch<'a>(
        &'a self,
        _brief: &'a str,
        _model: Option<&'a str>,
    ) -> imperium_engine::LaunchFuture<'a> {
        Box::pin(async { Ok("s-2".to_string()) })
    }

    fn launch_request<'a>(
        &'a self,
        request: imperium_engine::LaunchRequest<'a>,
    ) -> imperium_engine::LaunchFuture<'a> {
        let own = request.session_model.map(str::to_string);
        self.passed.lock().unwrap().push(own);
        self.launch(request.brief, request.model)
    }

    fn model_choice_ignored(&self) -> bool {
        self.ignores
    }

    fn started_model(&self, _session: &str) -> Option<String> {
        Some("fake:model".to_string())
    }
}

/// One `start_session` naming a hosted model.
async fn start_named_session(launcher: Launcher, qwen: Option<Qwen>) -> Outcome {
    let call = json!({"brief": "look", "model": "rowx"});
    start_session_with(launcher, qwen, call, Default::default()).await
}

/// One `start_session` call.
async fn start_session_with(
    launcher: Launcher,
    qwen: Option<Qwen>,
    arguments: Value,
    routing: imperium_config::RoutingSettings,
) -> Outcome {
    let setup = start_local(
        vec![Some(("start_session", arguments)), None],
        Vec::new(),
        &[],
        Vec::new(),
        ProfileRules::default(),
        BIG,
        routing,
        qwen,
        Some(Arc::new(launcher)),
    )
    .await;
    turn(&setup.session, "start one", PermissionDecision::Allow).await
}

#[tokio::test]
async fn an_initiative_turn_says_that_the_named_model_was_ignored_and_which_runs() {
    let outcome = start_named_session(
        Launcher {
            ignores: true,
            ..Default::default()
        },
        None,
    )
    .await;
    let (ok, told) = &outcome.root[0];
    assert!(ok, "{outcome:?}");
    assert!(
        told.contains("rowx, was ignored") && told.contains("runs on fake:model"),
        "{told}"
    );
}

#[tokio::test]
async fn a_local_session_does_not_start_a_hosted_one_the_agent_names() {
    let outcome = start_named_session(
        Launcher {
            ignores: false,
            ..Default::default()
        },
        Some(OWN),
    )
    .await;
    let (ok, told) = &outcome.root[0];
    assert!(!ok && told.contains("this session is local"), "{outcome:?}");
}

#[tokio::test]
async fn a_session_started_without_a_model_is_given_the_starting_sessions() {
    let launcher = Launcher::default();
    let passed = Arc::clone(&launcher.passed);
    let brief = json!({"brief": "look"});
    let outcome = start_session_with(launcher, Some(OWN), brief, Default::default()).await;
    assert!(outcome.root[0].0, "{outcome:?}");
    assert_eq!(*passed.lock().unwrap(), [Some("llamacpp:qwen".to_string())]);
}

#[tokio::test]
async fn a_cloud_rule_for_another_task_opens_no_hosted_session() {
    let routing = imperium_config::RoutingSettings {
        rules: vec![imperium_config::RoutingRule {
            when_tag: Some("other".into()),
            location: Some(imperium_config::Location::Cloud),
            ..Default::default()
        }],
        ..Default::default()
    };
    let call = json!({"brief": "look", "model": "rowx"});
    let outcome = start_session_with(Launcher::default(), Some(OWN), call, routing).await;
    let (ok, told) = &outcome.root[0];
    assert!(!ok && told.contains("this session is local"), "{outcome:?}");
}

#[tokio::test]
async fn a_hosted_rule_whose_model_is_switched_off_does_not_confine_a_task_to_local() {
    // `gone` has no row: it is switched off or lacks a key.
    let outcome = delegated(STOPPED, json!({"brief": "look"}), BIG, rule(&["gone"])).await;
    assert_eq!(outcome.started_on, ["rowx:model"], "{outcome:?}");
}
