//! Environments' working folders: a scratch folder per session that archiving deletes and
//! unarchiving makes again, an environment's `Memory.md` that only its own sessions read, and
//! moving the whole tree when `workspaces.root` changes (refused for a folder that is not empty,
//! and the configuration unchanged when it is).

use crate::common::config::environment;

use crate::common::http::record_system_prompt as fake_model;

use crate::common::http::sse;
use crate::common::rpc::immediate_result as call;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_core::{Connection, DaemonState, SessionOptions};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, Response};
use imperium_protocol::methods::EnvironmentCreateParams;
use serde_json::{Value, json};

fn settings(base_url: &str) -> imperium_config::Settings {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{base_url}\"\n\
         [workflow]\nenabled = false\n"
    );
    crate::common::config::settings(config)
}

fn daemon(home: &Path, base_url: &str) -> Arc<DaemonState> {
    DaemonState::new(
        imperium_config::Paths::under(home),
        settings(base_url),
        None,
    )
}

fn root_of(home: &Path) -> PathBuf {
    home.join("data").join("workspaces")
}

fn scratch(home: &Path, environment: &str, session: &str) -> PathBuf {
    root_of(home)
        .join(environment)
        .join("sessions")
        .join(session)
}

async fn one_turn(state: &Arc<DaemonState>, environment: &str) -> String {
    let (session, events) = state
        .create_in_environment(environment, None, SessionOptions::default())
        .unwrap();
    session.send("hello".into()).unwrap();
    state
        .wait_for_turn(&session, events, Duration::from_secs(20))
        .await
        .unwrap();
    session.id().to_string()
}

fn handshake(connection: &mut Connection) {
    call(
        connection,
        1,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    )
    .unwrap();
}

/// `config.set` of `workspaces.root`: answered later, off the connection.
async fn set_root(
    connection: &mut Connection,
    id: i64,
    value: Value,
) -> Result<Value, ErrorObject> {
    let frame = json!({"jsonrpc": "2.0", "id": id, "method": "config.set",
        "params": {"key": "workspaces.root", "value": value}});
    let handled = connection.handle_text(&frame.to_string());
    assert!(handled.response.is_none(), "the reply is deferred");
    match handled.deferred.expect("a deferred reply").await.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

fn seed_session_files(home: &Path, environment: &str, session: &str) {
    let dir = scratch(home, environment, session);
    std::fs::create_dir_all(dir.join("deep")).unwrap();
    std::fs::write(dir.join("notes.txt"), "scratch").unwrap();
    std::fs::write(dir.join("deep").join("x.bin"), vec![1u8; 4096]).unwrap();
}

#[tokio::test]
async fn a_session_gets_a_scratch_folder_that_archiving_deletes_and_unarchiving_makes_again() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&state, "Work", project.path());
    assert!(
        !root_of(home.path()).exists(),
        "making an environment makes no folder"
    );

    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    let folder = scratch(home.path(), &env, &id);
    assert!(
        folder.is_dir(),
        "{} is made with the session",
        folder.display()
    );
    let layout = state.workspaces_where();
    let ours = layout
        .environments
        .iter()
        .find(|found| found.environment_id == env)
        .expect("the environment is listed");
    assert_eq!(ours.session_folders, 1);
    assert!(layout.root.ends_with("workspaces"));

    // Another session of the environment keeps its own folder through all of this.
    let (other, _other_events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let other_folder = scratch(home.path(), &env, other.id());
    assert!(other_folder.is_dir());

    seed_session_files(home.path(), &env, &id);
    state.archive(&id).unwrap();
    assert!(!folder.exists(), "archiving deletes the scratch folder");
    assert!(
        other_folder.is_dir(),
        "other sessions' folders are not touched"
    );
    // Memory.md and the environment's folder are not scratch.
    assert!(root_of(home.path()).join(&env).is_dir());

    state.unarchive(&id).unwrap();
    assert!(folder.is_dir(), "unarchiving makes a new scratch folder");
    assert_eq!(
        std::fs::read_dir(&folder).unwrap().count(),
        0,
        "the new folder is empty"
    );

    // Deleting a session deletes its folder, running or archived.
    seed_session_files(home.path(), &env, &id);
    state.delete_session(&id, false).unwrap();
    assert!(!folder.exists());
    state.archive(other.id()).unwrap();
    assert!(!other_folder.exists());
    state.delete_session(other.id(), false).unwrap();
    assert!(!other_folder.exists());
}

