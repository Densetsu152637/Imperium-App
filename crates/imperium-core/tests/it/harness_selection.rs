//! RatioHost stage 4 through the daemon: `session.create`'s `harness`, `SessionSummary.harness`,
//! pinning (a changed package does not run until it is selected again), `session.control`
//! `set_harness`, and `harnesses.list` showing the user's folder replacing the shipped package.

use crate::common::rpc::reply_message_60 as rpc;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use serde_json::{Value, json};

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    daemon_with_secrets(home, extra, Arc::new(imperium_config::MemorySecrets::new()))
}

fn daemon_with_secrets(
    home: &Path,
    extra: &str,
    secrets: Arc<dyn imperium_config::SecretStore>,
) -> Arc<DaemonState> {
    daemon_with_endpoint(home, "http://127.0.0.1:9/v1", extra, secrets)
}

fn daemon_with_endpoint(
    home: &Path,
    url: &str,
    extra: &str,
    secrets: Arc<dyn imperium_config::SecretStore>,
) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    crate::common::config::configured_daemon(home, &config, secrets)
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 103}}});
    connection.handle_text(&frame.to_string());
    connection
}

async fn summary(connection: &mut Connection, id: &str) -> Value {
    let listed = rpc(connection, "session.list", json!({})).await.unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .cloned()
        .expect("the session is listed")
}

/// Copies the shipped Consul into `<config>/harnesses/consul/` with a marker that changes its
/// hash.
fn user_consul(config: &Path, mark: &str) {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses/consul");
    let folder = config.join("harnesses/consul");
    std::fs::create_dir_all(&folder).unwrap();
    // Every `.ratio` file of the shipped package, so a file added to Consul is copied too.
    let mut names: Vec<String> = std::fs::read_dir(&shipped)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".ratio"))
        .collect();
    names.sort();
    for name in names {
        let mut text = std::fs::read_to_string(shipped.join(&name)).unwrap();
        if name == "main.ratio" {
            text.push_str(&format!("\nconst RH4_MARK = \"{mark}\"\n"));
        }
        std::fs::write(folder.join(&name), text).unwrap();
    }
}

#[tokio::test]
async fn a_session_pins_its_harness_until_the_user_selects_again() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .expect("created");
    let id = created["session_id"].as_str().unwrap().to_owned();
    let first = summary(&mut user, &id).await;
    assert_eq!(first["harness"]["name"], "user:consul");
    assert_eq!(first["harness"]["profile"], "consul");
    assert_eq!(first["harness"]["source"], "user (shipped)");
    let shipped_hash = first["harness"]["hash"].clone();

    // The user's folder replaces the shipped package: listed as the one that runs, but the
    // session keeps the version it pinned.
    user_consul(&config, "a");
    let listed = rpc(&mut user, "harnesses.list", json!({})).await.unwrap();
    let rows: Vec<&Value> = listed["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["name"] == "user:consul")
        .collect();
    assert_eq!(rows.len(), 2, "{listed:#}");
    let mine = rows.iter().find(|p| p["source"] == "user").unwrap();
    assert_eq!(mine["active"], true);
    assert!(
        rows.iter()
            .any(|p| p["source"] == "user (shipped)" && p["active"] == false)
    );
    assert_ne!(mine["hash"], shipped_hash);
    assert_eq!(
        summary(&mut user, &id).await["harness"]["hash"],
        shipped_hash
    );

    // Selected again: the new version runs, and the answer has the diff.
    let switched = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "user:consul"}),
    )
    .await
    .expect("switched between turns");
    assert_eq!(switched["harness"]["hash"], mine["hash"]);
    assert_eq!(switched["previous_harness"]["hash"], shipped_hash);
    assert_eq!(
        summary(&mut user, &id).await["harness"]["hash"],
        mine["hash"]
    );

    // And back to the native loop.
    let native = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "native"}),
    )
    .await
    .unwrap();
    assert_eq!(native["harness"]["name"], "native");
    assert_eq!(summary(&mut user, &id).await["harness"]["name"], "native");
}

#[tokio::test]
async fn a_harness_session_needs_ratio_enabled() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = false");
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("ratio.enabled"), "{refused}");
    // The native loop needs nothing.
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "native"}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    assert_eq!(summary(&mut user, &id).await["harness"]["name"], "native");
}

