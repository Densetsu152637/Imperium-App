//! Temporary environments (protocol 0.110): an environment the MCP harness makes for an agent's
//! task is deleted, its record only, when the last session in it is archived or deleted, and at
//! the daemon's start when none is left. The user's own environments are never deleted, and no
//! file or folder is ever touched.

use std::path::Path;
use std::sync::Arc;

use imperium_config::{MemorySecrets, Paths};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use serde_json::{Value, json};

fn daemon(home: &Path) -> Arc<DaemonState> {
    let settings = crate::common::config::default_settings();
    DaemonState::with_secrets(
        Paths::under(home),
        settings,
        None,
        Arc::new(MemorySecrets::new()),
    )
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    // These tests drive the daemon as the user would.
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 110}}),
    );
    connection
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Value {
    try_call(connection, method, params).unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn try_call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let Response { outcome, .. } = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        // A deferred reply (archiving waits on git and the disk): waited for here.
        (None, Some(deferred)) => tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(tokio::time::timeout(
                std::time::Duration::from_secs(30),
                deferred,
            ))
        })
        .expect("the reply arrives within 30 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(format!("{error:?}")),
    }
}

fn environment(connection: &mut Connection, id: &str) -> Option<Value> {
    call(connection, "environments.list", json!({}))["environments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|env| env["id"] == id)
        .cloned()
}

/// A folder with a file in it, to show nothing is touched.
fn project() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("keep.txt"), "mine\n").unwrap();
    folder
}

