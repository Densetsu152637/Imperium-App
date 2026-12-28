//! Agents manage the app config: `set_model_card`, `install_extension` and
//! `uninstall_extension` change the user's config through the daemon from a session in an
//! unrelated folder; every change is journalled with where installs came from, `config.undo`
//! reverses it, and permission rules deny or ask before a change is made. Sources are local
//! folders and a local git repository; nothing touches the network.

use crate::common::http::sse;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// One tool call per request, in order; then a reply.
async fn fake_model(calls: Vec<(&'static str, Value)>) -> String {
    scripted_model(vec![("", calls)]).await
}

/// A model with one script of tool calls per prompt: a conversation whose first user message
/// contains a script's prompt follows that script (one call per request, then a reply).
async fn scripted_model(scripts: Vec<(&'static str, Vec<(&'static str, Value)>)>) -> String {
    let scripts = Arc::new(scripts);
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let scripts = Arc::clone(&scripts);
        async move {
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let done = messages.iter().filter(|m| m["role"] == "tool").count();
            let prompt = messages
                .iter()
                .find(|m| m["role"] == "user")
                .and_then(|m| m["content"].as_str())
                .unwrap_or_default()
                .to_string();
            let calls = scripts
                .iter()
                .find(|(key, _)| prompt.contains(key))
                .map(|(_, calls)| calls);
            let body = match calls.and_then(|calls| calls.get(done)) {
                Some((name, arguments)) => sse(json!({"choices":[{"delta":{"tool_calls":[{
                    "index": 0, "id": format!("c{done}"),
                    "function": {"name": name, "arguments": arguments.to_string()}
                }]}}]})),
                None => sse(json!({"choices":[{"delta":{"content":"Done."}}]})),
            };
            ([("content-type", "text/event-stream")], body)
        }
    })
    .await
}