#[tokio::test]
async fn memory_md_reaches_only_the_sessions_of_its_environment() {
    let home = tempfile::tempdir().unwrap();
    let (a_dir, b_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let url = fake_model(Arc::clone(&prompts)).await;
    let state = daemon(home.path(), &url);
    let a = environment(&state, "Alpha", a_dir.path());
    let b = environment(&state, "Beta", b_dir.path());
    std::fs::create_dir_all(root_of(home.path()).join(&a)).unwrap();
    std::fs::write(
        root_of(home.path()).join(&a).join("Memory.md"),
        "## deploy\nAlways deploy alpha with the green button.\n",
    )
    .unwrap();

    one_turn(&state, &a).await;
    let alpha = prompts.lock().unwrap().last().cloned().unwrap();
    assert!(alpha.contains("<environment-memory>"), "{alpha}");
    assert!(alpha.contains("deploy alpha with the green button"));
    assert!(
        alpha.contains("scratch folder"),
        "the prompt names the scratch folder"
    );

    prompts.lock().unwrap().clear();
    one_turn(&state, &b).await;
    let beta = prompts.lock().unwrap().last().cloned().unwrap();
    assert!(
        !beta.contains("green button"),
        "another environment's sessions never see it"
    );
    assert!(beta.contains("Environment memory (Memory.md)") && beta.contains("It is empty."));
}

#[tokio::test]
async fn changing_the_root_moves_the_folders_and_a_target_that_is_not_empty_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    seed_session_files(home.path(), &env, &id);
    std::fs::write(
        root_of(home.path()).join(&env).join("Memory.md"),
        "# kept\n",
    )
    .unwrap();

    // The user's own process: the working folders' place is a setting only the user changes.
    let mut connection = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
    handshake(&mut connection);

    // A folder that is not empty is refused: nothing moves and the setting is not written.
    let occupied = elsewhere.path().join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("mine.txt"), "mine").unwrap();
    let refused = set_root(&mut connection, 2, json!(occupied.display().to_string()))
        .await
        .unwrap_err();
    assert!(refused.message.contains("not empty"), "{}", refused.message);
    assert!(scratch(home.path(), &env, &id).join("notes.txt").is_file());
    assert!(occupied.join("mine.txt").is_file());
    assert!(
        !std::fs::read_to_string(home.path().join("config").join("config.toml"))
            .unwrap_or_default()
            .contains("workspaces")
    );

    // A folder inside the current one is refused too.
    let inside = root_of(home.path()).join("nested");
    assert!(
        set_root(&mut connection, 3, json!(inside.display().to_string()))
            .await
            .is_err()
    );

    // A new folder takes everything, and sessions are told the new place.
    let target = elsewhere.path().join("moved");
    let mut notes = state.announcements();
    let set = set_root(&mut connection, 4, json!(target.display().to_string()))
        .await
        .unwrap();
    assert_eq!(set["entry"]["source"], "user");
    // Progress went out while the move ran, before the reply.
    let mut progress = 0;
    while let Ok(note) = notes.try_recv() {
        if note.method == "workspaces.progress" {
            progress += 1;
        }
    }
    assert!(progress > 0, "no progress notification before the reply");
    assert!(!root_of(home.path()).exists(), "the old folder is gone");
    let moved = target.join(&env).join("sessions").join(&id);
    assert_eq!(
        std::fs::read_to_string(moved.join("notes.txt")).unwrap(),
        "scratch"
    );
    assert_eq!(
        std::fs::read(moved.join("deep").join("x.bin"))
            .unwrap()
            .len(),
        4096
    );
    assert_eq!(
        std::fs::read_to_string(target.join(&env).join("Memory.md")).unwrap(),
        "# kept\n"
    );
    assert_eq!(state.workspaces_where().root, target.display().to_string());
    let saved = std::fs::read_to_string(home.path().join("config").join("config.toml")).unwrap();
    assert!(
        saved.contains("[workspaces]") && saved.contains("root"),
        "{saved}"
    );
    let restarted = state.session(&id).expect("the idle session is not lost");
    assert!(
        !Arc::ptr_eq(&restarted, &session),
        "it goes on in the new folder, taking the journal from the old session"
    );

    // New sessions use the new place.
    let (second, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    assert!(
        target
            .join(&env)
            .join("sessions")
            .join(second.id())
            .is_dir()
    );
}

