//! A session's mode is the user's own choice, like its harness, through `session.control`
//! `set_mode` and `session.create` `mode` alike: a caller that is not the user (an agent's
//! command, a mod, a paired phone) is refused. This runs alone in its
//! binary because the test switch that treats every caller as the user is process-wide.

use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use serde_json::{Value, json};

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let Response { outcome, .. } = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => deferred.await,
        (None, None) => panic!("no reply to {method}"),
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

#[tokio::test]
async fn a_sessions_mode_is_for_the_user_alone() {
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = true\n",
    )
    .unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state: Arc<DaemonState> = DaemonState::with_secrets(
        paths,
        loaded.settings().unwrap(),
        None,
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    state.remember_config(&loaded);
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 115}}),
    )
    .await
    .unwrap();
    state.treat_every_caller_as_the_user_for_tests(true);
    let created = call(&mut connection, "session.create", json!({}))
        .await
        .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    state.treat_every_caller_as_the_user_for_tests(false);

    let refused = call(
        &mut connection,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .expect_err("not the user");
    assert!(refused.contains("change a session's mode"), "{refused}");
    let listed = call(&mut connection, "session.list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"][0]["mode"], "chat");

    // Naming a mode for a new session has the same rule, whichever mode it is, and makes nothing.
    for mode in ["code", "chat"] {
        let refused = call(&mut connection, "session.create", json!({"mode": mode}))
            .await
            .expect_err("not the user");
        assert!(refused.contains("select a session's mode"), "{refused}");
    }
    let listed = call(&mut connection, "session.list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1);
    // A session that names none stays open to them.
    call(&mut connection, "session.create", json!({}))
        .await
        .expect("a plain session starts");
}

/// How an environment's sessions start is the user's own record: a caller that is not the user
/// (an agent's command, a mod, a paired phone) cannot set it, and a project's configuration
/// cannot either.
#[tokio::test]
async fn an_environments_sessions_record_is_for_the_user_alone() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join(".imperium")).unwrap();
    std::fs::write(
        folder.path().join(".imperium/config.toml"),
        "[harness]\nselect = \"consul\"\ncode_mode = \"on\"\n",
    )
    .unwrap();
    let state = crate::common::config::fake_daemon(home.path(), "http://127.0.0.1:9/v1");
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 133}}),
    )
    .await
    .unwrap();
    state.treat_every_caller_as_the_user_for_tests(true);
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Work", "folders": [folder.path()]}),
    )
    .await
    .unwrap();
    let id = env["id"].as_str().unwrap().to_owned();
    let read = call(&mut connection, "environments.config", json!({"id": id}))
        .await
        .unwrap();
    let ignored = read["refused"].to_string();
    assert!(ignored.contains("harness.select"), "{ignored}");
    assert!(ignored.contains("harness.code_mode"), "{ignored}");
    state.treat_every_caller_as_the_user_for_tests(false);

    for (method, params) in [
        (
            "environments.update",
            json!({"id": id, "sessions": {"mode": "code"}}),
        ),
        (
            "environments.update",
            json!({"id": id, "sessions": {"profile": "consul"}}),
        ),
        ("environments.update", json!({"id": id, "sessions": {}})),
        (
            "environments.create",
            json!({"name": "Other", "sessions": {"code_mode": "on"}}),
        ),
    ] {
        let refused = call(&mut connection, method, params)
            .await
            .expect_err("not the user");
        assert!(
            refused.contains("set how an environment's sessions start"),
            "{refused}"
        );
    }
    let listed = call(&mut connection, "environments.list", json!({}))
        .await
        .unwrap();
    let environments = listed["environments"].as_array().unwrap();
    assert!(
        environments.iter().all(|env| env.get("sessions").is_none()),
        "{listed}"
    );
    assert!(environments.iter().all(|env| env["name"] != "Other"));
}
