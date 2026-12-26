//! A session's mode is the user's own choice, like its harness, through `session.control`
//! `set_mode` and `session.create` `mode` alike: a caller that is not the user (an agent's
//! command, a mod, a paired phone) is refused. This runs alone in its
//! binary because the test switch that treats every caller as the user is process-wide.

mod common;

use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use serde_json::{Value, json};

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = common::rpc::request(connection, 1, method, params);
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
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let created = call(&mut connection, "session.create", json!({}))
        .await
        .unwrap();
    let id = created["session_id"].as_str().unwrap().to_owned();
    imperium_core::treat_every_caller_as_the_user_for_tests(false);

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
