//! Permission modes: sessions start in `permissions.mode`, `session.control`
//! `set_permission_mode` changes it (refusing unknown modes), lists show it, and a session
//! resumed after a restart keeps the mode it was set to.

use crate::common::rpc::response_20 as call;
use crate::common::rpc::result;

use std::sync::Arc;
use std::time::Duration;

use imperium_api::PermissionMode;
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, codes};
use imperium_protocol::methods::SessionControlResult;
use serde_json::{Value, json};

fn daemon(home: &std::path::Path) -> Arc<DaemonState> {
    daemon_with(home, "accept_edits", "")
}

fn daemon_with(home: &std::path::Path, mode: &str, extra: &str) -> Arc<DaemonState> {
    // Nothing listens on this endpoint; no model call is made.
    let config = format!(
        r#"
[models]
default = "a:gpt-4o"

[endpoints.a]
base_url = "http://127.0.0.1:9/v1"

[permissions]
mode = "{mode}"

[workflow]
enabled = false

[memory]
enabled = false
{extra}
"#
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

#[tokio::test]
async fn set_permission_mode_changes_the_session_and_survives_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let session_id = session.id().to_string();
    // New sessions start in `permissions.mode`.
    assert_eq!(session.permission_mode(), PermissionMode::AcceptEdits);

    // These tests drive the daemon as the user would: answers, rules, profiles and modes are
    // the user's own calls now, so every caller here stands in for the user's own process.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 17}});
    result(call(&mut connection, 1, "system.handshake", handshake).await);
    let listed = result(call(&mut connection, 2, "session.list", json!({})).await);
    assert_eq!(listed["sessions"][0]["permission_mode"], "accept_edits");

    let control = |mode: Value| json!({"session_id": session_id, "action": "set_permission_mode", "permission_mode": mode});
    let set: SessionControlResult = serde_json::from_value(result(
        call(
            &mut connection,
            3,
            "session.control",
            control(json!("plan")),
        )
        .await,
    ))
    .unwrap();
    assert_eq!(set.permission_mode.as_deref(), Some("plan"));
    assert_eq!(session.permission_mode(), PermissionMode::Plan);

    for (id, mode) in [(4, json!("yolo")), (5, Value::Null)] {
        let refused = call(&mut connection, id, "session.control", control(mode)).await;
        match refused.outcome {
            Outcome::Error(error) => assert_eq!(error.code, codes::INVALID_PARAMS),
            Outcome::Result(value) => panic!("expected an error, got {value}"),
        }
    }
    assert_eq!(session.permission_mode(), PermissionMode::Plan);
    let listed = result(call(&mut connection, 6, "session.list", json!({})).await);
    assert_eq!(listed["sessions"][0]["permission_mode"], "plan");

    // After a restart, the session keeps the mode it was set to.
    drop(connection);
    drop(session);
    drop(state);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let restarted = daemon(home.path());
    assert_eq!(restarted.resume_sessions(), 1);
    assert_eq!(
        restarted.session(&session_id).unwrap().permission_mode(),
        PermissionMode::Plan
    );
}

#[tokio::test]
async fn a_project_agent_starts_in_default_mode_whatever_the_config_says() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().display().to_string().replace('\\', "/");
    let state = daemon_with(
        home.path(),
        "plan",
        &format!("[[projects]]\npath = \"{path}\"\nagent = true\n"),
    );
    state.start_project_agents();
    let agents = state.project_agents().list();
    let agent = state.session(&agents[0].1).unwrap();
    assert_eq!(agent.permission_mode(), PermissionMode::Default);
    // A session a person starts takes the configured mode.
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    assert_eq!(session.permission_mode(), PermissionMode::Plan);
}

#[tokio::test]
async fn shutting_down_kills_every_sessions_background_commands() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let workspace = session.workspace().clone();
    let slow = if cfg!(windows) {
        "ping -n 300 127.0.0.1 > NUL"
    } else {
        "sleep 300"
    };
    workspace.processes().start(&workspace, slow).unwrap();
    assert_eq!(workspace.processes().running(), 1);
    state
        .stop_background_processes(Duration::from_secs(10))
        .await;
    for _ in 0..100 {
        if workspace.processes().running() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(workspace.processes().running(), 0);
}

#[tokio::test]
async fn a_disabled_mode_is_refused_by_create_and_control() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let settings = crate::common::config::settings(
        r#"
[models]
default = "a:gpt-4o"

[endpoints.a]
base_url = "http://127.0.0.1:9/v1"

[permissions]
disable_bypass_mode = true

[workflow]
enabled = false

[memory]
enabled = false
"#,
    );
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 17}});
    result(call(&mut connection, 1, "system.handshake", handshake).await);
    let dir = project.path().display().to_string();
    // `session.create` takes no mode: one sent with it is not applied.
    let params = json!({"project_dir": dir, "permission_mode": "full"});
    let created = result(call(&mut connection, 5, "session.create", params).await);
    let made = state
        .session(created["session_id"].as_str().unwrap())
        .unwrap();
    assert_ne!(made.permission_mode(), PermissionMode::Full);
    let requests = [(
        "session.control",
        json!({"session_id": session.id(), "action": "set_permission_mode",
                   "permission_mode": "full"}),
    )];
    for (id, (method, params)) in (2..).zip(requests) {
        match call(&mut connection, id, method, params).await.outcome {
            Outcome::Error(error) => assert!(
                error.message.contains("permissions.disable_bypass_mode"),
                "{method}: {}",
                error.message
            ),
            Outcome::Result(value) => panic!("{method} took a disabled mode: {value}"),
        }
    }
    assert_ne!(session.permission_mode(), PermissionMode::Full);
    // Pickers take their options from here.
    let described = result(call(&mut connection, 4, "config.describe", json!({})).await);
    let entries = described["entries"].as_array().unwrap();
    let mode = entries
        .iter()
        .find(|e| e["key"] == "permissions.mode")
        .unwrap();
    let options = mode["options"].as_array().unwrap();
    assert!(!options.contains(&json!("full")), "{options:?}");
    assert!(options.contains(&json!("auto")), "{options:?}");
}