/// A model that answers `done` and keeps every request body.
async fn recording_model(requests: Arc<std::sync::Mutex<Vec<Value>>>) -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let requests = Arc::clone(&requests);
            async move {
                requests.lock().unwrap().push(body);
                let chunk = json!({"choices": [{"delta": {"content": "done"}}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::http::serve_chat(app).await
}

fn daemon_at(
    home: &Path,
    url: &str,
    extra: &str,
    secrets: &Arc<imperium_config::MemorySecrets>,
) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    // An in-memory secret store: the real OS keychain blocks on a headless macOS runner. A
    // restart is given the same one: the session's sealed Ratio key opens only with it, and a
    // turn whose key cannot be read is not sent to a hosted model.
    let state = DaemonState::with_secrets(paths, loaded.settings().unwrap(), None, secrets.clone());
    state.remember_config(&loaded);
    state
}

/// RatioHost D8 (F1 of the stage's review): a selected profile's `tools` narrow the session's
/// root, its `model` is the session's model and its body is in the system prompt; none of them
/// fails open.
#[tokio::test]
async fn a_selected_profiles_tools_model_and_body_apply_to_the_session() {
    use imperium_protocol::session::SessionEvent;
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_at(home.path(), &url, "", &secrets);
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/reader.md"),
        "---\nname: reader\ndescription: reads only\ntools: Read\nmodel: fake:small\n---\n\
         READER-BODY-MARKER: only read.\n",
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();
    let (session, mut events) = state
        .create_session_with(
            &project.path().to_string_lossy(),
            None,
            imperium_core::SessionOptions {
                harness: Some("reader".into()),
                ..imperium_core::SessionOptions::default()
            },
        )
        .expect("an ordinary agent selected by name starts");
    session.send("hello".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends");
    let sent = requests.lock().unwrap().clone();
    let first = sent.first().expect("the model was called");
    assert_eq!(first["model"], "small", "the profile's model: {first}");
    let names: Vec<&str> = first["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        names.iter().all(|n| *n == "read_file"),
        "only the listed tool is offered: {names:?}"
    );
    assert!(names.contains(&"read_file"), "{names:?}");
    let system = first["messages"][0]["content"].to_string();
    assert!(system.contains("READER-BODY-MARKER"), "{system}");
}

/// A running session cannot take a profile's tools, model or body in part: the selection is
/// refused with the way to get it.
#[tokio::test]
async fn a_profile_with_tools_is_not_applied_in_part_to_a_running_session() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/reader.md"),
        "---\nname: reader\ndescription: d\ntools: Read\n---\nOnly read.\n",
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy()}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    let refused = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "reader"}),
    )
    .await
    .expect_err("refused");
    assert!(
        refused.contains("`tools`") && refused.contains("session starts"),
        "{refused}"
    );
}

/// A plain agent file named `consul` does not turn `--harness consul` into a native run.
#[tokio::test]
async fn a_plain_agent_named_like_a_harness_profile_does_not_shadow_it() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/consul.md"),
        "---\nname: consul\ndescription: a plain subagent\n---\nHelp.\n",
    )
    .unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    assert_eq!(
        summary(&mut user, &id).await["harness"]["name"],
        "user:consul"
    );
}

/// A harness the daemon refuses leaves nothing behind: no worktree, no branch, no session
/// (F4 of the stage's review).
#[tokio::test]
async fn a_refused_harness_leaves_no_worktree_branch_or_session_behind() {
    let home = tempfile::tempdir().unwrap();
    // `ratio.enabled` is off, so `consul` is refused.
    let state = daemon(home.path(), "[ratio]\nenabled = false");
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    git(&["init", "-q"]);
    std::fs::write(repo.path().join("a.txt"), "a").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "init"]);
    let mut user = connect(&state);
    let env = rpc(
        &mut user,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path().to_string_lossy()]}),
    )
    .await
    .unwrap();
    let env = env["id"].as_str().unwrap().to_owned();
    let before = git(&["branch", "--list"]);
    let worktrees_before = git(&["worktree", "list"]);
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"environment_id": env, "worktree": true, "harness": "consul"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("ratio.enabled"), "{refused}");
    assert_eq!(git(&["branch", "--list"]), before, "no branch was made");
    assert_eq!(git(&["worktree", "list"]), worktrees_before, "no worktree");
    let listed = rpc(&mut user, "session.list", json!({})).await.unwrap();
    assert!(listed["sessions"].as_array().unwrap().is_empty());
}