/// `workspaces.root` and `workspaces.move` are the user's own: any other caller (here a
/// connection off the local socket, as an agent's command over TCP) is refused with
/// `USER_ONLY_SETTING` and nothing moves. The user is refused a place inside, or holding, the
/// configuration or data folder.
#[tokio::test]
async fn only_the_user_moves_the_folders_and_never_into_the_own_folders() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    seed_session_files(home.path(), &env, &id);
    let config_file = home.path().join("config").join("config.toml");
    let before = std::fs::read_to_string(&config_file).ok();

    let target = elsewhere.path().join("moved");
    let mut agent = Connection::new(Arc::clone(&state));
    handshake(&mut agent);
    let refused = set_root(&mut agent, 2, json!(target.display().to_string()))
        .await
        .unwrap_err();
    assert_eq!(refused.code, -32013, "{}", refused.message);
    let frame = json!({"jsonrpc": "2.0", "id": 3, "method": "workspaces.move",
        "params": {"path": target.display().to_string()}});
    let handled = agent.handle_text(&frame.to_string());
    let outcome = match handled.response {
        Some(Response { outcome, .. }) => outcome,
        None => handled.deferred.expect("a reply").await.outcome,
    };
    match outcome {
        Outcome::Error(error) => assert_eq!(error.code, -32013, "{}", error.message),
        Outcome::Result(value) => panic!("moved for another caller: {value}"),
    }
    assert!(!target.exists(), "nothing moved");
    assert!(scratch(home.path(), &env, &id).join("notes.txt").is_file());
    assert_eq!(std::fs::read_to_string(&config_file).ok(), before);

    let mut user = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
    handshake(&mut user);
    for (id_, inside) in [
        (4, home.path().join("config").join("x")),
        (5, home.path().join("config")),
        (6, home.path().join("data").join("other")),
        (7, home.path().to_path_buf()),
    ] {
        let refused = set_root(&mut user, id_, json!(inside.display().to_string()))
            .await
            .unwrap_err();
        assert!(
            refused.message.contains("Imperium's"),
            "{}: {}",
            inside.display(),
            refused.message
        );
    }
    assert!(scratch(home.path(), &env, &id).join("notes.txt").is_file());
    assert_eq!(std::fs::read_to_string(&config_file).ok(), before);
}

#[tokio::test]
async fn a_root_edited_in_the_config_file_is_moved_when_the_daemon_starts() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let first = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&first, "Work", project.path());
    let (session, _events) = first
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    seed_session_files(home.path(), &env, session.id());
    first.reconcile_workspaces();
    let id = session.id().to_string();
    drop((session, first));

    // Edited by hand while the daemon is off.
    let target = elsewhere.path().join("by-hand");
    let config = imperium_config::Paths::under(home.path()).user_config_file();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        format!("[workspaces]\nroot = {:?}\n", target.display().to_string()),
    )
    .unwrap();
    let loaded = imperium_config::load(
        &imperium_config::Paths::under(home.path()),
        None,
        std::iter::empty::<(String, String)>(),
    )
    .unwrap()
    .settings()
    .unwrap();
    let second = DaemonState::new(imperium_config::Paths::under(home.path()), loaded, None);
    second.reconcile_workspaces();
    assert!(
        target
            .join(&env)
            .join("sessions")
            .join(&id)
            .join("notes.txt")
            .is_file()
    );
    assert!(!root_of(home.path()).exists());
    assert!(second.workspaces_where().warning.is_none());

    // A target that cannot be used leaves the folders where they are and says why.
    let blocked = elsewhere.path().join("blocked");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("in-the-way"), "x").unwrap();
    std::fs::write(
        &config,
        format!("[workspaces]\nroot = {:?}\n", blocked.display().to_string()),
    )
    .unwrap();
    let loaded = imperium_config::load(
        &imperium_config::Paths::under(home.path()),
        None,
        std::iter::empty::<(String, String)>(),
    )
    .unwrap()
    .settings()
    .unwrap();
    let third = DaemonState::new(imperium_config::Paths::under(home.path()), loaded, None);
    third.reconcile_workspaces();
    let found = third.workspaces_where();
    assert_eq!(found.root, target.display().to_string());
    assert!(found.warning.unwrap().contains("not empty"));
    assert!(
        target
            .join(&env)
            .join("sessions")
            .join(&id)
            .join("notes.txt")
            .is_file()
    );
}

