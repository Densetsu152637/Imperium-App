//! Authority gates applied consistently across the RPC surface: each call that widens what
//! agents reach, destroys work or spends resources answers a caller that is not the user (here a
//! loopback connection, as a mod's page or any token holder opens) with `-32005`, and still
//! works for the user's own process (a connection standing in for the desktop app).

use super::*;
use imperium_config::{Config, Layer, MemorySecrets, Paths};
use imperium_protocol::jsonrpc::Outcome;
use imperium_protocol::methods::PullRequestsSetMonitor;

struct Daemon {
    state: Arc<DaemonState>,
    _home: tempfile::TempDir,
}

fn daemon_with(edit: impl FnOnce(&mut imperium_config::Settings)) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    edit(&mut settings);
    let state = DaemonState::with_secrets(
        Paths::under(home.path()),
        settings,
        None,
        Arc::new(MemorySecrets::new()),
    );
    Daemon { state, _home: home }
}

fn daemon() -> Daemon {
    daemon_with(|_| {})
}

fn request(id: i64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

fn handshaken(connection: Connection) -> Connection {
    let mut connection = connection;
    connection.handle_text(&request(
        1,
        Handshake::NAME,
        json!({
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }),
    ));
    connection
}

/// A caller that is not the user: a loopback connection with the token.
fn other(daemon: &Daemon) -> Connection {
    handshaken(Connection::new(Arc::clone(&daemon.state)))
}

/// The user's own process (the desktop app).
fn user(daemon: &Daemon) -> Connection {
    handshaken(Connection::new(Arc::clone(&daemon.state))).as_desktop_app_for_tests()
}

/// The reply to `method`, waiting for it when it is deferred.
async fn call(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = connection.handle_text(&request(2, method, params));
    let response = match handled.deferred {
        Some(later) => later.await,
        None => handled.response.expect("an immediate reply"),
    };
    match response.outcome {
        Outcome::Result(result) => Ok(result),
        Outcome::Error(error) => Err(error),
    }
}

#[track_caller]
fn assert_refused(outcome: &Result<Value, ErrorObject>, what: &str) {
    match outcome {
        Err(error) if error.code == codes::FORBIDDEN => {}
        other => panic!("{what}: expected a refusal (-32005), got {other:?}"),
    }
}

/// The call got past its gate: it succeeded, or failed for another reason than authority.
#[track_caller]
fn assert_admitted(outcome: &Result<Value, ErrorObject>, what: &str) {
    if let Err(error) = outcome {
        assert_ne!(
            error.code,
            codes::FORBIDDEN,
            "{what}: the user was refused: {}",
            error.message
        );
    }
}

/// A folder no environment may be given: the daemon's own data folder.
fn protected_folder(daemon: &Daemon) -> String {
    let dir = daemon.state.paths().data_dir().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    dir.display().to_string()
}

async fn new_environment(connection: &mut Connection, folder: &std::path::Path) -> String {
    let created = call(
        connection,
        "environments.create",
        json!({"name": "Work", "folders": [folder]}),
    )
    .await
    .expect("the environment is created");
    created["id"].as_str().unwrap().to_string()
}

async fn new_session(connection: &mut Connection, folder: &std::path::Path) -> String {
    let created = call(
        connection,
        SessionCreate::NAME,
        json!({"project_dir": folder}),
    )
    .await
    .expect("the session is created");
    created["session_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_session_scoped_harness_check_requires_an_open_session() {
    use imperium_protocol::methods::HarnessesCheck;

    let daemon = daemon();
    let mut desktop = user(&daemon);
    let project = tempfile::tempdir().unwrap();
    let session_id = new_session(&mut desktop, project.path()).await;
    let with_session = json!({"harness": "native", "session_id": session_id});

    let checked = call(&mut desktop, HarnessesCheck::NAME, with_session.clone())
        .await
        .expect("checking with an open session succeeds");
    assert_eq!(checked["ok"], true);

    call(
        &mut desktop,
        SessionControl::NAME,
        json!({"session_id": session_id, "action": "archive"}),
    )
    .await
    .expect("archiving closes the session");

    for invalid_id in [session_id.as_str(), "unknown-session"] {
        let error = call(
            &mut desktop,
            HarnessesCheck::NAME,
            json!({"harness": "native", "session_id": invalid_id}),
        )
        .await
        .expect_err("an explicit session must be open");
        assert_eq!(error.code, codes::SESSION_NOT_FOUND);
        assert!(error.message.contains("no open session"));
        assert!(error.message.contains(invalid_id));
    }

    let refused = call(&mut other(&daemon), HarnessesCheck::NAME, with_session).await;
    assert_refused(&refused, "checking a harness as a session sees it");

    let checked = call(
        &mut desktop,
        HarnessesCheck::NAME,
        json!({"harness": "native"}),
    )
    .await
    .expect("checking without a session succeeds");
    assert_eq!(checked["ok"], true);
}

// 1. environments.add_folder

#[tokio::test]
async fn only_the_user_adds_a_folder_to_an_environment() {
    let daemon = daemon();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let id = new_environment(&mut user(&daemon), one.path()).await;
    let params = json!({"id": id, "folder": two.path()});

    let refused = call(
        &mut other(&daemon),
        "environments.add_folder",
        params.clone(),
    )
    .await;
    assert_refused(&refused, "add_folder from a caller that is not the user");
    let env = daemon.state.environments().get(&id).unwrap();
    assert_eq!(env.folders.len(), 1, "nothing was added");

    let added = call(&mut user(&daemon), "environments.add_folder", params)
        .await
        .expect("the user adds a folder");
    assert_eq!(added["folders"].as_array().unwrap().len(), 2);
}

/// On a server the widening gate stays open (nobody can be told from a person there), so the
/// store's own check still keeps the protected folders out.
#[tokio::test]
async fn the_store_refuses_a_protected_folder_where_the_gate_stays_open() {
    let daemon = daemon_with(|settings| settings.daemon.server = true);
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut connection = other(&daemon);
    let id = new_environment(&mut connection, one.path()).await;

    let protected = protected_folder(&daemon);
    let refused = call(
        &mut connection,
        "environments.add_folder",
        json!({"id": id, "folder": protected}),
    )
    .await;
    assert_refused(&refused, "a protected folder on a server");
    assert_eq!(
        daemon.state.environments().get(&id).unwrap().folders.len(),
        1
    );

    let added = call(
        &mut connection,
        "environments.add_folder",
        json!({"id": id, "folder": two.path()}),
    )
    .await
    .expect("a plain folder is added");
    assert_eq!(added["folders"].as_array().unwrap().len(), 2);
}

#[test]
fn the_store_applies_a_guard_before_saving() {
    let daemon = daemon();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let envs = daemon.state.environments();
    let env = envs
        .create(imperium_protocol::methods::EnvironmentCreateParams {
            name: "Guarded".into(),
            folders: vec![one.path().display().to_string()],
            ..Default::default()
        })
        .unwrap();
    let refuse_all = |_: &str, _: &str| Some("no".to_string());
    let refused = envs.add_folder_stored(
        &env.id,
        &two.path().display().to_string(),
        Some(&refuse_all),
    );
    assert!(
        matches!(
            refused,
            Err(crate::environments::EnvironmentError::Refused(_))
        ),
        "{refused:?}"
    );
    assert_eq!(envs.get(&env.id).unwrap().folders.len(), 1);
    let allow_all = |_: &str, _: &str| None;
    let (_, _, added) = envs
        .add_folder_stored(&env.id, &two.path().display().to_string(), Some(&allow_all))
        .unwrap();
    assert!(added);
}

// 2. environments.create with folders, session.create with project_dir

#[tokio::test]
async fn a_caller_that_is_not_the_user_cannot_create_an_environment_on_a_protected_folder() {
    let daemon = daemon();
    let protected = protected_folder(&daemon);
    let before = daemon.state.environments().list().len();
    let refused = call(
        &mut other(&daemon),
        "environments.create",
        json!({"name": "Data", "folders": [protected], "temporary": true}),
    )
    .await;
    assert_refused(&refused, "environments.create on a protected folder");
    assert_eq!(
        daemon.state.environments().list().len(),
        before,
        "nothing was saved"
    );

    // A plain folder still works for that caller (the MCP harness's temporary environments).
    let plain = tempfile::tempdir().unwrap();
    let created = call(
        &mut other(&daemon),
        "environments.create",
        json!({"name": "Task", "folders": [plain.path()], "temporary": true}),
    )
    .await;
    assert_admitted(&created, "environments.create on a plain folder");
    assert!(created.is_ok(), "{created:?}");

    // And for the user.
    let mine = tempfile::tempdir().unwrap();
    new_environment(&mut user(&daemon), mine.path()).await;
}

#[tokio::test]
async fn a_caller_that_is_not_the_user_cannot_start_a_session_on_a_protected_folder() {
    let daemon = daemon();
    let protected = protected_folder(&daemon);
    let refused = call(
        &mut other(&daemon),
        SessionCreate::NAME,
        json!({"project_dir": protected, "temporary_environment": true}),
    )
    .await;
    assert_refused(&refused, "session.create on a protected folder");
    assert!(daemon.state.sessions().is_empty(), "no session started");

    let plain = tempfile::tempdir().unwrap();
    new_session(&mut other(&daemon), plain.path()).await;
    let mine = tempfile::tempdir().unwrap();
    new_session(&mut user(&daemon), mine.path()).await;
}

/// The server image's layout: `workspaces.root` is a folder of its own (`/workspaces`) in which the
/// user's projects lie beside the environments' working folders.
#[tokio::test]
async fn a_project_beside_the_working_folders_starts_a_session_and_their_memory_stays_closed() {
    let volume = tempfile::tempdir().unwrap();
    let root = volume.path().to_path_buf();
    let daemon = daemon_with(|settings| {
        settings.daemon.server = true;
        settings.workspaces.root = Some(root.clone());
    });
    assert_eq!(daemon.state.workspaces_root(), root);
    let (project, second) = (root.join("smoke"), root.join("second"));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    new_session(&mut other(&daemon), &project).await;
    let id = new_environment(&mut other(&daemon), &second).await;

    let own = root.join(&id);
    std::fs::create_dir_all(own.join("sessions")).unwrap();
    let data = std::path::PathBuf::from(protected_folder(&daemon));
    let config = daemon.state.paths().config_dir().to_path_buf();
    std::fs::create_dir_all(&config).unwrap();
    let running = daemon.state.sessions().len();
    for closed in [
        root.clone(),
        own.clone(),
        own.join("sessions"),
        project.join("..").join(&id),
        data,
        config,
    ] {
        let what = closed.display().to_string();
        let session = call(
            &mut other(&daemon),
            SessionCreate::NAME,
            json!({"project_dir": closed, "temporary_environment": true}),
        )
        .await;
        assert_refused(&session, &format!("session.create on {what}"));
        let environment = call(
            &mut other(&daemon),
            "environments.create",
            json!({"name": "Closed", "folders": [closed], "temporary": true}),
        )
        .await;
        assert_refused(&environment, &format!("environments.create on {what}"));
    }
    assert_eq!(daemon.state.sessions().len(), running, "no session started");
}

// 3. session.attach with a plain path

#[tokio::test]
async fn a_plain_path_is_copied_only_for_the_user() {
    let daemon = daemon();
    let project = tempfile::tempdir().unwrap();
    let id = new_session(&mut user(&daemon), project.path()).await;
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("notes.txt");
    std::fs::write(&file, "outside the session's folders").unwrap();
    let store = crate::attachments::store_dir(daemon.state.data_dir(), &id);
    let stored = || std::fs::read_dir(&store).map_or(0, Iterator::count);

    // Anyone else's path is a mention: held to the session's folders, so nothing is copied.
    let refused = call(
        &mut other(&daemon),
        SessionAttach::NAME,
        json!({"session_id": id, "path": file, "name": ""}),
    )
    .await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(stored(), 0, "nothing was copied into the session's store");

    // A file inside the session's folders is still attached for that caller.
    let inside = project.path().join("readme.txt");
    std::fs::write(&inside, "inside").unwrap();
    let mentioned = call(
        &mut other(&daemon),
        SessionAttach::NAME,
        json!({"session_id": id, "path": inside, "name": ""}),
    )
    .await
    .expect("a file inside the session's folders is attached");
    assert_eq!(mentioned["attachment"]["copied"], false);

    // The user's own path is copied as before.
    let attached = call(
        &mut user(&daemon),
        SessionAttach::NAME,
        json!({"session_id": id, "path": file, "name": ""}),
    )
    .await
    .expect("the user attaches a file from anywhere");
    assert_eq!(attached["attachment"]["copied"], true);
    assert_eq!(stored(), 1);
}

// 4. plugins

#[tokio::test]
async fn plugin_changes_that_widen_are_the_users() {
    let daemon = daemon();
    let calls = [
        (
            PluginsSetEnabled::NAME,
            json!({"name": "nope", "enabled": true}),
        ),
        (PluginsUpdate::NAME, json!({"name": "nope", "sha256": "00"})),
        (PluginsUninstall::NAME, json!({"name": "nope"})),
        (
            PluginsMarketplaceAdd::NAME,
            json!({"source": "/definitely/not/a/marketplace"}),
        ),
        (PluginsMarketplaceRemove::NAME, json!({"name": "nope"})),
    ];
    for (method, params) in &calls {
        let refused = call(&mut other(&daemon), method, params.clone()).await;
        assert_refused(&refused, method);
        let admitted = call(&mut user(&daemon), method, params.clone()).await;
        assert_admitted(&admitted, method);
    }
    // Switching a plugin off narrows: it stays open.
    let off = call(
        &mut other(&daemon),
        PluginsSetEnabled::NAME,
        json!({"name": "nope", "enabled": false}),
    )
    .await;
    assert_admitted(&off, "switching a plugin off");
}

// 5. destructive or spending calls

#[tokio::test]
async fn destructive_environment_calls_are_the_users() {
    let daemon = daemon();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut mine = user(&daemon);
    let id = new_environment(&mut mine, one.path()).await;
    call(
        &mut mine,
        "environments.add_folder",
        json!({"id": id, "folder": two.path()}),
    )
    .await
    .unwrap();
    let agent = call(
        &mut mine,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Helper"}),
    )
    .await
    .expect("the user adds an agent");
    let agent_id = agent["id"].as_str().unwrap().to_string();

    let remove_folder = json!({"id": id, "folder": two.path()});
    let agent_delete = json!({"environment_id": id, "agent_id": agent_id});
    let delete = json!({"id": id});
    let loosen = |field: &str, value: &str| {
        let mut params = json!({"environment_id": id, "agent_id": agent_id});
        params[field] = value.into();
        params
    };
    let mode = loosen("permission_mode", "auto");
    let effort = loosen("effort", "low");
    let role = loosen("role", "Other instructions.");
    let name = loosen("name", "Other");
    let runtime = json!({"id": id, "runtime": {"kind": "local"}});
    for (method, params) in [
        ("environments.agent_update", &role),
        ("environments.agent_update", &name),
        ("environments.update", &runtime),
        ("environments.agent_update", &mode),
        ("environments.agent_update", &effort),
        ("environments.remove_folder", &remove_folder),
        ("environments.agent_delete", &agent_delete),
        ("environments.delete", &delete),
    ] {
        let refused = call(&mut other(&daemon), method, params.clone()).await;
        assert_refused(&refused, method);
    }
    let env = daemon.state.environments().get(&id).expect("still there");
    assert_eq!((env.folders.len(), env.agents.len()), (2, 1));

    for (method, params) in [
        ("environments.remove_folder", &remove_folder),
        ("environments.agent_delete", &agent_delete),
        ("environments.delete", &delete),
    ] {
        call(&mut mine, method, params.clone())
            .await
            .unwrap_or_else(|error| panic!("{method}: {error:?}"));
    }
    assert!(daemon.state.environments().get(&id).is_none());
}

#[tokio::test]
async fn pausing_an_agent_is_open_and_resuming_it_is_the_users() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let mut mine = user(&daemon);
    let id = new_environment(&mut mine, folder.path()).await;
    let agent = call(
        &mut mine,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Helper"}),
    )
    .await
    .expect("the user adds an agent");
    let which = json!({"environment_id": id, "agent_id": agent["id"]});

    call(
        &mut other(&daemon),
        "environments.agent_pause",
        which.clone(),
    )
    .await
    .expect("pausing only takes rights away");
    for method in [
        "environments.agent_resume",
        "environments.agent_restart",
        "environments.agent_fresh_conversation",
        "environments.agent_restore",
    ] {
        let refused = call(&mut other(&daemon), method, which.clone()).await;
        assert_refused(&refused, method);
    }
}

#[tokio::test]
async fn archiving_rewinding_files_and_rejecting_a_hunk_are_the_users() {
    let daemon = daemon();
    let project = tempfile::tempdir().unwrap();
    let id = new_session(&mut user(&daemon), project.path()).await;

    let rewind_files = json!({"session_id": id, "checkpoint": 1, "mode": "files"});
    let rewind_both = json!({"session_id": id, "checkpoint": 1});
    let reject =
        json!({"session_id": id, "repo": ".", "path": "a", "hunk": "h", "action": "reject"});
    let archive = json!({"session_id": id, "action": "archive"});
    for (method, params) in [
        (SessionRewind::NAME, &rewind_files),
        (SessionRewind::NAME, &rewind_both),
        (SessionReviewHunk::NAME, &reject),
        (SessionControl::NAME, &archive),
    ] {
        let refused = call(&mut other(&daemon), method, params.clone()).await;
        assert_refused(&refused, method);
        // The user passes the gate (the checkpoint and hunk are made up, so these fail later).
        if method != SessionControl::NAME {
            let admitted = call(&mut user(&daemon), method, params.clone()).await;
            assert_admitted(&admitted, method);
        }
    }
    assert!(daemon.state.session(&id).is_some(), "not archived");

    // The narrow forms stay open.
    let conversation = call(
        &mut other(&daemon),
        SessionRewind::NAME,
        json!({"session_id": id, "checkpoint": 1, "mode": "conversation"}),
    )
    .await;
    assert_admitted(&conversation, "rewinding only the conversation");
    let accept = call(
        &mut other(&daemon),
        SessionReviewHunk::NAME,
        json!({"session_id": id, "repo": ".", "path": "a", "hunk": "h", "action": "accept"}),
    )
    .await;
    assert_admitted(&accept, "accepting a hunk");

    call(&mut user(&daemon), SessionControl::NAME, archive)
        .await
        .expect("the user archives the session");
    assert!(daemon.state.session(&id).is_none(), "archived");
}

#[tokio::test]
async fn acknowledging_untrusted_pull_request_content_is_the_users() {
    let daemon = daemon();
    let params = json!({
        "session_id": "nope",
        "url": "https://github.com/o/r/pull/1",
        "ack_untrusted": true,
    });
    let refused = call(
        &mut other(&daemon),
        PullRequestsSetMonitor::NAME,
        params.clone(),
    )
    .await;
    assert_refused(&refused, "ack_untrusted");
    let admitted = call(&mut user(&daemon), PullRequestsSetMonitor::NAME, params).await;
    assert_admitted(&admitted, "ack_untrusted");
    let plain = call(
        &mut other(&daemon),
        PullRequestsSetMonitor::NAME,
        json!({"session_id": "nope", "url": "https://github.com/o/r/pull/1", "auto_fix": false}),
    )
    .await;
    assert_admitted(&plain, "set_monitor without the acknowledgement");
}

#[tokio::test]
async fn model_and_initiative_calls_that_spend_are_the_users() {
    // Local models off: a download the user starts stops before it reaches the network.
    let daemon = daemon_with(|settings| settings.models.local.enabled = false);
    let calls = [
        (ModelTest::NAME, json!({"model": "nope"})),
        (ModelDownload::NAME, json!({"repo": "o/r"})),
        (ModelBench::NAME, json!({"model": "nope"})),
        (ModelTune::NAME, json!({"model": "nope"})),
        (ModelTuneCancel::NAME, json!({"run_id": "tune-1"})),
        (ModelUnload::NAME, json!({"model": "nope"})),
        (
            InitiativeReview::NAME,
            json!({"environment_id": "nope", "agent_id": "nope"}),
        ),
    ];
    for (method, params) in &calls {
        let refused = call(&mut other(&daemon), method, params.clone()).await;
        assert_refused(&refused, method);
        let admitted = call(&mut user(&daemon), method, params.clone()).await;
        assert_admitted(&admitted, method);
    }
}

/// A harness that is not the user may end the work it started (archive a session its own
/// connection created), and nothing else.
#[tokio::test]
async fn a_caller_archives_only_the_sessions_it_created() {
    let daemon = daemon();
    let (mine_dir, theirs_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let users = new_session(&mut user(&daemon), mine_dir.path()).await;
    let mut harness = other(&daemon);
    let own = new_session(&mut harness, theirs_dir.path()).await;

    let refused = call(
        &mut harness,
        SessionControl::NAME,
        json!({"session_id": users, "action": "archive"}),
    )
    .await;
    assert_refused(&refused, "archiving a session another connection created");
    // Another connection of the same kind cannot archive the harness's session either.
    let refused = call(
        &mut other(&daemon),
        SessionControl::NAME,
        json!({"session_id": own, "action": "archive"}),
    )
    .await;
    assert_refused(&refused, "archiving a session another connection created");

    call(
        &mut harness,
        SessionControl::NAME,
        json!({"session_id": own, "action": "archive"}),
    )
    .await
    .expect("the harness archives its own session");
    assert!(daemon.state.session(&own).is_none());
    assert!(daemon.state.session(&users).is_some());
}

// Evaluation sessions, WSL folders, the store's own guard and reclaimed sessions.

/// A connection that is not the user, standing in for the `imperium` command over loopback.
fn eval_caller(daemon: &Daemon) -> Connection {
    daemon.state.allow_eval_over_tcp();
    let mut connection = Connection::new(Arc::clone(&daemon.state));
    connection.handle_text(&request(
        1,
        Handshake::NAME,
        json!({
            "client": {"name": imperium_protocol::methods::EVAL_CLIENT, "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }),
    ));
    connection
}

fn eval_params(folder: &str, mode: Option<&str>) -> Value {
    let mut options = json!({"model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"}});
    if let Some(mode) = mode {
        options["permission_mode"] = json!(mode);
    }
    json!({"project_dir": folder, "options": options})
}

#[tokio::test]
async fn an_evaluation_session_is_gated_like_a_plain_one() {
    let daemon = daemon();
    let protected = protected_folder(&daemon);
    let before = daemon.state.environments().list().len();
    for method in ["session.eval_create", "session.prompt_preview"] {
        let refused = call(
            &mut eval_caller(&daemon),
            method,
            eval_params(&protected, None),
        )
        .await;
        assert_refused(&refused, &format!("{method} on a protected folder"));
    }
    assert_eq!(daemon.state.environments().list().len(), before);
    assert!(daemon.state.sessions().is_empty());

    // A plain folder with the default mode still runs; a widening mode is the user's own.
    let plain = tempfile::tempdir().unwrap();
    let plain_dir = plain.path().display().to_string();
    let admitted = call(
        &mut eval_caller(&daemon),
        "session.eval_create",
        eval_params(&plain_dir, None),
    )
    .await;
    assert_admitted(&admitted, "an evaluation session on a plain folder");
    for mode in ["full", "accept_edits"] {
        let refused = call(
            &mut eval_caller(&daemon),
            "session.eval_create",
            eval_params(&plain_dir, Some(mode)),
        )
        .await;
        assert_refused(&refused, &format!("an evaluation session in {mode} mode"));
    }
}

#[test]
fn a_wsl_mount_is_judged_as_the_windows_folder_it_is() {
    let daemon = daemon();
    let guard = crate::environment_access::protected_folder_guard(&daemon.state);
    assert!(
        guard("/mnt/c", "/mnt/c").is_some(),
        "a drive root is refused"
    );
    assert!(guard("/mnt/d/", "/mnt/d").is_some());
    assert!(guard("/srv/project", "/srv/project").is_none());
}

#[test]
fn the_store_judges_the_folder_it_keeps_for_a_bare_folder_and_a_run() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().display().to_string();
    let refuse_all = |_: &str, _: &str| Some("refused for the test".to_string());
    let before = daemon.state.environments().list().len();
    let marked = daemon
        .state
        .environments()
        .for_folder_marked(&path, true, Some(&refuse_all));
    assert!(matches!(
        marked,
        Err(crate::environments::EnvironmentError::Refused(_))
    ));
    let claimed = daemon
        .state
        .environments()
        .claim_for_run(&path, Some(&refuse_all));
    assert!(matches!(
        claimed,
        Err(crate::environments::EnvironmentError::Refused(_))
    ));
    assert_eq!(daemon.state.environments().list().len(), before);
}

#[tokio::test]
async fn a_harness_that_claimed_a_task_back_archives_it() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let mut first = other(&daemon);
    let created = call(
        &mut first,
        SessionCreate::NAME,
        json!({"project_dir": folder.path(), "temporary_environment": true,
               "release_on_idle": true}),
    )
    .await
    .expect("the session is created");
    let id = created["session_id"].as_str().unwrap().to_string();
    let claim = json!({"session_id": id, "action": "release_on_idle"});
    let archive = json!({"session_id": id, "action": "archive"});

    // While the creator is connected nobody else takes its task or ends it.
    let mut second = other(&daemon);
    let refused = call(&mut second, SessionControl::NAME, claim.clone()).await;
    assert_refused(&refused, "claiming a live connection's session");
    let refused = call(&mut second, SessionControl::NAME, archive.clone()).await;
    assert_refused(&refused, "archiving it");

    // Once the creator is gone (a reconnecting harness) the claim is open, and only the
    // claiming connection may then archive.
    drop(first);
    call(&mut second, SessionControl::NAME, claim)
        .await
        .expect("the claim is taken");
    let refused = call(&mut other(&daemon), SessionControl::NAME, archive.clone()).await;
    assert_refused(&refused, "archiving a session another connection claimed");
    call(&mut second, SessionControl::NAME, archive)
        .await
        .expect("the claiming connection archives its task");
}

#[tokio::test]
async fn a_bare_folder_found_as_a_widening_environment_is_the_users() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    call(
        &mut user(&daemon),
        "environments.create",
        json!({"name": "Wide", "folders": [folder.path()], "permissions": {"grants": [],
            "rules": [{"tool": "bash", "pattern": "*", "action": "allow"}]}}),
    )
    .await
    .expect("the environment is created with an allow rule");
    // The folder reached through a link: the environment the store finds is the one judged.
    let link = tempfile::tempdir().unwrap();
    let link_path = link.path().join("project");
    // Windows refuses a symbolic link without a privilege: a junction, which needs none, then.
    #[cfg(windows)]
    let symlinked = std::os::windows::fs::symlink_dir(folder.path(), &link_path).is_ok();
    #[cfg(not(windows))]
    let symlinked = false;
    assert!(
        symlinked || crate::plugin_records::make_link(folder.path(), &link_path),
        "no link to the folder could be made"
    );
    let refused = call(
        &mut other(&daemon),
        SessionCreate::NAME,
        json!({"project_dir": link_path}),
    )
    .await;
    assert_refused(
        &refused,
        "a session in a widening environment found by link",
    );
    assert!(daemon.state.sessions().is_empty());
}

// Evaluation sessions over SSH: their options are open to a person logged in from another machine,
// and nothing else is. The process table and the SSH client's address are the test's own.

use crate::peer::testing::{COMMAND, FakeMachine, pretend};

const REMOTE: Option<&[&str]> = Some(&["203.0.113.7"]);

/// The `imperium` command on the local socket, as the process [`COMMAND`] of a [`FakeMachine`].
fn command(daemon: &Daemon) -> Connection {
    let mut connection = Connection::new(Arc::clone(&daemon.state)).with_peer(Some((COMMAND, 0)));
    connection.handle_text(&request(
        1,
        Handshake::NAME,
        json!({
            "client": {"name": imperium_protocol::methods::EVAL_CLIENT, "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }),
    ));
    connection
}

/// `session.eval_create` in `folder` with each option that widens the run.
fn widening_evals(folder: &std::path::Path) -> Vec<(&'static str, Value)> {
    [
        ("permission_mode", json!("full")),
        ("permission_mode", json!("accept_edits")),
        ("harness", json!("quaestor")),
        ("agent", json!("reviewer")),
        ("plugin_dirs", json!([folder])),
    ]
    .into_iter()
    .map(|(option, value)| {
        let mut params = eval_params(&folder.display().to_string(), None);
        params["options"][option] = value;
        (option, params)
    })
    .collect()
}

#[tokio::test]
async fn a_person_over_ssh_from_another_machine_gives_an_evaluation_its_options() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let _machine = pretend(FakeMachine::over_ssh(REMOTE));
    for (option, params) in widening_evals(folder.path()) {
        for method in ["session.eval_create", "session.prompt_preview"] {
            // A mode is judged by the gate alone; the rest is looked up after it.
            if method == "session.prompt_preview" && option == "permission_mode" {
                continue;
            }
            let admitted = call(&mut command(&daemon), method, params.clone()).await;
            assert_admitted(&admitted, &format!("{method} with {option}"));
        }
    }
    let full = eval_params(&folder.path().display().to_string(), Some("full"));
    let created = call(&mut command(&daemon), "session.eval_create", full).await;
    assert!(created.is_ok(), "{created:?}");

    // A protected folder stays closed to it.
    let protected = eval_params(&protected_folder(&daemon), Some("full"));
    let refused = call(&mut command(&daemon), "session.eval_create", protected).await;
    assert_refused(&refused, "a protected folder over SSH");
}

/// `--escalation` is the user's own call, as binding it in the config is.
#[tokio::test]
async fn only_the_users_own_process_lets_an_evaluation_escalate() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let mut params = eval_params(&folder.path().display().to_string(), None);
    params["escalation"] = json!(true);
    {
        let _machine = pretend(FakeMachine::over_ssh(Some(&["127.0.0.1"])));
        let refused = call(&mut command(&daemon), "session.eval_create", params.clone()).await;
        // Refused as the `escalation.*` settings are.
        let code = refused.as_ref().err().map(|error| error.code);
        assert_eq!(code, Some(codes::USER_ONLY_SETTING), "{refused:?}");
    }
    {
        // The SSH exception of an evaluation's options does not cover it.
        let _machine = pretend(FakeMachine::over_ssh(REMOTE));
        let refused = call(&mut command(&daemon), "session.eval_create", params.clone()).await;
        let code = refused.as_ref().err().map(|error| error.code);
        assert_eq!(code, Some(codes::USER_ONLY_SETTING), "{refused:?}");
    }
    let _machine = pretend(FakeMachine::at_the_terminal());
    let created = call(&mut command(&daemon), "session.eval_create", params).await;
    assert!(created.is_ok(), "{created:?}");
}

#[tokio::test]
async fn an_evaluations_options_are_refused_to_every_other_ssh_session() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    for (what, machine) in [
        ("loopback", FakeMachine::over_ssh(Some(&["127.0.0.1"]))),
        ("IPv6 loopback", FakeMachine::over_ssh(Some(&["::1"]))),
        ("own address", FakeMachine::over_ssh(Some(&["192.0.2.1"]))),
        ("unknown client", FakeMachine::over_ssh(None)),
        // On Windows the system does not show which connection is the session's own.
        (
            "one local connection beside it",
            FakeMachine::over_ssh(Some(&["203.0.113.7", "127.0.0.1"])),
        ),
        (
            "administrator on Windows",
            FakeMachine::over_ssh(REMOTE).unreadable(),
        ),
        ("marked", FakeMachine::over_ssh(REMOTE).marked()),
        ("forwarded", FakeMachine::over_ssh(REMOTE).forwarded()),
        // The app's Terminal pane: its shell carries the mark.
        ("terminal pane", FakeMachine::at_the_terminal().marked()),
    ] {
        let _machine = pretend(machine);
        for (option, params) in widening_evals(folder.path()) {
            let refused = call(&mut command(&daemon), "session.eval_create", params).await;
            assert_refused(&refused, &format!("{option}, {what}"));
            let message = refused.unwrap_err().message;
            for part in [
                "from your own terminal on this machine, or in an SSH session",
                // Logins from another machine that are refused all the same, and the way out.
                "a process with more privileges than the daemon, such as an administrator's SSH \
                 session on Windows (use an account that is not an administrator, or this \
                 machine's own unelevated terminal)",
                "on Windows every SSH session is refused while one from this machine is open",
                "from an IPv6 link-local address (connect to another address)",
            ] {
                assert!(
                    message.contains(part),
                    "it says what to do instead ({part}): {message}"
                );
            }
        }
        let plain = eval_params(&folder.path().display().to_string(), None);
        let admitted = call(&mut command(&daemon), "session.eval_create", plain).await;
        assert_admitted(&admitted, &format!("no option, {what}"));
    }
}

/// The other calls that are the user's keep refusing a login that may give an evaluation its
/// options, and still take the same command from this machine's terminal.
#[tokio::test]
async fn nothing_but_an_evaluation_is_opened_to_a_person_over_ssh() {
    let daemon = daemon();
    let (project, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let session = new_session(&mut user(&daemon), project.path()).await;
    let calls = [
        (
            SessionCreate::NAME,
            json!({"project_dir": second.path(), "mode": "chat"}),
        ),
        (
            SessionCreate::NAME,
            json!({"project_dir": second.path(), "harness": "quaestor"}),
        ),
        (
            SessionControl::NAME,
            json!({"session_id": session, "action": "set_mode", "mode": "chat"}),
        ),
        (
            SessionControl::NAME,
            json!({"session_id": session, "action": "set_permission_mode",
                   "permission_mode": "full"}),
        ),
        (
            ConfigSet::NAME,
            json!({"key": "permissions.mode", "value": "full"}),
        ),
        (
            "permissions.add_rule",
            json!({"rule": {"tool": "bash", "pattern": "*", "action": "allow"}}),
        ),
        (
            SessionRespond::NAME,
            json!({"session_id": session, "request_id": 1, "decision": "allow"}),
        ),
        (PhoneDevices::NAME, json!({})),
    ];
    for (method, params) in &calls {
        let what = format!("{method} {params}");
        {
            let _machine = pretend(FakeMachine::over_ssh(REMOTE));
            let refused = call(&mut command(&daemon), method, params.clone()).await;
            assert_refused(&refused, &what);
        }
        let _machine = pretend(FakeMachine::at_the_terminal());
        let admitted = call(&mut command(&daemon), method, params.clone()).await;
        assert_admitted(&admitted, &what);
    }
}

/// On a server the gate of an evaluation's options stays open to every token holder and the
/// user-only calls stay closed to all, wherever the SSH session comes from. The paired phones
/// alone are also the server operator's, from the server's own shell and never an agent's.
#[tokio::test]
async fn a_server_judges_no_ssh_session() {
    let daemon = daemon_with(|settings| settings.daemon.server = true);
    let folder = tempfile::tempdir().unwrap();
    for clients in [REMOTE, Some(&["127.0.0.1"][..]), None] {
        let _machine = pretend(FakeMachine::over_ssh(clients));
        for (option, params) in widening_evals(folder.path()) {
            let admitted = call(&mut command(&daemon), "session.eval_create", params).await;
            assert_admitted(&admitted, &format!("{option} on a server, {clients:?}"));
        }
        let refused = call(&mut command(&daemon), "api.set", json!({"enabled": true})).await;
        assert_refused(&refused, "a user-only call on a server");
        let listed = call(&mut command(&daemon), PhoneDevices::NAME, json!({})).await;
        assert_admitted(&listed, "the operator lists the phones");
    }
    let _machine = pretend(FakeMachine::over_ssh(REMOTE).marked());
    let refused = call(&mut command(&daemon), PhoneDevices::NAME, json!({})).await;
    assert_refused(&refused, "an agent's command lists the phones of a server");
}

// session bundles

fn bundle_calls() -> [(&'static str, Value); 3] {
    [
        (
            SessionBundle::NAME,
            json!({"session_id": "none", "dry_run": true}),
        ),
        (
            SessionBundleRead::NAME,
            json!({"name": "a.imperium-session", "offset": 0, "len": 1}),
        ),
        (
            SessionBundleRemove::NAME,
            json!({"name": "a.imperium-session"}),
        ),
    ]
}

#[tokio::test]
async fn a_bundle_is_refused_over_loopback_tcp() {
    let daemon = daemon();
    for (method, params) in bundle_calls() {
        let refused = call(&mut other(&daemon), method, params).await;
        assert_refused(&refused, method);
    }
}

#[tokio::test]
async fn a_bundle_is_refused_to_a_process_an_agent_started_and_not_to_the_user() {
    let daemon = daemon();
    for (method, params) in bundle_calls() {
        {
            let _machine = pretend(FakeMachine::at_the_terminal().marked());
            let refused = call(&mut command(&daemon), method, params.clone()).await;
            assert_refused(&refused, method);
        }
        let _machine = pretend(FakeMachine::at_the_terminal());
        let admitted = call(&mut command(&daemon), method, params).await;
        assert_admitted(&admitted, method);
    }
}

/// Its scopes hold none of the methods (`tests/phone.rs`); the gate refuses it even if they did,
/// on a server too.
#[tokio::test]
async fn a_bundle_is_refused_to_a_paired_phone() {
    for server in [false, true] {
        let daemon = daemon_with(|settings| settings.daemon.server = server);
        let allowed = std::iter::once(Handshake::NAME)
            .chain(bundle_calls().map(|(method, _)| method))
            .collect();
        let mut phone = handshaken(Connection::restricted(Arc::clone(&daemon.state), allowed));
        for (method, params) in bundle_calls() {
            let refused = call(&mut phone, method, params).await;
            assert_refused(&refused, method);
        }
    }
}

#[tokio::test]
async fn a_bundle_is_open_to_a_token_holder_over_the_remote_tls_listener() {
    let daemon = daemon();
    let mut remote = handshaken(Connection::new(Arc::clone(&daemon.state)).over_remote_tls());
    for (method, params) in bundle_calls() {
        let admitted = call(&mut remote, method, params).await;
        assert_admitted(&admitted, method);
    }
    // The listener opens nothing else that is the user's own.
    let refused = call(&mut remote, PhoneDevices::NAME, json!({})).await;
    assert_refused(&refused, PhoneDevices::NAME);
}

/// On a server an agent's command cannot be told from a person, so it passes too.
#[tokio::test]
async fn a_bundle_is_open_to_a_token_holder_on_a_server() {
    let daemon = daemon_with(|settings| settings.daemon.server = true);
    for (method, params) in bundle_calls() {
        let admitted = call(&mut other(&daemon), method, params).await;
        assert_admitted(&admitted, method);
    }
}

/// What `imperium env agent` widens with is refused to an agent's shell (PERSIST-28); `pause` is
/// open (above).
#[tokio::test]
async fn the_cli_agent_changes_that_widen_are_the_users() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let mut mine = user(&daemon);
    let id = new_environment(&mut mine, folder.path()).await;
    let agent = call(
        &mut mine,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Helper"}),
    )
    .await
    .expect("the user adds an agent");
    let which = json!({"environment_id": id, "agent_id": agent["id"]});

    for (method, params) in [
        (
            "environments.agent_update",
            json!({"environment_id": id, "agent_id": agent["id"], "permission_mode": "full"}),
        ),
        (
            "environments.agent_note_write",
            json!({"environment_id": id, "agent_id": agent["id"], "text": "x"}),
        ),
        ("environments.agent_notes_clear", which.clone()),
    ] {
        let refused = call(&mut other(&daemon), method, params).await;
        assert_refused(&refused, method);
    }
    if let Some(session_id) = agent["session_id"].as_str() {
        let send = json!({"session_id": session_id, "text": "do it"});
        let refused = call(&mut other(&daemon), "session.send", send).await;
        assert_refused(&refused, "session.send");
    }
}

#[tokio::test]
async fn an_ask_rule_that_replaces_a_saved_deny_is_the_users() {
    let daemon = daemon();
    let mut mine = user(&daemon);
    let rule = |action: &str| json!({"rule": {"tool": "run_command", "pattern": "make *", "action": action}});
    call(&mut mine, "permissions.add_rule", rule("deny"))
        .await
        .expect("the user denies it");
    let refused = call(&mut other(&daemon), "permissions.add_rule", rule("ask")).await;
    assert_refused(&refused, "permissions.add_rule");
    call(&mut mine, "permissions.add_rule", rule("ask"))
        .await
        .expect("the user may soften it");
}

#[tokio::test]
async fn a_session_that_runs_without_asking_is_steered_by_the_user_alone() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let mut mine = user(&daemon);
    let session = new_session(&mut mine, folder.path()).await;
    call(
        &mut mine,
        "session.control",
        json!({"session_id": session, "action": "set_permission_mode", "permission_mode": "full"}),
    )
    .await
    .expect("the user chooses full");
    for (method, params) in [
        (
            "session.send",
            json!({"session_id": session, "text": "go on"}),
        ),
        (
            "workflows.run",
            json!({"session_id": session, "workflow": "std:none"}),
        ),
    ] {
        let refused = call(&mut other(&daemon), method, params).await;
        assert_refused(&refused, method);
    }
}

#[tokio::test]
async fn a_paired_phone_that_may_send_keeps_sending_in_a_mode_that_does_not_ask() {
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let mut mine = user(&daemon);
    let session = new_session(&mut mine, folder.path()).await;
    let send = json!({"session_id": session, "text": "go on"});
    for mode in ["accept_edits", "auto", "full"] {
        call(
            &mut mine,
            "session.control",
            json!({"session_id": session, "action": "set_permission_mode", "permission_mode": mode}),
        )
        .await
        .expect("the user chooses the mode");
        let mut phone = handshaken(Connection::restricted(
            Arc::clone(&daemon.state),
            vec![Handshake::NAME, "session.send"],
        ));
        let sent = call(&mut phone, "session.send", send.clone()).await;
        assert_admitted(&sent, &format!("a paired phone in {mode}"));
        let refused = call(&mut other(&daemon), "session.send", send.clone()).await;
        assert_refused(&refused, &format!("a token holder in {mode}"));
    }
}

// runs and messages that would go on in a mode that asks nobody

/// Without a starting session a run takes the default mode with the caller's own words, so in a
/// mode that runs calls unasked only the user starts one. Stopping a run stays open.
#[tokio::test]
async fn a_run_without_a_starter_in_an_unasked_mode_is_the_users() {
    let daemon =
        daemon_with(|settings| settings.permissions.mode = imperium_api::PermissionMode::Full);
    let project = tempfile::tempdir().unwrap();
    let params = json!({"workflow": "none", "project_dir": project.path()});
    // The built-in Home environment is there from the start.
    let ids = || -> Vec<String> {
        let all = daemon.state.environments().list();
        all.into_iter().map(|env| env.id).collect()
    };
    let before = ids();
    let refused = call(&mut other(&daemon), "workflows.run", params.clone()).await;
    assert_refused(&refused, "a run in full mode");
    assert_eq!(
        ids(),
        before,
        "the folder's temporary environment is not left"
    );
    let admitted = call(&mut user(&daemon), "workflows.run", params).await;
    assert_admitted(&admitted, "the user's own run");
    let stopped = call(
        &mut other(&daemon),
        "workflows.stop",
        json!({"session_id": "none"}),
    )
    .await;
    assert_admitted(&stopped, "stopping only narrows");
}

/// A turn's cap sets the mode to `ask` and gives it back when the turn ends: what is queued
/// meanwhile runs in the mode given back, so the gate goes on judging that one.
#[tokio::test]
async fn a_capped_turn_does_not_open_a_full_mode_session() {
    let daemon = daemon();
    let project = tempfile::tempdir().unwrap();
    let created = call(
        &mut user(&daemon),
        "session.create",
        json!({"project_dir": project.path()}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    let session = daemon.state.session(&id).unwrap();
    session.set_permission_mode(imperium_api::PermissionMode::Full);
    let cap = crate::permissions::TurnCap::apply(&session).unwrap();
    assert_eq!(session.permission_mode(), imperium_api::PermissionMode::Ask);
    assert!(daemon.state.session_reaches_further(&id));
    let refused = call(
        &mut other(&daemon),
        "session.send",
        json!({"session_id": id, "text": "go", "mode": "queue"}),
    )
    .await;
    assert_refused(&refused, "a message queued behind a capped turn");
    drop(cap);
    session.set_permission_mode(imperium_api::PermissionMode::Default);
    assert!(!daemon.state.session_reaches_further(&id));
}

/// What an agent starts takes the agent's own fixed mode where that is the stricter one.
#[test]
fn a_launched_session_keeps_the_agents_fixed_mode() {
    use imperium_api::PermissionMode::{Ask, Default};
    let daemon = daemon();
    let folder = tempfile::tempdir().unwrap();
    let (env, _) = daemon
        .state
        .environments()
        .for_folder_marked(&folder.path().to_string_lossy(), true, None)
        .unwrap();
    let environments = daemon.state.environments();
    let agent = environments.add_agent(&env.id, "Planner", None).unwrap();
    let mode =
        || crate::project_agent::launched_mode(&daemon.state, Some(&env.id), Some(&agent.id));
    for (fixed, launched) in [("ask", Ask), ("full", Default), ("accept_edits", Default)] {
        environments
            .set_agent_run_settings(&env.id, &agent.id, Some(Some(fixed.into())), None)
            .unwrap();
        assert_eq!(mode().unwrap(), launched, "{fixed}");
    }
}