/// Sends `hello` to session `id` of `state` and returns the names of the tools the model was
/// offered on the turn's first call.
async fn offered_tools(
    state: &Arc<DaemonState>,
    id: &str,
    requests: &Arc<std::sync::Mutex<Vec<Value>>>,
) -> Vec<String> {
    requests.lock().unwrap().clear();
    let session = state.session(id).expect("the session runs");
    crate::common::events::finish_turn(&session, "hello").await;
    let sent = requests.lock().unwrap().clone();
    let first = sent.first().expect("the model was called");
    first["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Writes the user's profile `careful`: Consul's harness, narrowed to `Read`.
fn careful_profile(home: &Path) {
    let config = imperium_config::Paths::under(home)
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    std::fs::write(
        config.join("agents/careful.md"),
        "---\nname: careful\ndescription: d\ntools: Read\nharness: ratio:user:consul\n---\n\
         CAREFUL-BODY-MARKER\n",
    )
    .unwrap();
}

/// Makes sure the session's journal exists, so a restart resumes it.
fn touch_journal(home: &Path, id: &str) {
    let path = imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{id}.jsonl"));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
}

/// N1 of the stage's second review: a session started with a narrowing profile and then
/// switched to the native loop keeps the profile's tools after a restart.
#[tokio::test]
async fn a_start_profiles_narrowing_survives_set_harness_and_a_restart() {
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    careful_profile(home.path());
    let project = tempfile::tempdir().unwrap();
    let id = {
        let state = daemon_at(home.path(), &url, "[ratio]\nenabled = true", &secrets);
        let mut user = connect(&state);
        let created = rpc(
            &mut user,
            "session.create",
            json!({"project_dir": project.path().to_string_lossy(), "harness": "careful"}),
        )
        .await
        .expect("created");
        let id = created["session_id"].as_str().unwrap().to_owned();
        let switched = rpc(
            &mut user,
            "session.control",
            json!({"session_id": id, "action": "set_harness", "harness": "native"}),
        )
        .await
        .expect("switched to the native loop");
        assert_eq!(switched["harness"]["name"], "native");
        let tools = offered_tools(&state, &id, &requests).await;
        assert_eq!(tools, ["read_file"], "narrowed before the restart");
        id
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    touch_journal(home.path(), &id);
    let restarted = daemon_at(home.path(), &url, "[ratio]\nenabled = true", &secrets);
    assert_eq!(restarted.resume_sessions(), 1);
    let tools = offered_tools(&restarted, &id, &requests).await;
    assert_eq!(tools, ["read_file"], "still narrowed after the restart");
    let sent = requests.lock().unwrap().clone();
    assert!(
        sent[0]["messages"][0]["content"]
            .to_string()
            .contains("CAREFUL-BODY-MARKER"),
        "the profile's body stays"
    );
}

/// N2 of the stage's second review: a resumed session whose profile no longer selects
/// (`ratio.enabled` turned off) keeps the profile's narrowing while it runs the native loop.
#[tokio::test]
async fn a_resume_whose_profile_no_longer_selects_keeps_its_narrowing() {
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    careful_profile(home.path());
    let project = tempfile::tempdir().unwrap();
    let id = {
        let state = daemon_at(home.path(), &url, "[ratio]\nenabled = true", &secrets);
        let mut user = connect(&state);
        let created = rpc(
            &mut user,
            "session.create",
            json!({"project_dir": project.path().to_string_lossy(), "harness": "careful"}),
        )
        .await
        .expect("created");
        assert_eq!(
            summary(&mut user, created["session_id"].as_str().unwrap()).await["harness"]["profile"],
            "careful"
        );
        created["session_id"].as_str().unwrap().to_owned()
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    touch_journal(home.path(), &id);
    // `ratio.enabled` is now off: `careful` no longer selects.
    let restarted = daemon_at(home.path(), &url, "[ratio]\nenabled = false", &secrets);
    assert_eq!(restarted.resume_sessions(), 1);
    let tools = offered_tools(&restarted, &id, &requests).await;
    assert_eq!(tools, ["read_file"], "the narrowing is kept");
}

/// N2, a session recorded without its start profile (before the record existed): when the
/// profile no longer selects, the resume is refused rather than run with every tool.
#[tokio::test]
async fn a_resume_that_cannot_know_its_profiles_narrowing_is_refused() {
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    careful_profile(home.path());
    let project = tempfile::tempdir().unwrap();
    let id = {
        let state = daemon_at(home.path(), &url, "[ratio]\nenabled = true", &secrets);
        let mut user = connect(&state);
        let created = rpc(
            &mut user,
            "session.create",
            json!({"project_dir": project.path().to_string_lossy(), "harness": "careful"}),
        )
        .await
        .expect("created");
        created["session_id"].as_str().unwrap().to_owned()
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    touch_journal(home.path(), &id);
    let meta_path = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{id}.meta.json"));
    let mut meta: Value = serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap())
        .expect("the meta reads");
    assert!(meta["root_profile"].is_object(), "{meta:#}");
    meta.as_object_mut().unwrap().remove("root_profile");
    std::fs::write(&meta_path, meta.to_string()).unwrap();
    let restarted = daemon_at(home.path(), &url, "[ratio]\nenabled = false", &secrets);
    assert_eq!(restarted.resume_sessions(), 0, "refused");
    assert!(restarted.session(&id).is_none());
}

/// A user package that makes one model call through the name `princeps` (the session's model).
const ONE_CALL: &str = r#"meta { name: "probe", version: "0.1.0", description: "One model call" }

const PROBE_MODEL: ModelRef = "princeps"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: PROBE_MODEL }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  { text: said, status: ReplyStatus.done }
}
"#;

/// RatioHost stage 4 (carried from 1b): a harness turn reports each of its model calls as a
/// `model_call_completed`, as the native loop does, besides the turn's total.
#[tokio::test]
async fn a_harness_turn_reports_each_model_call() {
    use imperium_protocol::session::SessionEvent;
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_at(home.path(), &url, "[ratio]\nenabled = true", &secrets);
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("harnesses/probe")).unwrap();
    std::fs::write(config.join("harnesses/probe/main.ratio"), ONE_CALL).unwrap();
    let project = tempfile::tempdir().unwrap();
    let (session, mut events) = state
        .create_session_with(
            &project.path().to_string_lossy(),
            None,
            imperium_core::SessionOptions {
                harness: Some("user:probe".into()),
                ..imperium_core::SessionOptions::default()
            },
        )
        .expect("the harness session starts");
    session.send("hello".into()).unwrap();
    let mut calls = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::ModelCallCompleted { model, usage, .. } => calls.push((model, usage)),
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends");
    assert_eq!(requests.lock().unwrap().len(), 1, "one model call");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, "fake:m");
    assert!(calls[0].1.prompt_tokens > 0, "{calls:?}");
}