#[tokio::test]
async fn a_setting_that_cannot_be_saved_leaves_the_folders_where_they_were() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let first = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&first, "Work", project.path());
    let (session, _events) = first
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    seed_session_files(home.path(), &env, &id);
    // A config.toml that is a folder cannot be written.
    std::fs::create_dir_all(home.path().join("config").join("config.toml")).unwrap();

    let target = elsewhere.path().join("moved");
    let error = first
        .move_workspaces(&target.display().to_string())
        .unwrap_err();
    assert!(error.contains("could not save"), "{error}");
    assert!(scratch(home.path(), &env, &id).join("notes.txt").is_file());
    assert!(
        !target.join(&env).exists(),
        "the staged data was taken back from the new place"
    );
    assert!(first.workspaces_where().root.ends_with("workspaces"));
    drop(first);

    // A restart finds the data where the configuration says.
    let second = daemon(home.path(), "http://127.0.0.1:9/v1");
    second.reconcile_workspaces();
    assert!(second.workspaces_where().warning.is_none());
    assert!(scratch(home.path(), &env, &id).join("notes.txt").is_file());
}

/// Saves an environment memory on its first call, then finishes.
async fn saving_model() -> String {
    let calls = Arc::new(Mutex::new(0usize));
    crate::common::http::serve_completions(move |axum::Json(_body): axum::Json<Value>| {
            let calls = Arc::clone(&calls);
            async move {
                let mut calls = calls.lock().unwrap();
                *calls += 1;
                let body = if *calls == 1 {
                    let arguments = json!({"name": "after-move", "description": "d",
                        "type": "project", "scope": "environment", "body": "written after the move"});
                    sse(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"m",
                        "function":{"name":"memory_remember","arguments":arguments.to_string()}}]}}]}))
                } else {
                    sse(json!({"choices":[{"delta":{"content":"ok"}}]}))
                };
                ([("content-type", "text/event-stream")], body)
            }
        }).await
}

#[derive(Debug, Default)]
struct NoRemote;