fn untouched(folder: &tempfile::TempDir) {
    assert_eq!(
        std::fs::read_to_string(folder.path().join("keep.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
}

fn start_in_dir(connection: &mut Connection, folder: &tempfile::TempDir) -> (String, String) {
    let created = call(
        connection,
        "session.create",
        json!({"project_dir": folder.path(), "temporary_environment": true}),
    );
    (
        created["session_id"].as_str().unwrap().to_string(),
        created["environment_id"].as_str().unwrap().to_string(),
    )
}

fn start_in(connection: &mut Connection, environment: &str) -> String {
    call(
        connection,
        "session.create",
        json!({"environment_id": environment}),
    )["session_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn archive(connection: &mut Connection, session: &str) {
    call(
        connection,
        "session.control",
        json!({"session_id": session, "action": "archive"}),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_dir_start_makes_a_temporary_environment_that_ends_with_its_session() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (session, env) = start_in_dir(&mut connection, &folder);
    let listed = environment(&mut connection, &env).expect("listed while the task runs");
    assert_eq!(listed["temporary"], true);

    archive(&mut connection, &session);
    assert!(environment(&mut connection, &env).is_none(), "deleted");
    untouched(&folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_last_session_removes_the_temporary_environment_too() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (session, env) = start_in_dir(&mut connection, &folder);
    // The RPC is the user's own process only; the daemon's own deletion is what is tested.
    state.delete_session(&session, false).unwrap();
    assert!(environment(&mut connection, &env).is_none());
    untouched(&folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_environment_another_live_session_uses_survives_until_the_last_ends() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (first, env) = start_in_dir(&mut connection, &folder);
    let second = start_in(&mut connection, &env);
    archive(&mut connection, &first);
    assert!(
        environment(&mut connection, &env).is_some(),
        "another session still uses it"
    );
    archive(&mut connection, &second);
    assert!(environment(&mut connection, &env).is_none());
    untouched(&folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_users_environment_is_never_removed() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let mine = call(
        &mut connection,
        "environments.create",
        json!({"name": "mine", "folders": [folder.path()]}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        environment(&mut connection, &mine).unwrap()["temporary"],
        false
    );

    // Starting by its folder uses it as it is, even when the start asks for a temporary one.
    let (by_dir, env) = start_in_dir(&mut connection, &folder);
    assert_eq!(env, mine);
    let by_id = start_in(&mut connection, &mine);
    archive(&mut connection, &by_dir);
    archive(&mut connection, &by_id);
    assert_eq!(
        environment(&mut connection, &mine).unwrap()["temporary"],
        false
    );

    // It cannot be made deletable afterwards either, and Home stays.
    let refused = try_call(
        &mut connection,
        "environments.update",
        json!({"id": mine, "temporary": true}),
    );
    assert!(refused.is_err());
    assert!(environment(&mut connection, "home").is_some());
    untouched(&folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_environment_the_user_keeps_stays() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (session, env) = start_in_dir(&mut connection, &folder);
    let kept = call(
        &mut connection,
        "environments.update",
        json!({"id": env, "temporary": false}),
    );
    assert_eq!(kept["temporary"], false);
    archive(&mut connection, &session);
    assert!(environment(&mut connection, &env).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_start_sweep_removes_orphaned_temporary_environments_only() {
    let home = tempfile::tempdir().unwrap();
    let (orphan_folder, busy_folder, mine_folder) = (project(), project(), project());
    let made = |connection: &mut Connection, name: &str, folder: &tempfile::TempDir, temp| {
        call(
            connection,
            "environments.create",
            json!({"name": name, "folders": [folder.path()], "temporary": temp}),
        )["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (orphan, busy, mine) = {
        let state = daemon(home.path());
        let mut connection = connect(&state);
        // A task whose daemon died with no session left in its environment.
        let orphan = made(&mut connection, "orphan", &orphan_folder, true);
        let mine = made(&mut connection, "mine", &mine_folder, false);
        // One with a session that is still live.
        let (_session, busy) = start_in_dir(&mut connection, &busy_folder);
        (orphan, busy, mine)
    };
    // The next daemon resumes the live session, then sweeps.
    let state = daemon(home.path());
    state.resume_sessions();
    assert_eq!(state.sweep_temporary_environments(), 1);
    let mut connection = connect(&state);
    assert!(environment(&mut connection, &orphan).is_none(), "swept");
    assert!(
        environment(&mut connection, &busy).is_some(),
        "has a session"
    );
    assert!(environment(&mut connection, &mine).is_some(), "the user's");
    for folder in [&orphan_folder, &busy_folder, &mine_folder] {
        untouched(folder);
    }
    // The removal was saved: it stays gone at the next start.
    let state = daemon(home.path());
    state.resume_sessions();
    assert_eq!(state.sweep_temporary_environments(), 0);
    let mut connection = connect(&state);
    assert!(environment(&mut connection, &orphan).is_none());
    assert!(environment(&mut connection, &busy).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_failed_to_start_leaves_no_temporary_environment() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let missing = home.path().join("no-such-folder");
    let refused = try_call(
        &mut connection,
        "session.create",
        json!({"project_dir": missing, "temporary_environment": true}),
    );
    assert!(refused.is_err());
    let listed = call(&mut connection, "environments.list", json!({}));
    assert_eq!(listed["environments"].as_array().unwrap().len(), 1, "Home");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_temporary_environment_is_the_users_and_stays() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (session, env) = start_in_dir(&mut connection, &folder);
    let renamed = call(
        &mut connection,
        "environments.update",
        json!({"id": env, "name": "My renamed task"}),
    );
    assert_eq!(renamed["temporary"], false, "an edit keeps it: {renamed}");
    archive(&mut connection, &session);
    let kept = environment(&mut connection, &env).expect("the user's edit kept it");
    assert_eq!(kept["name"], "My renamed task");
    untouched(&folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_unarchived_after_its_environment_was_deleted_resumes_on_its_folders() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (session, env) = start_in_dir(&mut connection, &folder);
    archive(&mut connection, &session);
    assert!(environment(&mut connection, &env).is_none(), "deleted");

    call(
        &mut connection,
        "session.control",
        json!({"session_id": session, "action": "unarchive"}),
    );
    let listed = call(&mut connection, "session.list", json!({}));
    let row = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session_id"] == session.as_str())
        .expect("the session is back");
    assert_eq!(row["archived"], false, "{row}");
    untouched(&folder);
}

/// A session starting in a temporary environment while the sweep of its last other session
/// runs: either the session is registered and the environment stays, or the start is refused
/// because the environment was already gone. Never a session without its environment.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_racing_the_sweep_never_leaves_a_session_without_its_environment() {
    use imperium_core::SessionOptions;
    let options = || SessionOptions {
        may_wait_for_model: true,
        ..SessionOptions::default()
    };
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    for round in 0..25 {
        let env = state
            .environments()
            .create(imperium_protocol::methods::EnvironmentCreateParams {
                name: format!("race {round}"),
                folders: vec![folder.path().to_string_lossy().into_owned()],
                temporary: Some(true),
                ..Default::default()
            })
            .unwrap()
            .id;
        let (first, _events) = state.create_in_environment(&env, None, options()).unwrap();
        let first = first.id().to_string();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let starter = {
            let (state, env, barrier) = (Arc::clone(&state), env.clone(), Arc::clone(&barrier));
            tokio::task::spawn_blocking(move || {
                barrier.wait();
                state
                    .create_in_environment(&env, None, options())
                    .map(|(session, _)| session.id().to_string())
            })
        };
        tokio::task::block_in_place(|| {
            barrier.wait();
            state.archive(&first).unwrap();
        });
        match starter.await.unwrap() {
            Ok(second) => {
                assert!(
                    state.environments().get(&env).is_some(),
                    "round {round}: session {second} lost its environment"
                );
                state.archive(&second).unwrap();
                assert!(state.environments().get(&env).is_none(), "round {round}");
            }
            Err(_) => assert!(state.environments().get(&env).is_none(), "round {round}"),
        }
    }
    untouched(&folder);
}

// Release on idle: a task whose caller is gone ends when its session has nothing left to do ---

/// A model that answers `slow` after a second and anything else at once.
async fn slow_model() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let said = body["messages"]
            .as_array()
            .and_then(|messages| messages.last())
            .and_then(|message| message["content"].as_str())
            .unwrap_or_default()
            .to_string();
        if said == "slow" {
            tokio::time::sleep(std::time::Duration::from_millis(1_000)).await;
        }
        let chunk = json!({"choices": [{"delta": {"content": "ok"}}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

fn daemon_with_model(home: &Path, url: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false"
    );
    let settings = crate::common::config::settings(config);
    let state = DaemonState::with_secrets(
        Paths::under(home),
        settings,
        None,
        Arc::new(MemorySecrets::new()),
    );
    state.set_release_grace(std::time::Duration::from_millis(100));
    state
}

fn start_released(connection: &mut Connection, folder: &tempfile::TempDir) -> (String, String) {
    let created = call(
        connection,
        "session.create",
        json!({
            "project_dir": folder.path(),
            "temporary_environment": true,
            "release_on_idle": true
        }),
    );
    (
        created["session_id"].as_str().unwrap().to_string(),
        created["environment_id"].as_str().unwrap().to_string(),
    )
}

fn is_archived(connection: &mut Connection, session: &str) -> bool {
    call(connection, "session.list", json!({}))["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session_id"] == session)
        .is_some_and(|row| row["archived"] == true)
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_working_session_is_archived_when_its_turn_ends_after_its_caller_is_gone() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let url = slow_model().await;
    let state = daemon_with_model(home.path(), &url);
    let mut watcher = connect(&state);
    let mut caller = connect(&state);
    let (session, env) = start_released(&mut caller, &folder);
    call(
        &mut caller,
        "session.send",
        json!({"session_id": session, "text": "slow"}),
    );
    let live = state.session(&session).unwrap();
    until("the turn to start", || {
        live.status().0 == imperium_protocol::session::SessionStatus::Working
    })
    .await;

    // The caller goes away (killed, say) with the turn still running.
    drop(caller);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !is_archived(&mut watcher, &session),
        "a running turn is not cut short"
    );
    assert!(environment(&mut watcher, &env).is_some());

    // The turn ends: the daemon archives the session, and the environment record goes with it.
    until("the session to be archived", || {
        is_archived(&mut watcher, &session)
    })
    .await;
    until("the environment record to go", || {
        environment(&mut watcher, &env).is_none()
    })
    .await;
    untouched(&folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_session_is_archived_after_its_caller_is_gone_but_not_while_another_holds_it() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let other_folder = project();
    let url = slow_model().await;
    let state = daemon_with_model(home.path(), &url);
    let mut watcher = connect(&state);

    // One whose caller is gone.
    let mut caller = connect(&state);
    let (gone, gone_env) = start_released(&mut caller, &folder);
    // One a connection that connected again claimed before the grace ran out.
    let mut first = connect(&state);
    let (claimed, claimed_env) = start_released(&mut first, &other_folder);
    let mut second = connect(&state);
    call(
        &mut second,
        "session.control",
        json!({"session_id": claimed, "action": "release_on_idle"}),
    );
    drop(caller);
    drop(first);

    until("the orphaned session to be archived", || {
        is_archived(&mut watcher, &gone)
    })
    .await;
    until("the environment record to go", || {
        environment(&mut watcher, &gone_env).is_none()
    })
    .await;
    assert!(!is_archived(&mut watcher, &claimed), "claimed again");
    assert!(environment(&mut watcher, &claimed_env).is_some());

    // The claiming connection ends too: now it is released.
    drop(second);
    until("the claimed session to be archived", || {
        is_archived(&mut watcher, &claimed)
    })
    .await;
    until("the environment record to go", || {
        environment(&mut watcher, &claimed_env).is_none()
    })
    .await;
    untouched(&folder);
    untouched(&other_folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_in_the_users_environment_is_not_released() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let url = slow_model().await;
    let state = daemon_with_model(home.path(), &url);
    let mut watcher = connect(&state);
    let mut caller = connect(&state);
    let mine = call(
        &mut caller,
        "environments.create",
        json!({"name": "mine", "folders": [folder.path()]}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let session = call(
        &mut caller,
        "session.create",
        json!({"environment_id": mine, "release_on_idle": true}),
    )["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    drop(caller);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!is_archived(&mut watcher, &session));
    assert!(environment(&mut watcher, &mine).is_some());
}

fn idle(state: &Arc<DaemonState>, session: &str) -> bool {
    state
        .session(session)
        .is_some_and(|live| live.status().0 == imperium_protocol::session::SessionStatus::Idle)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unarchived_released_session_stays_while_its_environment_lives() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let url = slow_model().await;
    let state = daemon_with_model(home.path(), &url);
    let mut user = connect(&state);
    let mut caller = connect(&state);
    let (session, env) = start_released(&mut caller, &folder);
    // A sibling keeps the temporary environment alive.
    let _sibling = start_in(&mut user, &env);
    drop(caller);
    until("the session to be archived", || {
        is_archived(&mut user, &session)
    })
    .await;
    assert!(environment(&mut user, &env).is_some());

    call(
        &mut user,
        "session.control",
        json!({"session_id": session, "action": "unarchive"}),
    );
    // Well past the grace: the user took it over, so it is not released again.
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(!is_archived(&mut user, &session));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_from_someone_but_the_owner_keeps_an_orphaned_session() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let url = slow_model().await;
    let state = daemon_with_model(home.path(), &url);
    state.set_release_grace(std::time::Duration::from_millis(1_500));
    let mut user = connect(&state);
    let mut caller = connect(&state);
    let (session, _env) = start_released(&mut caller, &folder);
    drop(caller);
    call(
        &mut user,
        "session.send",
        json!({"session_id": session, "text": "hello"}),
    );
    tokio::time::sleep(std::time::Duration::from_millis(3_000)).await;
    assert!(idle(&state, &session));
    assert!(!is_archived(&mut user, &session), "the user took it over");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_from_the_owner_keeps_the_release_mark() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let url = slow_model().await;
    let state = daemon_with_model(home.path(), &url);
    let mut user = connect(&state);
    let mut caller = connect(&state);
    let (session, _env) = start_released(&mut caller, &folder);
    call(
        &mut caller,
        "session.send",
        json!({"session_id": session, "text": "hello"}),
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    drop(caller);
    until("the session to be archived", || {
        is_archived(&mut user, &session)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_record_that_cannot_be_read_keeps_the_temporary_environment() {
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let mut connection = connect(&state);
    let (session, env) = start_in_dir(&mut connection, &folder);
    // A record that does not parse may belong to a session in this environment.
    let sessions = Paths::under(home.path()).data_dir().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("broken.meta.json"), "{ not json").unwrap();
    archive(&mut connection, &session);
    assert!(
        environment(&mut connection, &env).is_some(),
        "an environment is never deleted under a session that may exist"
    );
}

/// A title written while the session is archived (the title watcher and the release watcher
/// both wake on the turn's end) must not put back the record without `archived`: the sweep
/// would then see a live session and keep the temporary environment, and the next start would
/// resume the session as live. The two writes are released together, many times over, so a
/// write from a read taken before the archive would show here (it did in most rounds before
/// the record's writes were serialised).
#[tokio::test(flavor = "multi_thread")]
async fn a_title_written_while_archiving_keeps_the_session_archived_and_the_environment_swept() {
    use imperium_core::SessionOptions;
    const ROUNDS: usize = 200;
    let home = tempfile::tempdir().unwrap();
    let folder = project();
    let state = daemon(home.path());
    let sessions = Paths::under(home.path()).data_dir().join("sessions");
    for round in 0..ROUNDS {
        let env = state
            .environments()
            .create(imperium_protocol::methods::EnvironmentCreateParams {
                name: format!("race {round}"),
                folders: vec![folder.path().to_string_lossy().into_owned()],
                temporary: Some(true),
                ..Default::default()
            })
            .unwrap()
            .id;
        let options = SessionOptions {
            may_wait_for_model: true,
            ..SessionOptions::default()
        };
        let (session, _events) = state.create_in_environment(&env, None, options).unwrap();
        let id = session.id().to_string();
        drop(session);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let titler = {
            let (state, id, barrier) = (Arc::clone(&state), id.clone(), Arc::clone(&barrier));
            std::thread::spawn(move || {
                barrier.wait();
                state.set_title(&id, "Generated Title", false)
            })
        };
        tokio::task::block_in_place(|| {
            barrier.wait();
            state.archive(&id).unwrap();
        });
        titler.join().unwrap().unwrap();
        let meta: Value = serde_json::from_str(
            &std::fs::read_to_string(sessions.join(format!("{id}.meta.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(meta["archived"], true, "round {round}: {meta}");
        assert!(
            state.environments().get(&env).is_none(),
            "round {round}: the temporary environment is swept ({meta})"
        );
        // The next sweep checks every saved session. Retire this fixture only after both
        // writers finished and the archived record and environment were checked.
        state.delete_session(&id, false).unwrap();
    }
    untouched(&folder);
}