/// A model endpoint that refuses every request at once. A turn that does reach the model must not
/// use a closed port: Windows takes about two seconds to refuse each connection, and Consul makes
/// enough calls in one turn for that to use up the whole bound of `memory_notices`.
async fn refusing_model() -> String {
    let app = axum::Router::new().fallback(|| async { axum::http::StatusCode::BAD_REQUEST });
    crate::common::http::serve_chat(app).await
}

/// The session's notices that say its Ratio state or tapes are kept in memory only.
///
/// The notices are emitted by the session's own task, so one turn runs first (it may fail: the
/// model cannot be used) and the history is read after it ends.
async fn memory_notices(state: &Arc<DaemonState>, id: &str) -> Vec<String> {
    use imperium_protocol::session::SessionEvent;
    let session = state.session(id).unwrap();
    let mut events = session.subscribe();
    session.send("hi".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let event = events.recv().await.unwrap();
            if event.agent_id == "root"
                && matches!(
                    event.event,
                    SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                )
            {
                break;
            }
        }
    })
    .await
    .expect("the turn ends");
    let (history, _) = session.subscribe_with_history();
    history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::Notice { message } if message.contains("kept in memory only") => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_harness_session_without_a_secret_store_says_it_cannot_be_resumed() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon_with_secrets(
        home.path(),
        "[ratio]\nenabled = true",
        Arc::new(imperium_config::UnavailableSecrets),
    );
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .expect("a missing store never fails a start");
    let id = created["session_id"].as_str().unwrap().to_owned();
    let notices = memory_notices(&state, &id).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("cannot be resumed"), "{notices:?}");
}