impl imperium_tools::Runner for NoRemote {
    fn run<'a>(
        &'a self,
        _spec: &'a imperium_tools::ProcessSpec,
        _stdin: Option<&'a [u8]>,
        _timeout: Duration,
    ) -> imperium_tools::runtime::RunFuture<'a> {
        Box::pin(async {
            Ok(imperium_tools::RunOutput {
                code: Some(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        })
    }
}

#[tokio::test]
async fn a_session_without_a_scratch_folder_writes_memory_under_the_new_root_after_a_move() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let url = saving_model().await;
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nwrite = {{ environment = \"auto\" }}\n"
    );
    let settings = crate::common::config::settings(config);
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    state.use_runner(Arc::new(NoRemote));
    let env = state
        .environments()
        .create(EnvironmentCreateParams {
            name: "Box".into(),
            folders: vec!["/srv/app".into()],
            runtime: Some(imperium_protocol::methods::EnvironmentRuntime::Ssh {
                host: "me@box".into(),
            }),
            ..EnvironmentCreateParams::default()
        })
        .unwrap()
        .id;
    let (session, events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    assert!(
        !root_of(home.path()).join(&env).join("sessions").exists(),
        "a remote runtime has no scratch folder"
    );

    let target = elsewhere.path().join("moved");
    state
        .move_workspaces(&target.display().to_string())
        .unwrap();
    session.send("remember".into()).unwrap();
    state
        .wait_for_turn(&session, events, Duration::from_secs(20))
        .await
        .unwrap();
    let written = std::fs::read_to_string(target.join(&env).join("Memory.md")).unwrap();
    assert!(written.contains("written after the move"), "{written}");
    assert!(!root_of(home.path()).join(&env).join("Memory.md").exists());
}

#[tokio::test]
async fn a_client_subscribed_before_a_move_keeps_receiving_from_the_restarted_session() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let url = fake_model(Arc::clone(&prompts)).await;
    let state = daemon(home.path(), &url);
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    let mut subscription = imperium_core::Subscription {
        session_id: id.clone(),
        events: session.subscribe(),
    };
    drop(session);

    let target = elsewhere.path().join("moved");
    let moved = state
        .move_workspaces(&target.display().to_string())
        .unwrap();
    assert_eq!(moved.restarted_sessions, vec![id.clone()]);

    state.session(&id).unwrap().send("hello".into()).unwrap();
    let mut saw_reply = false;
    for _ in 0..50 {
        let event = tokio::time::timeout(
            Duration::from_secs(20),
            imperium_core::next_event(&state, &mut subscription),
        )
        .await
        .expect("an event within 20 s")
        .expect("the subscription follows the restarted session");
        if matches!(
            event.event,
            imperium_protocol::session::SessionEvent::TurnCompleted { .. }
        ) {
            saw_reply = true;
            break;
        }
    }
    assert!(saw_reply, "the turn's events reached the old subscription");
}

#[tokio::test]
async fn two_moves_at_once_never_strand_the_data() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    drop(session);
    seed_session_files(home.path(), &env, &id);

    let targets = [elsewhere.path().join("one"), elsewhere.path().join("two")];
    let threads: Vec<_> = targets
        .iter()
        .map(|target| {
            let state = Arc::clone(&state);
            let target = target.display().to_string();
            let runtime = tokio::runtime::Handle::current();
            std::thread::spawn(move || {
                // Restarting a session spawns its task.
                let _entered = runtime.enter();
                state.move_workspaces(&target)
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(results.iter().any(Result::is_ok), "{results:?}");

    // The data is wherever the setting now says, and nowhere else.
    let root = PathBuf::from(state.workspaces_where().root);
    assert!(targets.contains(&root), "{root:?}");
    assert!(
        root.join(&env)
            .join("sessions")
            .join(&id)
            .join("notes.txt")
            .is_file()
    );
    for target in &targets {
        if *target != root {
            assert!(
                !target.join(&env).exists() || std::fs::read_dir(target).unwrap().next().is_none(),
                "data stranded at {}",
                target.display()
            );
        }
    }
    assert!(!root_of(home.path()).join(&env).exists());
}

#[tokio::test]
async fn the_start_up_sweep_deletes_only_scratch_folders_whose_session_is_gone() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let first = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&first, "Work", project.path());
    let (live, _events) = first
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let (archived, _events) = first
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let (archived_id, live_id) = (archived.id().to_string(), live.id().to_string());
    drop((live, archived));
    first.archive(&archived_id).unwrap();
    drop(first);

    // Left behind: a folder for an archived session, one for a session that never existed,
    // and things the sweep must not touch.
    let sessions = root_of(home.path()).join(&env).join("sessions");
    seed_session_files(home.path(), &env, &archived_id);
    seed_session_files(home.path(), &env, "deadbeefdeadbeef");
    std::fs::create_dir_all(sessions.join("not a safe name")).unwrap();
    std::fs::write(sessions.join("a-file"), "x").unwrap();
    let other = root_of(home.path())
        .join("not a safe env")
        .join("sessions")
        .join("s1");
    std::fs::create_dir_all(&other).unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep.txt"), "x").unwrap();

    let second = daemon(home.path(), "http://127.0.0.1:9/v1");
    assert_eq!(second.resume_sessions(), 1);
    assert_eq!(second.sweep_orphan_scratch(), 2);
    assert!(!sessions.join(&archived_id).exists());
    assert!(!sessions.join("deadbeefdeadbeef").exists());
    assert!(
        sessions.join(&live_id).is_dir(),
        "a running session keeps its folder"
    );
    assert!(sessions.join("not a safe name").is_dir());
    assert!(sessions.join("a-file").is_file());
    assert!(other.is_dir(), "folders under unsafe names are left alone");
    assert!(outside.path().join("keep.txt").is_file());
    assert_eq!(second.sweep_orphan_scratch(), 0);
}

/// Makes `link` a link to the folder `target`; false where links need a privilege that is missing.
fn link_dir(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(target, link);
    made.is_ok()
}

#[tokio::test]
async fn the_sweep_spares_agents_unreadable_records_old_sessions_and_links() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep.txt"), "keep").unwrap();
    let first = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&first, "Work", project.path());
    let mut ids = Vec::new();
    for _ in 0..3 {
        let (session, _events) = first
            .create_in_environment(&env, None, SessionOptions::default())
            .unwrap();
        ids.push(session.id().to_string());
    }
    let (running, corrupt, old) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
    // The environment's persistent agents (there can be several): no record of their own, but
    // named by the environment.
    let agent = "0123456789abcdef".to_string();
    let second_agent = "fedcba9876543210".to_string();
    for (name, session) in [("Planner", &agent), ("Reviewer", &second_agent)] {
        let made = first.environments().add_agent(&env, name, None).unwrap();
        first
            .environments()
            .set_agent_session(&env, &made.id, Some(session.clone()))
            .unwrap();
    }
    drop(first);
    let data = home.path().join("data").join("sessions");
    // One record cannot be parsed; one session has no journal, so it is not resumed after a restart
    // (as when it is older than `agents.resume_days`) although its record is there.
    std::fs::write(data.join(format!("{corrupt}.meta.json")), "{ not json").unwrap();
    let _ = std::fs::remove_file(data.join(format!("{old}.jsonl")));
    let _ = std::fs::remove_file(data.join(format!("{corrupt}.jsonl")));

    let sessions = root_of(home.path()).join(&env).join("sessions");
    for id in [&running, &corrupt, &old, &agent, &second_agent] {
        seed_session_files(home.path(), &env, id);
    }
    // Orphans: no running session, no record, not an agent. One holds a link to a folder outside.
    let orphan = "aaaaaaaaaaaaaaaa";
    let linked_orphan = "bbbbbbbbbbbbbbbb";
    seed_session_files(home.path(), &env, orphan);
    seed_session_files(home.path(), &env, linked_orphan);
    let link_inside = link_dir(outside.path(), &sessions.join(linked_orphan).join("out"));
    // A `sessions` folder that is a link, and an environment folder that is a link, each
    // leading to a folder with an orphan-looking session folder in it.
    let hex_orphan = "cccccccccccccccc";
    let behind_sessions = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(behind_sessions.path().join(hex_orphan)).unwrap();
    let other_env = root_of(home.path()).join("other");
    std::fs::create_dir_all(&other_env).unwrap();
    let link_sessions = link_dir(behind_sessions.path(), &other_env.join("sessions"));
    let behind_env = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(behind_env.path().join("sessions").join(hex_orphan)).unwrap();
    let link_env = link_dir(behind_env.path(), &root_of(home.path()).join("linked"));

    let second = daemon(home.path(), "http://127.0.0.1:9/v1");
    assert_eq!(
        second.resume_sessions(),
        1,
        "only the first session is resumed"
    );
    assert!(second.session(&running).is_some());
    // The agent is not running, so the sweep must know it from the environment.
    let swept = second.sweep_orphan_scratch();
    assert_eq!(swept, 2, "the two orphans, and nothing else");
    assert!(!sessions.join(orphan).exists());
    assert!(!sessions.join(linked_orphan).exists());
    for kept in [&running, &corrupt, &old, &agent, &second_agent] {
        assert!(
            sessions.join(kept).join("notes.txt").is_file(),
            "{kept} was deleted"
        );
    }
    if link_inside {
        assert!(
            outside.path().join("keep.txt").is_file(),
            "a link inside a session folder is not followed"
        );
    }
    if link_sessions {
        assert!(behind_sessions.path().join(hex_orphan).is_dir());
    }
    if link_env {
        assert!(behind_env.path().join("sessions").join(hex_orphan).is_dir());
    }
    assert_eq!(second.sweep_orphan_scratch(), 0);

    // After a move the sweep works on the new place and nothing is left in the old one.
    let moved_to = home.path().join("elsewhere");
    second
        .move_workspaces(&moved_to.display().to_string())
        .unwrap();
    assert!(!root_of(home.path()).exists());
    let late = moved_to
        .join(&env)
        .join("sessions")
        .join("dddddddddddddddd");
    std::fs::create_dir_all(&late).unwrap();
    assert_eq!(second.sweep_orphan_scratch(), 1);
    assert!(!late.exists());
    assert!(
        moved_to
            .join(&env)
            .join("sessions")
            .join(&agent)
            .join("notes.txt")
            .is_file()
    );
}

