//! Who may use the far-side calls: with taking hand-overs off, nobody; and no request can turn
//! it on.
#![cfg(feature = "handover")]

use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::Outcome;
use serde_json::{Value, json};

async fn refusal(connection: &mut Connection, method: &str, params: Value) -> String {
    match crate::common::rpc::response_20(connection, 2, method, params)
        .await
        .outcome
    {
        Outcome::Error(error) => error.message,
        Outcome::Result(value) => panic!("{method} was allowed: {value}"),
    }
}

#[tokio::test]
async fn hand_overs_are_refused_unless_the_file_turned_them_on() {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let state = DaemonState::new(paths, loaded.settings().unwrap(), None);
    state.remember_config(&loaded);
    let mut connection = Connection::new(Arc::clone(&state));
    crate::common::rpc::response_20(
        &mut connection,
        1,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"},
               "protocol": {"major": 0, "minor": 10}}),
    )
    .await;

    for method in ["handover.hello", "handover.activate", "handover.freeze"] {
        let why = refusal(
            &mut connection,
            method,
            json!({"session_id": "s1", "epoch": 1}),
        )
        .await;
        assert!(why.contains("does not take hand-overs"), "{method}: {why}");
    }
    let why = refusal(
        &mut connection,
        "config.set",
        json!({"key": "handover.accept", "value": true}),
    )
    .await;
    assert!(why.contains("configuration file"), "{why}");
}