/// A full credential store (#880) is named as the cause, once: a restart adds no second notice.
#[tokio::test]
async fn a_full_secret_store_is_told_once_and_not_after_each_restart() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let url = refusing_model().await;
    let start = || {
        daemon_with_endpoint(
            home.path(),
            &url,
            "[ratio]\nenabled = true",
            Arc::new(imperium_config::LimitedSecrets::new(0)),
        )
    };
    let state = start();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .expect("a full store never fails a start");
    let id = created["session_id"].as_str().unwrap().to_owned();
    let first = memory_notices(&state, &id).await;
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].contains("credential store is full"), "{first:?}");

    // The old daemon's process is gone: its journals are released, as its end would.
    for session in state.sessions() {
        session.release_journal();
    }
    drop((user, state));

    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let restarted = start();
        assert_eq!(restarted.resume_sessions(), 1);
        assert_eq!(memory_notices(&restarted, &id).await, first);
        for session in restarted.sessions() {
            session.release_journal();
        }
    }
}

#[tokio::test]
async fn a_harness_session_with_a_secret_store_has_no_memory_only_notice() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon_with_endpoint(
        home.path(),
        &refusing_model().await,
        "[ratio]\nenabled = true",
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "consul"}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    assert_eq!(memory_notices(&state, &id).await, Vec::<String>::new());
}

/// RatioHost stage 5: a session's harness turn is recorded, and `harnesses.replay` runs it again
/// from its tape: the same reply and no model call, refused once the package has changed.
#[tokio::test]
async fn a_recorded_harness_turn_is_replayed_with_no_model_call() {
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_at(home.path(), &url, "[ratio]\nenabled = true", &secrets);
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    let package = config.join("harnesses/probe/main.ratio");
    std::fs::create_dir_all(package.parent().unwrap()).unwrap();
    std::fs::write(&package, ONE_CALL).unwrap();
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let created = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": project.path().to_string_lossy(), "harness": "user:probe"}),
    )
    .await
    .expect("created");
    let id = created["session_id"].as_str().unwrap().to_owned();
    let session = state.session(&id).expect("the session runs");
    crate::common::events::finish_turn(&session, "hello").await;
    let called = requests.lock().unwrap().len();
    assert_eq!(called, 1, "one model call");

    let turn = |turn: u32| json!({"session_id": id, "turn": turn});
    let replayed = rpc(&mut user, "harnesses.replay", turn(1)).await.unwrap();
    assert_eq!(replayed["ok"], true, "{replayed:#}");
    assert_eq!(replayed["harness"]["name"], "user:probe");
    assert_eq!(replayed["status"], "done");
    assert!(!replayed["reply"].as_str().unwrap().is_empty());
    assert_eq!(replayed["diverged"], json!([]));
    assert_eq!(replayed["entries"], replayed["replayed"], "{replayed:#}");
    assert!(!replayed["events"].as_array().unwrap().is_empty());
    // The session is given its title in the background meanwhile; that call is not the replay's.
    let mut asked = requests.lock().unwrap().clone();
    asked.retain(|body| !body.to_string().contains("You name chat sessions"));
    assert_eq!(asked.len(), called, "no model is called: {asked:?}");

    let missing = rpc(&mut user, "harnesses.replay", turn(2))
        .await
        .unwrap_err();
    assert!(missing.contains("it has 1"), "{missing}");
    let elsewhere = json!({"session_id": "../other", "turn": 1});
    let refused = rpc(&mut user, "harnesses.replay", elsewhere).await;
    assert!(refused.unwrap_err().contains("no session"));

    std::fs::write(&package, format!("{ONE_CALL}\nconst MARK = \"b\"\n")).unwrap();
    let changed = rpc(&mut user, "harnesses.replay", turn(1))
        .await
        .unwrap_err();
    assert!(changed.contains("changed since"), "{changed}");
}

/// The notices a session was given at its start.
/// The session's notices, once one of them holds `needle`: the session's own task tells them,
/// which may run only after `session.create` has answered.
async fn start_notices(state: &Arc<DaemonState>, id: &str, needle: &str) -> Vec<String> {
    use imperium_protocol::session::SessionEvent;
    let notice = |event: &SessionEvent| match event {
        SessionEvent::Notice { message } => Some(message.clone()),
        _ => None,
    };
    let (history, mut events) = state.session(id).unwrap().subscribe_with_history();
    let mut notices: Vec<String> = history.iter().filter_map(|e| notice(&e.event)).collect();
    let told = tokio::time::timeout(Duration::from_secs(60), async {
        while !notices.iter().any(|n| n.contains(needle)) {
            let event = events.recv().await.expect("the session is running");
            notices.extend(notice(&event.event));
        }
    })
    .await;
    assert!(told.is_ok(), "no notice names {needle}: {notices:?}");
    notices
}