/// A directory junction (`mklink /J`), which needs no privilege; false where `cmd` cannot make one.
#[cfg(windows)]
fn junction(target: &Path, link: &Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(windows)]
#[tokio::test]
async fn the_sweep_does_not_follow_junctions() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("keep.txt"), "keep").unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&state, "Work", project.path());
    let sessions = root_of(home.path()).join(&env).join("sessions");

    // A junction inside an orphan folder: the folder goes, what the junction leads to stays.
    let orphan = "aaaaaaaaaaaaaaaa";
    seed_session_files(home.path(), &env, orphan);
    assert!(
        junction(outside.path(), &sessions.join(orphan).join("out")),
        "`cmd /c mklink /J` is not available here, so junctions went untested"
    );
    // A junction as `sessions` and a junction as the environment folder, each leading to an
    // orphan-looking session folder.
    let hex = "cccccccccccccccc";
    let behind_sessions = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(behind_sessions.path().join(hex)).unwrap();
    let other = root_of(home.path()).join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert!(junction(behind_sessions.path(), &other.join("sessions")));
    let behind_env = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(behind_env.path().join("sessions").join(hex)).unwrap();
    assert!(junction(
        behind_env.path(),
        &root_of(home.path()).join("linked")
    ));

    assert_eq!(state.sweep_orphan_scratch(), 1, "only the real orphan");
    assert!(!sessions.join(orphan).exists());
    assert!(outside.path().join("keep.txt").is_file());
    assert!(behind_sessions.path().join(hex).is_dir());
    assert!(behind_env.path().join("sessions").join(hex).is_dir());
}

