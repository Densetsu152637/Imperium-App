//! `workflows.run` as an MCP server uses it: a folder, a caller key or an approved envelope.

use std::path::Path;
use std::sync::Arc;

use imperium_config::{Config, Layer, Paths};
use imperium_engine::Session;
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::Outcome;
use imperium_protocol::methods::{Handshake, Method};
use imperium_secrets::MemorySecrets;
use serde_json::{Value, json};

use super::Connection;
use crate::DaemonState;

fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = connection.handle_text(
        &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
    );
    match handled.response.expect("an immediate response").outcome {
        Outcome::Result(result) => Ok(result),
        Outcome::Error(error) => Err(error.message),
    }
}

fn operator(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state)).as_desktop_app_for_tests();
    call(
        &mut connection,
        Handshake::NAME,
        json!({
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }),
    )
    .expect("handshake succeeds");
    connection
}

fn daemon(home: &Path) -> Arc<DaemonState> {
    let paths = Paths::under(home);
    let config = "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\n\
                  base_url = \"http://127.0.0.1:1/v1\"\n[ratio]\nenabled = true\n\
                  [memory]\nenabled = false\n[permissions]\nmode = \"default\"";
    let settings = Config::from_layers([
        Layer::defaults(),
        Layer::new(
            imperium_config::Source::User(paths.user_config_file()),
            config.parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    DaemonState::with_secrets(paths, settings, None, Arc::new(MemorySecrets::new()))
}

fn a_workflow(connection: &mut Connection) -> String {
    let listed = call(connection, "workflows.list", json!({})).unwrap();
    listed["workflows"][0]["name"]
        .as_str()
        .expect("a shipped workflow")
        .to_string()
}

fn session_of(state: &Arc<DaemonState>, started: &Value) -> Arc<Session> {
    state
        .session(started["session_id"].as_str().unwrap())
        .unwrap()
}

#[tokio::test]
async fn a_run_of_a_folder_gets_a_key_only_when_asked_and_defaults_to_no_hosted_strong() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let mut connection = operator(&state);
    let workflow = a_workflow(&mut connection);

    let started = call(
        &mut connection,
        "workflows.run",
        json!({"workflow": workflow, "project_dir": project.path(), "caller_key": true}),
    )
    .unwrap();
    let id = started["session_id"].as_str().unwrap();
    let key = started["caller_key"].as_str().expect("a key");
    assert!(state.caller_key_matches(id, key));
    let run = call(&mut connection, "workflows.get", json!({"session_id": id})).unwrap();
    assert_eq!(run["run"]["hosted_strong"], false);
    assert_eq!(run["run"]["limits"]["limit"], 8);
    assert_eq!(run["run"]["limits"]["max_agents"], 64);

    let keyless = call(
        &mut connection,
        "workflows.run",
        json!({"workflow": workflow, "project_dir": project.path()}),
    )
    .unwrap();
    assert!(keyless["caller_key"].is_null());
    assert!(!session_of(&state, &keyless).has_permission_envelope());

    for extra in [("environment_id", json!("home")), ("session_id", json!(id))] {
        let mut params = json!({"workflow": workflow, "project_dir": project.path()});
        params[extra.0] = extra.1;
        assert!(call(&mut connection, "workflows.run", params).is_err());
    }
}

#[tokio::test]
async fn an_envelope_binds_only_its_own_run_and_takes_no_override() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let project = project.path().canonicalize().unwrap();
    let state = daemon(home.path());
    let mut connection = operator(&state);
    let workflow = a_workflow(&mut connection);
    let approve = |connection: &mut Connection| {
        call(
            connection,
            "session.prepare_envelope",
            json!({"project_dir": project, "permission_envelope": {
                "paths": ["notes.txt"],
                "expires_at_ms": imperium_api::time::unix_ms() + 60_000
            }}),
        )
        .unwrap()["approval_id"]
            .clone()
    };

    for (field, value) in [
        ("environment_id", json!("home")),
        ("read_only", json!(true)),
        ("hosted_strong", json!(true)),
        ("caller_key", json!(true)),
        ("project_dir", json!(home.path())),
    ] {
        let mut params = json!({"workflow": workflow, "project_dir": project,
                                "permission_envelope_ref": approve(&mut connection)});
        params[field] = value;
        assert!(
            call(&mut connection, "workflows.run", params).is_err(),
            "{field}"
        );
    }

    let approval = approve(&mut connection);
    let params = json!({"workflow": workflow, "project_dir": project,
                        "permission_envelope_ref": approval});
    let started = call(&mut connection, "workflows.run", params.clone()).unwrap();
    assert!(started["caller_key"].is_null());
    assert!(session_of(&state, &started).has_permission_envelope());
    // Single use: the next run does not inherit it.
    assert!(call(&mut connection, "workflows.run", params).is_err());
}