async fn environment_with(user: &mut Connection, folder: &Path, sessions: Value) -> String {
    let env = rpc(
        user,
        "environments.create",
        json!({"name": "Work", "folders": [folder.to_string_lossy()], "sessions": sessions}),
    )
    .await
    .unwrap();
    env["id"].as_str().unwrap().to_owned()
}

async fn started(user: &mut Connection, params: Value) -> (String, Value) {
    let created = rpc(user, "session.create", params).await.unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    let summary = summary(user, &id).await;
    (id, summary)
}

/// A session a person starts takes the environment's mode and profile; a pick for the session
/// wins; Home without values stays chat; a running and a resumed session keep what they had.
#[tokio::test]
async fn a_persons_session_takes_the_environments_mode_and_profile_and_a_pick_wins() {
    let home = tempfile::tempdir().unwrap();
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let config = "[ratio]\nenabled = true\n[harness]\nselect = \"std:default\"";
    let state = daemon_with_secrets(home.path(), config, secrets.clone());
    let mut user = connect(&state);
    let folder = tempfile::tempdir().unwrap();
    let env = environment_with(
        &mut user,
        folder.path(),
        json!({"mode": "code", "profile": "consul"}),
    )
    .await;

    let (kept, session) = started(&mut user, json!({"environment_id": env})).await;
    assert_eq!(session["mode"], "code", "{session}");
    assert_eq!(session["harness"]["profile"], "consul", "{session}");
    let (_, picked) = started(
        &mut user,
        json!({"environment_id": env, "harness": "native"}),
    )
    .await;
    assert_eq!(picked["mode"], "chat", "{picked}");
    let (_, chat_pick) = started(&mut user, json!({"environment_id": env, "mode": "chat"})).await;
    assert_eq!(chat_pick["mode"], "chat", "{chat_pick}");
    let (_, at_home) = started(&mut user, json!({})).await;
    assert_eq!(at_home["mode"], "chat", "{at_home}");

    // The environment over Settings: chat although `harness.select` names a harness, and a
    // custom environment would default to code.
    rpc(
        &mut user,
        "environments.update",
        json!({"id": env, "sessions": {"mode": "chat"}}),
    )
    .await
    .unwrap();
    let (_, chat) = started(&mut user, json!({"environment_id": env})).await;
    assert_eq!(chat["mode"], "chat", "{chat}");
    assert_eq!(summary(&mut user, &kept).await["mode"], "code");

    for session in state.sessions() {
        session.release_journal();
    }
    drop(user);
    drop(state);
    let state = daemon_with_secrets(home.path(), config, secrets);
    state.resume_sessions();
    let mut user = connect(&state);
    let resumed = summary(&mut user, &kept).await;
    assert_eq!(resumed["mode"], "code", "{resumed}");
    assert_eq!(resumed["harness"]["profile"], "consul", "{resumed}");
}

/// With Ratio off, or a profile that is gone, the session starts in chat and says why.
#[tokio::test]
async fn an_environments_code_that_cannot_run_starts_in_chat_with_a_notice() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = false");
    let mut user = connect(&state);
    let folder = tempfile::tempdir().unwrap();
    let env = environment_with(
        &mut user,
        folder.path(),
        json!({"mode": "code", "profile": "consul"}),
    )
    .await;
    let (id, session) = started(&mut user, json!({"environment_id": env})).await;
    assert_eq!(session["mode"], "chat", "{session}");
    start_notices(&state, &id, "ratio.enabled").await;

    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[ratio]\nenabled = true");
    let config = imperium_config::Paths::under(home.path())
        .config_dir()
        .to_path_buf();
    std::fs::create_dir_all(config.join("agents")).unwrap();
    let profile = config.join("agents/mine.md");
    std::fs::write(&profile, "---\nname: mine\ndescription: d\n---\nHelp.\n").unwrap();
    let mut user = connect(&state);
    let env = environment_with(
        &mut user,
        folder.path(),
        json!({"mode": "code", "profile": "mine"}),
    )
    .await;
    std::fs::remove_file(&profile).unwrap();
    let (id, session) = started(&mut user, json!({"environment_id": env})).await;
    assert_eq!(session["mode"], "chat", "{session}");
    start_notices(&state, &id, "mine").await;

    // Code asked for by name: refused, never run with another profile.
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"environment_id": env, "mode": "code"}),
    )
    .await;
    let error = refused.expect_err("code cannot run the removed profile");
    assert!(error.contains("mine"), "{error}");
}