#[tokio::test]
async fn saved_tool_results_outlive_archiving_and_go_with_the_deleted_session() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    drop(session);

    // The session's folder for large tool results is made with it, beside its journal.
    let results = home
        .path()
        .join("data")
        .join("sessions")
        .join(format!("{id}.results"));
    assert!(
        results.is_dir(),
        "{} is made with the session",
        results.display()
    );
    let saved = results.join("1-grep.txt");
    std::fs::write(&saved, "the whole output").unwrap();

    // Archiving deletes the scratch folder but keeps what the conversation points at.
    state.archive(&id).unwrap();
    assert!(
        saved.is_file(),
        "an archived session keeps its saved results"
    );
    state.unarchive(&id).unwrap();
    assert!(saved.is_file());

    state.delete_session(&id, false).unwrap();
    assert!(!results.exists(), "deleting the session deletes them");
}

#[tokio::test]
async fn a_move_is_refused_while_a_session_has_a_background_command_running() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let url = fake_model(Arc::clone(&prompts)).await;
    let state = daemon(home.path(), &url);
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    let command = if cfg!(windows) {
        "ping -n 30 127.0.0.1 > NUL"
    } else {
        "sleep 30"
    };
    session
        .workspace()
        .processes()
        .start(session.workspace(), command)
        .unwrap();

    let target = elsewhere.path().join("moved");
    let error = state
        .move_workspaces(&target.display().to_string())
        .unwrap_err();
    assert!(error.contains("background commands running"), "{error}");
    assert!(error.contains(&id), "{error}");
    assert!(error.contains(command), "{error}");
    assert!(!target.exists(), "nothing was moved");
    assert!(root_of(home.path()).exists(), "the folders stayed");

    // Stopping them lets the move through.
    session.stop_processes_now();
    state
        .move_workspaces(&target.display().to_string())
        .unwrap();
}

#[tokio::test]
async fn deleting_a_session_ends_its_background_command_and_removes_the_scratch_folder() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let url = fake_model(Arc::clone(&prompts)).await;
    let state = daemon(home.path(), &url);
    let env = environment(&state, "Work", project.path());
    let (session, _events) = state
        .create_in_environment(&env, None, SessionOptions::default())
        .unwrap();
    let id = session.id().to_string();
    let folder = scratch(home.path(), &env, &id);
    assert!(folder.is_dir());
    let command = if cfg!(windows) {
        "ping -n 30 127.0.0.1 > NUL"
    } else {
        "sleep 30"
    };
    session
        .workspace()
        .processes()
        .start(session.workspace(), command)
        .unwrap();
    assert_eq!(session.workspace().processes().active_commands().len(), 1);

    state.delete_session(&id, false).unwrap();
    assert!(!folder.exists(), "the scratch folder is gone");
    assert!(
        session.workspace().processes().active_commands().is_empty(),
        "the command is gone"
    );
}
