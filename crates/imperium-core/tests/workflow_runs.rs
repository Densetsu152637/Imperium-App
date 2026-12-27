//! `workflows.*` through the daemon: what is refused, and a run linked to its starting session.

mod common;

use common::rpc::reply_message_60 as rpc;

use std::path::Path;
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use serde_json::{Value, json};

fn daemon(home: &Path, ratio: bool) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = {ratio}\n"
    );
    common::config::configured_daemon(
        home,
        &config,
        Arc::new(imperium_config::MemorySecrets::new()),
    )
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 131}}});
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

#[tokio::test]
async fn nothing_runs_without_ratio_a_starter_or_a_listed_workflow() {
    let home = tempfile::tempdir().unwrap();
    let off = daemon(home.path(), false);
    let mut connection = connect(&off);
    let refused = rpc(
        &mut connection,
        "workflows.run",
        json!({"workflow": "std:x"}),
    )
    .await;
    assert!(refused.is_err());

    let home = tempfile::tempdir().unwrap();
    let on = daemon(home.path(), true);
    let mut connection = connect(&on);
    for params in [
        json!({"workflow": "std:x"}),
        json!({"workflow": "std:none", "environment_id": "home"}),
        json!({"workflow": "std:x", "session_id": "no-such-session"}),
    ] {
        assert!(rpc(&mut connection, "workflows.run", params).await.is_err());
    }
    assert!(!on.send_offering_workflow("no-such-session", "go".into()));
}

#[tokio::test]
async fn a_run_is_a_linked_session_that_cannot_start_another_and_stops() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let mut connection = connect(&state);
    let parent = rpc(
        &mut connection,
        "session.create",
        json!({"project_dir": project.path()}),
    )
    .await
    .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let name = listed["workflows"][0]["name"].clone();
    assert!(name.is_string(), "a shipped workflow is listed: {listed}");

    let run = rpc(
        &mut connection,
        "workflows.run",
        json!({"workflow": name, "session_id": parent}),
    )
    .await
    .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (of_parent, of_run) = (
        summary(&mut connection, &parent).await,
        summary(&mut connection, &run).await,
    );
    assert_eq!(of_run["kind"], "workflow");
    assert_eq!(of_run["environment_id"], of_parent["environment_id"]);
    assert_eq!(of_run["permission_mode"], of_parent["permission_mode"]);

    let nested = rpc(
        &mut connection,
        "workflows.run",
        json!({"workflow": name, "session_id": run}),
    )
    .await;
    assert!(nested.is_err());
    assert!(!state.send_offering_workflow(&run, "go".into()));

    rpc(
        &mut connection,
        "workflows.stop",
        json!({"session_id": run}),
    )
    .await
    .unwrap();
    let got = rpc(&mut connection, "workflows.get", json!({"session_id": run}))
        .await
        .unwrap();
    assert_ne!(got["run"]["status"], "running");
    // Stopping a run that is over changes nothing.
    let again = rpc(
        &mut connection,
        "workflows.stop",
        json!({"session_id": run}),
    )
    .await
    .unwrap();
    assert_eq!(again["stopped"], false);
}

#[tokio::test]
async fn archiving_a_running_run_cancels_it() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let mut connection = connect(&state);
    let parent = rpc(
        &mut connection,
        "session.create",
        json!({"project_dir": project.path()}),
    )
    .await
    .unwrap()["session_id"]
        .clone();
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let start = json!({"workflow": listed["workflows"][0]["name"], "session_id": parent});
    let run = rpc(&mut connection, "workflows.run", start).await.unwrap()["session_id"].clone();
    rpc(
        &mut connection,
        "session.archive",
        json!({"session_id": run}),
    )
    .await
    .unwrap();
    let got = rpc(&mut connection, "workflows.get", json!({"session_id": run}))
        .await
        .unwrap();
    assert_ne!(got["run"]["status"], "running");
}

#[tokio::test]
async fn a_second_run_queues_and_can_be_stopped_while_queued() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let mut connection = connect(&state);
    let parent = rpc(
        &mut connection,
        "session.create",
        json!({"project_dir": project.path()}),
    )
    .await
    .unwrap()["session_id"]
        .clone();
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let start = json!({"workflow": listed["workflows"][0]["name"], "session_id": parent});
    let first = rpc(&mut connection, "workflows.run", start.clone())
        .await
        .unwrap()["session_id"]
        .clone();
    let second = rpc(&mut connection, "workflows.run", start).await.unwrap()["session_id"].clone();
    let get = |id: &Value| json!({"session_id": id});
    let one = rpc(&mut connection, "workflows.get", get(&first))
        .await
        .unwrap();
    let two = rpc(&mut connection, "workflows.get", get(&second))
        .await
        .unwrap();
    // The default is one run at once; without a model the first may already be over.
    if one["run"]["status"] == "running" {
        assert_eq!(two["run"]["status"], "queued");
        let stopped = rpc(&mut connection, "workflows.stop", get(&second))
            .await
            .unwrap();
        assert_eq!(stopped["stopped"], true);
        let two = rpc(&mut connection, "workflows.get", get(&second))
            .await
            .unwrap();
        assert_eq!(two["run"]["status"], "stopped");
    }
}

#[tokio::test]
async fn a_run_started_from_an_agents_session_stays_that_agents() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let mut connection = connect(&state);
    let environment = rpc(
        &mut connection,
        "environments.create",
        json!({"name": "Work", "folders": [project.path()]}),
    )
    .await
    .unwrap()["id"]
        .clone();
    let agent = rpc(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": environment, "name": "Planner", "role": "Plans."}),
    )
    .await
    .unwrap();
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let start = json!({"workflow": listed["workflows"][0]["name"],
        "session_id": agent["session_id"]});
    let run = rpc(&mut connection, "workflows.run", start).await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let file = format!("{run}.meta.json");
    let mut folders = vec![home.path().to_path_buf()];
    let mut meta = None;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else if entry.file_name() == file.as_str() {
                meta = std::fs::read_to_string(entry.path()).ok();
            }
        }
    }
    let meta: Value = serde_json::from_str(&meta.expect("the run is recorded")).unwrap();
    assert_eq!(meta["agent_id"], agent["id"]);
}

#[tokio::test]
async fn a_queued_runs_wall_time_is_counted_from_its_turn() {
    // Connections wait in the backlog unanswered, so the first run stays busy.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://{}/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = true\n",
        silent.local_addr().unwrap()
    );
    let state = common::config::configured_daemon(
        home.path(),
        &config,
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    let mut connection = connect(&state);
    let parent = rpc(
        &mut connection,
        "session.create",
        json!({"project_dir": project.path()}),
    )
    .await
    .unwrap()["session_id"]
        .clone();
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let start = json!({"workflow": listed["workflows"][0]["name"], "session_id": parent});
    let first = rpc(&mut connection, "workflows.run", start.clone())
        .await
        .unwrap()["session_id"]
        .clone();
    let second = rpc(&mut connection, "workflows.run", start).await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let journal = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("workflow-runs")
        .join(&second)
        .join("run.json");
    let header = || -> Value { serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap() };
    let mut waiting = header();
    waiting["started_ms"] = json!(1000);
    std::fs::write(&journal, waiting.to_string()).unwrap();

    rpc(
        &mut connection,
        "workflows.stop",
        json!({"session_id": first}),
    )
    .await
    .unwrap();
    assert!(header()["started_ms"].as_u64().unwrap() > 1000);
}