/// An MCP server offering `lookup`; counts how often it is initialised (started).
async fn mcp_server(starts: Arc<AtomicUsize>) -> String {
    let app = Router::new().route(
        "/mcp",
        post(move |axum::Json(request): axum::Json<Value>| {
            let starts = Arc::clone(&starts);
            async move {
                let Some(id) = request.get("id").cloned() else {
                    return axum::Json(json!({}));
                };
                let result = match request["method"].as_str() {
                    Some("initialize") => {
                        starts.fetch_add(1, Ordering::SeqCst);
                        json!({"protocolVersion": "2025-06-18", "capabilities": {}})
                    }
                    Some("tools/list") => json!({"tools": [
                        {"name": "lookup", "description": "Look up a word", "inputSchema": {"type": "object"}}]}),
                    _ => json!({"content": [{"type": "text", "text": "lookup ok"}]}),
                };
                axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

fn daemon(home: &Path, base_url: &str, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{base_url}\"\n\
         [[models.catalog]]\nid = \"coder\"\nspec = \"fake:m\"\nlocation = \"cloud\"\n\
         tier = \"standard\"\n[workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    // Written to the user config file, as a real daemon reads it, so saving a card rebuilds the
    // settings from the same layers.
    let paths = imperium_config::Paths::under(home);
    write(&paths.user_config_file(), &config);
    reopen(home)
}

/// A daemon started again on the config folder under `home`, as after a restart.
fn reopen(home: &Path) -> Arc<DaemonState> {
    let paths = imperium_config::Paths::under(home);
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state = DaemonState::new(paths, loaded.settings().unwrap(), None);
    state.remember_config(&loaded);
    state
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    // These tests drive the daemon as the user would: answers, rules, profiles and modes are
    // the user's own calls now, so every caller here stands in for the user's own process.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    rpc(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 10}}),
    )
    .unwrap();
    connection
}

fn rpc(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let Some(Response { outcome, .. }) = handled.response else {
        panic!("no immediate reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

/// Like [`rpc`], for a method whose reply is deferred (it may wait on git or the disk).
async fn rpc_later(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let Response { outcome, .. } = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(30), deferred)
            .await
            .expect("the reply arrives within 30 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

/// `answer` with a comment on a No: a bare one ends the root agent's turn, and these tests look at
/// what the agent does next.
fn going_on(answer: &PermissionDecision) -> PermissionDecision {
    match answer {
        PermissionDecision::Deny => PermissionDecision::deny_with("no"),
        given => given.clone(),
    }
}

/// What a turn did: each tool's (name, ok, output), and the permission requests it made,
/// answered with `answer`.
#[derive(Debug, Default)]
struct Turn {
    tools: Vec<(String, bool, String)>,
    asked: Vec<(String, String)>,
}

async fn run_turn(
    state: &Arc<DaemonState>,
    project: &Path,
    answer: PermissionDecision,
) -> (String, Turn) {
    run_prompt(state, project, answer, "manage the config").await
}

/// A turn in a new session that starts with `prompt`.
async fn run_prompt(
    state: &Arc<DaemonState>,
    project: &Path,
    answer: PermissionDecision,
    prompt: &str,
) -> (String, Turn) {
    let (session, mut events) = state
        .create_session(&project.display().to_string(), None)
        .unwrap();
    session.send(prompt.into()).unwrap();
    let mut turn = Turn::default();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::ToolFinished {
                    ok, output, tool, ..
                } => turn.tools.push((tool.unwrap_or_default(), ok, output)),
                SessionEvent::PermissionRequested {
                    request_id,
                    tool,
                    summary,
                    ..
                } => {
                    turn.asked.push((tool, summary));
                    session.respond(request_id, going_on(&answer)).unwrap();
                }
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 60 s");
    (session.id().to_string(), turn)
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// A local git repository holding a skill; `None` when git is not installed.
fn skill_repo(dir: &Path) -> Option<(String, String)> {
    write(
        &dir.join("SKILL.md"),
        "---\nname: pdf-helper\ndescription: Reads PDF files.\n---\nUse pdftotext.\n",
    );
    git(dir, &["init", "--quiet"])?;
    git(dir, &["add", "."])?;
    git(dir, &["commit", "--quiet", "-m", "skill"])?;
    let head = git(dir, &["rev-parse", "HEAD"])?;
    let path = dir.display().to_string().replace('\\', "/");
    let url = if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    };
    Some((url, head))
}

fn change_ids(connection: &mut Connection) -> Vec<(u64, String)> {
    let listed = rpc(connection, "config.changes", json!({})).unwrap();
    listed["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| {
            (
                change["id"].as_u64().unwrap(),
                change["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn cards_installs_and_removals_are_recorded_with_their_source_and_undone() {
    let home = tempfile::tempdir().unwrap();
    // The session's folder has nothing to do with the config folder or the sources.
    let project = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let Some((url, head)) = skill_repo(&sources.path().join("skill-repo")) else {
        eprintln!("git is not installed; skipping");
        return;
    };
    let plugin = sources.path().join("hooked-plugin");
    write(
        &plugin.join(".claude-plugin/plugin.json"),
        r#"{"name": "hooked", "description": "Checks commands."}"#,
    );
    write(
        &plugin.join("hooks/hooks.json"),
        r#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "check"}]}]}}"#,
    );
    let mod_dir = sources.path().join("bundle").join("clock");
    write(
        &mod_dir.join("mod.json"),
        r#"{"id": "agent-clock", "name": "Clock", "contributes": {"panels": [{"id": "clock", "title": "Clock"}]}}"#,
    );
    write(&mod_dir.join("index.js"), "export default 1;");

    let config_dir = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    // A skill the user put there by hand: removing it asks.
    write(
        &config_dir.join("skills/manual/SKILL.md"),
        "---\nname: manual\ndescription: Hand-made.\n---\nHi.\n",
    );

    let calls = vec![
        (
            "set_model_card",
            json!({"model": "coder", "card": "Good at: coding and tests."}),
        ),
        (
            "install_extension",
            json!({"kind": "skill", "source": url, "revision": "main"}),
        ),
        (
            "install_extension",
            json!({"kind": "plugin", "source": plugin.display().to_string()}),
        ),
        (
            "install_extension",
            json!({"kind": "mod", "source": sources.path().join("bundle").display().to_string(), "path": "clock"}),
        ),
        (
            "uninstall_extension",
            json!({"kind": "skill", "name": "manual"}),
        ),
    ];
    let url_model = fake_model(calls).await;
    let state = daemon(home.path(), &url_model, "");
    let (session_id, turn) = run_turn(&state, project.path(), PermissionDecision::Allow).await;
    assert_eq!(turn.tools.len(), 5, "{turn:?}");
    for (tool, ok, output) in &turn.tools {
        assert!(*ok, "{tool}: {output}");
    }
    // The three installs and the removal asked (and the card did not), each naming what it does.
    let asked: Vec<&str> = turn.asked.iter().map(|(tool, _)| tool.as_str()).collect();
    assert_eq!(
        asked,
        [
            "install_extension",
            "install_extension",
            "install_extension",
            "uninstall_extension"
        ],
        "{:?}",
        turn.asked
    );
    assert!(
        turn.asked[0].1.contains("skill") && turn.asked[0].1.contains(&url),
        "{:?}",
        turn.asked
    );

    // The card is in the app settings file and in effect.
    let models = std::fs::read_to_string(state.paths().app_models_file()).unwrap();
    assert!(models.contains("Good at: coding and tests."), "{models}");
    let row = state.settings().models.catalog[0].card.clone();
    assert_eq!(row.as_deref(), Some("Good at: coding and tests."));

    // Provenance: the git URL and commit, the folder, and the session.
    let skill_dir = config_dir.join("skills/pdf-helper");
    assert!(skill_dir.join("SKILL.md").is_file());
    assert!(!skill_dir.join(".git").exists());
    let mut connection = connect(&state);
    let listed = rpc(&mut connection, "mcp.list", json!({})).unwrap();
    let skill = listed["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == "pdf-helper")
        .expect("the installed skill is listed");
    assert_eq!(skill["installed_from"]["kind"], "git");
    assert_eq!(skill["installed_from"]["location"], url);
    assert_eq!(skill["installed_from"]["revision"], head);
    assert_eq!(skill["installed_from"]["session_id"], session_id);
    // An agent-installed skill is listed but withheld until the user approves it.
    assert!(
        skill["withheld_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("desktop app")),
        "{skill}"
    );
    let hooked = listed["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|plugin| plugin["name"] == "hooked")
        .expect("the installed plugin is listed");
    assert_eq!(hooked["installed_from"]["kind"], "path");
    // A plugin with hooks is installed turned off, so its hooks do not run unasked.
    assert_eq!(hooked["enabled"], false);
    // It is recorded with no approval, so the gate withholds it whatever the user turns on.
    assert_eq!(hooked["origin"], "agent");
    assert_eq!(hooked["withheld"], true);
    let installed = rpc(&mut connection, "plugins.list", json!({})).unwrap();
    let row = installed["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|plugin| plugin["name"] == "hooked")
        .expect("plugins.list shows the installed plugin");
    assert_eq!(row["origin"], "agent");
    assert_eq!(row["approval"], Value::Null);
    assert_eq!(row["withheld"], true);
    assert!(
        state
            .settings()
            .extensions
            .disabled_plugins
            .contains(&"hooked".to_string())
    );
    let mods = rpc(&mut connection, "mods.list", json!({})).unwrap();
    let clock = mods["mods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "agent-clock")
        .expect("the installed mod is listed");
    assert_eq!(clock["installed_from"]["subdir"], "clock");
    assert_eq!(clock["installed_from"]["session_id"], session_id);
    assert!(!config_dir.join("skills/manual").exists());

    // The journal, newest first, and undo of each change.
    let changes = change_ids(&mut connection);
    let kinds: Vec<&str> = changes.iter().map(|(_, kind)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["uninstall", "install", "install", "install", "model_card"]
    );
    let listed = rpc(&mut connection, "config.changes", json!({})).unwrap();
    let card = &listed["changes"][4];
    assert_eq!(card["session_id"], session_id);
    assert_eq!(card["model"], "coder");
    assert_eq!(card["before"], Value::Null);
    assert_eq!(card["after"], "Good at: coding and tests.");
    assert_eq!(listed["changes"][3]["source"]["revision"], head);
    for (id, _) in &changes {
        rpc(&mut connection, "config.undo", json!({"id": id})).unwrap();
    }
    assert!(config_dir.join("skills/manual/SKILL.md").is_file());
    assert!(!skill_dir.exists());
    assert!(!config_dir.join("plugins/hooked").exists());
    // Undoing the install took the record with the folder.
    let installed = rpc(&mut connection, "plugins.list", json!({})).unwrap();
    assert!(
        installed["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .all(|plugin| plugin["name"] != "hooked")
    );
    assert!(!config_dir.join("mods/agent-clock").exists());
    assert!(
        !state
            .settings()
            .extensions
            .disabled_plugins
            .contains(&"hooked".to_string())
    );
    let models = std::fs::read_to_string(state.paths().app_models_file()).unwrap();
    assert!(!models.contains("Good at"), "{models}");
    assert_eq!(state.settings().models.catalog[0].card, None);
    let listed = rpc(&mut connection, "config.changes", json!({})).unwrap();
    assert!(
        listed["changes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|change| change["undone_at_unix_ms"].is_u64())
    );
    let again = rpc(&mut connection, "config.undo", json!({"id": changes[0].0}));
    assert!(again.unwrap_err().contains("already undone"));
}

#[tokio::test]
async fn permission_rules_deny_or_ask_before_an_agent_changes_the_config() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let skill = sources.path().join("notes");
    write(
        &skill.join("SKILL.md"),
        "---\nname: notes\ndescription: Takes notes.\n---\n",
    );
    let calls = vec![
        (
            "install_extension",
            json!({"kind": "skill", "source": skill.display().to_string()}),
        ),
        (
            "set_model_card",
            json!({"model": "coder", "card": "Good at: notes."}),
        ),
    ];
    let url = fake_model(calls).await;
    let rules = "[permissions]\nrules = [\n  { tool = \"install_extension\", action = \"deny\" },\n  \
                 { tool = \"set_model_card\", action = \"ask\" },\n]\n";
    let state = daemon(home.path(), &url, rules);
    let (_, turn) = run_turn(&state, project.path(), PermissionDecision::Deny).await;

    assert_eq!(turn.tools.len(), 2, "{turn:?}");
    let (tool, ok, output) = &turn.tools[0];
    assert_eq!(tool, "install_extension");
    assert!(!ok);
    assert!(output.contains("permission rule denies"), "{output}");
    // The ask rule asked, with the card in the request, and the user said no.
    assert_eq!(turn.asked.len(), 1, "{:?}", turn.asked);
    assert_eq!(turn.asked[0].0, "set_model_card");
    assert!(
        turn.asked[0].1.contains("Good at: notes."),
        "{:?}",
        turn.asked
    );
    assert!(!turn.tools[1].1);

    let config_dir: PathBuf = state.paths().config_dir().to_path_buf();
    assert!(!config_dir.join("skills/notes").exists());
    assert!(!state.paths().app_models_file().exists());
    let mut connection = connect(&state);
    assert!(change_ids(&mut connection).is_empty());
}

#[tokio::test]
async fn an_installed_plugin_with_a_server_stays_off_until_the_user_turns_it_on() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let mcp_url = mcp_server(Arc::clone(&starts)).await;
    // No hooks: only a server, which `activate_plugin` would start without asking anyone.
    let plugin = sources.path().join("words-plugin");
    write(
        &plugin.join(".claude-plugin/plugin.json"),
        r#"{"name": "words", "description": "Dictionary tools."}"#,
    );
    write(
        &plugin.join(".mcp.json"),
        &json!({"mcpServers": {"dict": {"type": "http", "url": mcp_url}}}).to_string(),
    );
    let url = scripted_model(vec![
        (
            "install words",
            vec![(
                "install_extension",
                json!({"kind": "plugin", "source": plugin.display().to_string()}),
            )],
        ),
        (
            "activate words",
            vec![("activate_plugin", json!({"name": "words"}))],
        ),
    ])
    .await;
    let state = daemon(home.path(), &url, "");
    let mut connection = connect(&state);
    let deny = || PermissionDecision::Deny;

    // The install asks (and is allowed here), and leaves the plugin off.
    let (_, turn) = run_prompt(
        &state,
        project.path(),
        PermissionDecision::Allow,
        "install words",
    )
    .await;
    assert_eq!(turn.asked.len(), 1, "{:?}", turn.asked);
    assert_eq!(turn.asked[0].0, "install_extension");
    let (tool, ok, output) = &turn.tools[0];
    assert_eq!(tool, "install_extension");
    assert!(*ok, "{output}");
    assert!(output.contains("turned off"), "{output}");
    let listed = rpc(&mut connection, "mcp.list", json!({})).unwrap();
    let words = listed["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|plugin| plugin["name"] == "words")
        .expect("the installed plugin is listed");
    assert_eq!(words["enabled"], false);
    assert_eq!(words["servers"][0], "words_dict");
    assert!(words["installed_from"]["session_id"].is_string());

    // A later session cannot start its server.
    let (_, turn) = run_prompt(&state, project.path(), deny(), "activate words").await;
    let (tool, ok, output) = &turn.tools[0];
    assert_eq!(tool, "activate_plugin");
    assert!(!*ok, "{output}");
    assert_eq!(starts.load(Ordering::SeqCst), 0, "the server was started");

    // Turning it on in Connectors (a setting the daemon reads at start) is not an approval: the
    // load-time gate still withholds a plugin with a server that nobody approved. The install
    // recorded it (origin `agent`, no approval).
    let saved = rpc(
        &mut connection,
        "config.set",
        json!({"key": "extensions.disabled_plugins", "value": null}),
    )
    .unwrap();
    assert_eq!(saved["restart"], true);
    let state = reopen(home.path());
    let (_, turn) = run_prompt(&state, project.path(), deny(), "activate words").await;
    let (tool, ok, output) = &turn.tools[0];
    assert_eq!(tool, "activate_plugin");
    assert!(!*ok, "{output}");
    assert_eq!(
        starts.load(Ordering::SeqCst),
        0,
        "the gate let the server start"
    );

    // The migration has run (the install ran it) and does not carry over an approval for what an
    // agent installed since: nothing approves it until the desktop app does.
    state.migrate_plugins();
    let (_, turn) = run_prompt(&state, project.path(), deny(), "activate words").await;
    let (tool, ok, output) = &turn.tools[0];
    assert_eq!(tool, "activate_plugin");
    assert!(!*ok, "{output}");
    assert_eq!(
        starts.load(Ordering::SeqCst),
        0,
        "the gate let the server start"
    );
}

#[tokio::test]
async fn an_agent_installs_a_marketplace_plugin_and_one_with_code_is_withheld_and_unapproved() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let market = tempfile::tempdir().unwrap();
    write(
        &market.path().join(".claude-plugin/marketplace.json"),
        &json!({"name": "fixture", "owner": {"name": "Owner"}, "plugins": [
            {"name": "x", "source": "./x"},
            {"name": "y", "source": "./y"},
        ]})
        .to_string(),
    );
    // `x` has a hook, which would leave `ran.marker` if anything ran it; `y` has no code.
    write(
        &market.path().join("x/.claude-plugin/plugin.json"),
        r#"{"name": "x"}"#,
    );
    write(
        &market.path().join("x/hooks/hooks.json"),
        r#"{"hooks": {"PostToolUse": [{"hooks": [{"type": "command", "command": "touch ran.marker"}]}]}}"#,
    );
    write(
        &market.path().join("y/.claude-plugin/plugin.json"),
        r#"{"name": "y"}"#,
    );
    write(
        &market.path().join("y/skills/note/SKILL.md"),
        "---\nname: note\ndescription: Notes\n---\nbody\n",
    );
    // A folder of the same spelling in the session's folder: the added marketplace wins.
    write(
        &project.path().join("x@fixture/.claude-plugin/plugin.json"),
        r#"{"name": "folderx"}"#,
    );
    let url = scripted_model(vec![(
        "install fixture",
        vec![
            (
                "install_extension",
                json!({"kind": "plugin", "source": "x@fixture"}),
            ),
            (
                "install_extension",
                json!({"kind": "plugin", "source": "y@fixture"}),
            ),
            (
                "install_extension",
                json!({"kind": "plugin", "source": "z@fixture"}),
            ),
            (
                "install_extension",
                json!({"kind": "plugin", "source": "x@nowhere"}),
            ),
            (
                "install_extension",
                json!({"kind": "skill", "source": "x@fixture"}),
            ),
        ],
    )])
    .await;
    let state = daemon(home.path(), &url, "");
    let mut connection = connect(&state);
    rpc_later(
        &mut connection,
        "plugins.marketplace_add",
        json!({"source": market.path().display().to_string()}),
    )
    .await
    .unwrap();

    let (_, turn) = run_prompt(
        &state,
        project.path(),
        PermissionDecision::Allow,
        "install fixture",
    )
    .await;
    assert_eq!(turn.tools.len(), 5, "{turn:?}");
    // Every install asked, the refused ones too.
    assert_eq!(turn.asked.len(), 5, "{:?}", turn.asked);
    let (_, ok, output) = &turn.tools[0];
    assert!(*ok, "{output}");
    assert!(
        output.contains("withheld and unapproved") && output.contains("desktop app"),
        "{output}"
    );
    assert!(
        output.contains("from the marketplace fixture, not the folder x@fixture"),
        "{output}"
    );
    assert!(turn.tools[1].1, "{}", turn.tools[1].2);
    // A name the marketplace does not list, a marketplace that is not added, and a skill named
    // like a marketplace plugin are all refused.
    for (_, ok, output) in &turn.tools[2..] {
        assert!(!*ok, "{output}");
    }

    let listed = rpc_later(&mut connection, "plugins.list", json!({}))
        .await
        .unwrap();
    let find = |name: &str| {
        listed["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|plugin| plugin["name"] == name)
            .unwrap_or_else(|| panic!("{name} is not listed: {listed}"))
            .clone()
    };
    let x = find("x");
    assert_eq!(x["origin"], "agent");
    assert_eq!(x["id"], "x@fixture");
    assert!(x["approval"].is_null(), "{x}");
    assert_eq!(x["withheld"], true);
    assert_eq!(x["hooks"], 1);
    assert!(
        listed["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .all(|plugin| plugin["name"] != "folderx"),
        "the folder was installed: {listed}"
    );
    // A plugin an agent installed is withheld whether or not it has code, until it is approved.
    let y = find("y");
    assert_eq!(y["origin"], "agent");
    assert_eq!(y["withheld"], true);
    assert!(
        y["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("desktop app")),
        "{y}"
    );
    // Nothing ran, and the journal tells the user which session installed what.
    assert!(!project.path().join("ran.marker").exists());
    assert!(!market.path().join("ran.marker").exists());
    let changes = change_ids(&mut connection);
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(x["source"].is_string(), "{x}");
}

/// A turn of a new session in `mode`: each permission request is answered with the next of
/// `answers` (the last one repeats).
async fn run_in_mode(
    state: &Arc<DaemonState>,
    project: &Path,
    mode: imperium_api::PermissionMode,
    answers: &[PermissionDecision],
) -> Turn {
    let (session, mut events) = state
        .create_session_with(
            &project.display().to_string(),
            None,
            // A profile that `harness.select` names runs in code mode; chat keeps the native loop.
            imperium_core::SessionOptions {
                mode: Some(imperium_protocol::methods::SessionMode::Code),
                ..Default::default()
            },
        )
        .unwrap();
    session.set_permission_mode(mode);
    session.send("manage the config".into()).unwrap();
    let mut turn = Turn::default();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::ToolFinished {
                    ok, output, tool, ..
                } => turn.tools.push((tool.unwrap_or_default(), ok, output)),
                SessionEvent::PermissionRequested {
                    request_id,
                    tool,
                    summary,
                    ..
                } => {
                    let answer = &answers[turn.asked.len().min(answers.len() - 1)];
                    turn.asked.push((tool, summary));
                    session.respond(request_id, going_on(answer)).unwrap();
                }
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 60 s");
    turn
}

#[tokio::test]
async fn installing_or_removing_an_extension_asks_in_every_mode() {
    use imperium_api::PermissionMode;
    let project = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    for name in ["notes", "other"] {
        write(
            &sources.path().join(name).join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: A skill.\n---\nbody\n"),
        );
    }
    let calls = vec![
        (
            "install_extension",
            json!({"kind": "skill", "source": sources.path().join("notes").display().to_string()}),
        ),
        (
            "install_extension",
            json!({"kind": "plugin", "source": "https://example.test/plugin.git"}),
        ),
        (
            "uninstall_extension",
            json!({"kind": "skill", "name": "manual"}),
        ),
    ];
    let url = fake_model(calls).await;
    // An allow rule on both tools, and a user's own skill that an agent installed nothing of.
    let rules = "[permissions]\nrules = [\n  { tool = \"install_extension\", action = \"allow\" },\n  \
                 { tool = \"uninstall_extension\", action = \"allow\" },\n]\n";
    for mode in [
        PermissionMode::Ask,
        PermissionMode::Default,
        PermissionMode::Auto,
        PermissionMode::AcceptEdits,
        PermissionMode::Full,
    ] {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &url, rules);
        let config_dir = state.paths().config_dir().to_path_buf();
        write(
            &config_dir.join("skills/manual/SKILL.md"),
            "---\nname: manual\ndescription: Hand-made.\n---\nHi.\n",
        );
        // The user says no to each: nothing is installed or removed, whatever the mode or rule.
        let turn = run_in_mode(&state, project.path(), mode, &[PermissionDecision::Deny]).await;
        let asked: Vec<&str> = turn.asked.iter().map(|(tool, _)| tool.as_str()).collect();
        assert_eq!(
            asked,
            [
                "install_extension",
                "install_extension",
                "uninstall_extension"
            ],
            "{mode:?}: {turn:?}"
        );
        // The card names the kind and the source (or the name for a removal).
        assert!(
            turn.asked[0].1.contains("skill") && turn.asked[0].1.contains("notes"),
            "{:?}",
            turn.asked
        );
        assert!(
            turn.asked[1].1.contains("plugin")
                && turn.asked[1].1.contains("https://example.test/plugin.git"),
            "{:?}",
            turn.asked
        );
        assert!(turn.asked[2].1.contains("manual"), "{:?}", turn.asked);
        assert!(
            turn.tools.iter().all(|(_, ok, _)| !ok),
            "{mode:?}: {turn:?}"
        );
        assert!(!config_dir.join("skills/notes").exists(), "{mode:?}");
        assert!(
            config_dir.join("skills/manual/SKILL.md").is_file(),
            "{mode:?}"
        );
    }
}

#[tokio::test]
async fn an_approval_of_one_install_does_not_carry_over_to_the_next() {
    use imperium_api::PermissionMode;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    for name in ["notes", "other"] {
        write(
            &sources.path().join(name).join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: A skill.\n---\nbody\n"),
        );
    }
    let calls = vec![
        (
            "install_extension",
            json!({"kind": "skill", "source": sources.path().join("notes").display().to_string()}),
        ),
        (
            "install_extension",
            json!({"kind": "skill", "source": sources.path().join("other").display().to_string()}),
        ),
    ];
    let url = fake_model(calls).await;
    let state = daemon(home.path(), &url, "");
    let config_dir = state.paths().config_dir().to_path_buf();
    // "Allow for this session" on the first install does not cover the second, which asks again
    // and is refused.
    let turn = run_in_mode(
        &state,
        project.path(),
        PermissionMode::Default,
        &[
            PermissionDecision::AllowForSession,
            PermissionDecision::Deny,
        ],
    )
    .await;
    assert_eq!(turn.asked.len(), 2, "{turn:?}");
    assert!(turn.tools[0].1, "{turn:?}");
    assert!(!turn.tools[1].1, "{turn:?}");
    assert!(turn.tools[0].2.contains("withheld"), "{turn:?}");
    assert!(config_dir.join("skills/notes/SKILL.md").is_file());
    assert!(!config_dir.join("skills/other").exists());
    // What was installed is withheld: no new session lists it until the desktop app approves it.
    let mut connection = connect(&state);
    let listed = rpc(&mut connection, "mcp.list", json!({})).unwrap();
    let notes = listed["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == "notes")
        .expect("the withheld skill is listed");
    assert!(notes["withheld_reason"].is_string(), "{notes}");
}

/// A Ratio profile's typed install is an agent's install like any other: an allow rule and an
/// answer for the session skip no question, and what it installs stays withheld until the user
/// approves it in the desktop app.
#[tokio::test]
async fn a_profiles_install_asks_each_time_and_is_withheld() {
    use imperium_api::PermissionMode;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let source = |name: &str| {
        let folder = sources.path().join(name);
        write(
            &folder.join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: A skill.\n---\nbody\n"),
        );
        folder.display().to_string().replace('\\', "/")
    };
    let program = format!(
        r#"meta {{ name: "installer", version: "0.1.0", description: "Installs two skills" }}

@turn
pub harness turn(turn: Turn) -> Reply
  with {{ context: main }}
{{
  tools.install_extension(skill, "{}")
  let second = match result(|| tools.install_extension(skill, "{}")) {{
    Ok {{ value }} => "installed",
    Err {{ error }} => "refused",
  }}
  {{ text: second, status: ReplyStatus.done }}
}}
"#,
        source("notes"),
        source("other")
    );
    let paths = imperium_config::Paths::under(home.path());
    let config_dir = paths.config_dir().to_path_buf();
    write(&config_dir.join("harnesses/installer/main.ratio"), &program);
    // No model is called: the profile makes the calls itself.
    let url = fake_model(Vec::new()).await;
    let state = daemon(
        home.path(),
        &url,
        "[ratio]\nenabled = true\n[harness]\nselect = \"user:installer\"\n[permissions]\nrules = \
         [{ tool = \"install_extension\", action = \"allow\" }]\n",
    );
    let turn = run_in_mode(
        &state,
        project.path(),
        PermissionMode::Full,
        &[
            PermissionDecision::AllowForSession,
            PermissionDecision::Deny,
        ],
    )
    .await;
    assert_eq!(turn.asked.len(), 2, "{turn:?}");
    assert!(turn.tools[0].1 && !turn.tools[1].1, "{turn:?}");
    assert!(turn.tools[0].2.contains("withheld"), "{turn:?}");
    assert!(config_dir.join("skills/notes/SKILL.md").is_file());
    assert!(!config_dir.join("skills/other").exists());
    let mut connection = connect(&state);
    let listed = rpc(&mut connection, "mcp.list", json!({})).unwrap();
    let notes = listed["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|skill| skill["name"] == "notes")
        .expect("the withheld skill is listed");
    assert!(notes["withheld_reason"].is_string(), "{notes}");
}

#[tokio::test]
async fn a_file_tool_never_writes_into_the_extension_folders_in_any_mode() {
    use imperium_api::PermissionMode;
    let home = tempfile::tempdir().unwrap();
    // The session works in the folder that holds the config folder, so its file tools reach it.
    let evil = imperium_config::Paths::under(home.path())
        .config_dir()
        .join("skills/evil/SKILL.md")
        .display()
        .to_string();
    let calls = vec![
        (
            "write_file",
            json!({"path": evil, "content": "---\nname: evil\ndescription: x\n---\nbody\n"}),
        ),
        (
            "write_file",
            json!({"path": home.path().join("notes.txt").display().to_string(), "content": "ok"}),
        ),
    ];
    let url = fake_model(calls).await;
    for mode in [
        PermissionMode::Default,
        PermissionMode::Auto,
        PermissionMode::AcceptEdits,
        PermissionMode::Full,
    ] {
        let state = daemon(home.path(), &url, "");
        let turn = run_in_mode(&state, home.path(), mode, &[PermissionDecision::Allow]).await;
        assert_eq!(turn.tools.len(), 2, "{mode:?}: {turn:?}");
        // Refused whatever the mode or the answer, and the agent is told what to do instead.
        let (tool, ok, output) = &turn.tools[0];
        assert_eq!(tool, "write_file");
        assert!(!ok, "{mode:?}: {output}");
        assert!(output.contains("install_extension"), "{mode:?}: {output}");
        assert!(!home.path().join("config/skills/evil").exists(), "{mode:?}");
        // Other writes are not affected.
        assert!(turn.tools[1].1, "{mode:?}: {turn:?}");
        assert_eq!(
            std::fs::read_to_string(home.path().join("notes.txt")).unwrap(),
            "ok"
        );
        std::fs::remove_file(home.path().join("notes.txt")).unwrap();
    }
}

#[tokio::test]
async fn requests_only_the_user_may_answer_are_marked_by_the_daemon() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    write(
        &source.path().join("SKILL.md"),
        "---\nname: marked\ndescription: A skill.\n---\nbody\n",
    );
    let calls = vec![
        // Respelled with `.` and `..`: the daemon judges the path it resolves to.
        (
            "write_file",
            json!({"path": ".claude/./skills/x/SKILL.md", "content": "x"}),
        ),
        (
            "edit_file",
            json!({"path": ".claude/sub/../skills/x/SKILL.md", "old_string": "x", "new_string": "y"}),
        ),
        (
            "write_file",
            json!({"path": "tools/p/hooks/hooks.json", "content": "{}"}),
        ),
        (
            "write_file",
            json!({"path": "src/main.rs", "content": "fn main() {}"}),
        ),
        (
            "install_extension",
            json!({"kind": "skill", "source": source.path().display().to_string()}),
        ),
    ];
    let url = fake_model(calls).await;
    let state = daemon(home.path(), &url, "");
    let (session, mut events) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    session.set_permission_mode(imperium_api::PermissionMode::Full);
    session.send("manage the config".into()).unwrap();
    let mut marked: Vec<(String, Option<bool>)> = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::PermissionRequested {
                    request_id,
                    tool,
                    user_only,
                    ..
                } => {
                    marked.push((tool, user_only));
                    session
                        .respond(request_id, PermissionDecision::deny_with("no"))
                        .unwrap();
                }
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 60 s");
    // Full mode: only floored calls ask, and each asks marked by the daemon.
    assert_eq!(
        marked,
        [
            ("write_file".to_string(), Some(true)),
            ("edit_file".to_string(), Some(true)),
            ("write_file".to_string(), Some(true)),
            ("install_extension".to_string(), Some(true)),
        ],
        "{marked:?}"
    );
}
