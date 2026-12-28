//! `workflows.*` through the daemon: what is refused, and a run linked to its starting session.

use crate::common::rpc::reply_message_60 as rpc;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

fn daemon(home: &Path, ratio: bool) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = {ratio}\n"
    );
    crate::common::config::configured_daemon(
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
        "session.control",
        json!({"session_id": run, "action": "archive"}),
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

/// Writes the user package `name` with `source` into the daemon's `home`.
fn package(home: &Path, name: &str, source: &str) {
    let folder = imperium_config::Paths::under(home)
        .config_dir()
        .join("harnesses")
        .join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("main.ratio"), source).unwrap();
}

/// A model that leaves its first request unanswered and answers the others; the count of the
/// requests it got.
async fn slow_once() -> (String, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&asked);
    let url = crate::common::http::serve_completions(move || {
        let seen = Arc::clone(&seen);
        async move {
            if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_secs(600)).await;
            }
            let chunk = json!({"choices": [{"delta": {"content": "report"}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await;
    (url, asked)
}

fn daemon_at(home: &Path, url: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = true\n"
    );
    crate::common::config::configured_daemon(
        home,
        &config,
        Arc::new(imperium_config::MemorySecrets::new()),
    )
}

/// Starts the user package `name` from a new session of `project`: its listed name and the
/// run's session.
async fn run_package(connection: &mut Connection, project: &Path, name: &str) -> (Value, String) {
    let parent = rpc(
        connection,
        "session.create",
        json!({"project_dir": project}),
    )
    .await
    .unwrap()["session_id"]
        .clone();
    let listed = rpc(connection, "workflows.list", json!({})).await.unwrap();
    let workflow = listed["workflows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"].as_str().is_some_and(|n| n.ends_with(name)))
        .unwrap_or_else(|| panic!("{name} is listed: {listed}"))["name"]
        .clone();
    let start = json!({"workflow": workflow, "session_id": parent});
    let run = rpc(connection, "workflows.run", start).await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    (workflow, run)
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

async fn run_status(connection: &mut Connection, run: &str, wanted: &str) {
    let mut last = Value::Null;
    let ended = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let got = rpc(connection, "workflows.get", json!({"session_id": run}))
                .await
                .unwrap();
            last = got["run"].clone();
            if last["status"] == wanted {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(ended.is_ok(), "the run is not {wanted}: {last}");
}

/// Resumes a run that is shown as stopped. Its cancelled turn may still be ending, and then the
/// daemon refuses with exactly that reason and the resume is asked for again.
async fn resume_stopped(connection: &mut Connection, resume: Value) {
    let resumed = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match rpc(connection, "workflows.run", resume.clone()).await {
                Ok(_) => return,
                Err(why) => assert_eq!(why, "the run is still stopping; try again in a moment"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(resumed.is_ok(), "the run never finished stopping");
}

const QUICK: &str = r#"meta { name: "quick", version: "0.1.0", description: "Reports at once" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  { text: "done", ok: true }
}
"#;

const SLOW: &str = r#"meta { name: "slow", version: "0.1.0", description: "One model call" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let reply = model.chat(conv)
  { text: reply.text, ok: true }
}
"#;

const PARENT: &str = r#"meta { name: "parent", version: "0.1.0", description: "One subagent" }

@task
pub harness task(task: TaskInput) -> Report
  with { context: main }
{
  let conv = context.main()
  context.append_task(conv, task)
  let child = agents.spawn("work")
  let got = agents.join(child)
  { text: "joined", ok: true }
}
"#;

#[tokio::test]
async fn a_completed_run_does_not_start_again_on_a_follow_up_message() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    package(home.path(), "quick", QUICK);
    let (url, asked) = slow_once().await;
    let state = daemon_at(home.path(), &url);
    let mut connection = connect(&state);
    let (_, run) = run_package(&mut connection, project.path(), "quick").await;
    run_status(&mut connection, &run, "completed").await;

    let session = state.session(&run).unwrap();
    let mut events = session.subscribe();
    session.send("again".into()).unwrap();
    let again = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let SessionEvent::TurnCompleted { .. } = events.recv().await.unwrap().event {
                return;
            }
        }
    })
    .await;
    assert!(again.is_err(), "the package ran a second time");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_run_stopped_as_a_session_resumes_its_open_model_call() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    package(home.path(), "slow", SLOW);
    let (url, asked) = slow_once().await;
    let state = daemon_at(home.path(), &url);
    let mut connection = connect(&state);
    let (workflow, run) = run_package(&mut connection, project.path(), "slow").await;
    until("the model call", || asked.load(Ordering::SeqCst) == 1).await;

    state.session(&run).unwrap().stop();
    run_status(&mut connection, &run, "stopped").await;
    let resume = json!({"workflow": workflow, "resume": run});
    resume_stopped(&mut connection, resume).await;
    // The cancelled call is not replayed as the run's outcome: it is made again.
    run_status(&mut connection, &run, "completed").await;
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_resumed_run_joins_the_child_it_had_started() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    package(home.path(), "parent", PARENT);
    let (url, asked) = slow_once().await;
    let state = daemon_at(home.path(), &url);
    let mut connection = connect(&state);
    let (workflow, run) = run_package(&mut connection, project.path(), "parent").await;
    until("the child's model call", || {
        asked.load(Ordering::SeqCst) == 1
    })
    .await;

    rpc(
        &mut connection,
        "workflows.stop",
        json!({"session_id": run}),
    )
    .await
    .unwrap();
    run_status(&mut connection, &run, "stopped").await;
    let resume = json!({"workflow": workflow, "resume": run});
    resume_stopped(&mut connection, resume).await;
    run_status(&mut connection, &run, "completed").await;
    let history = state.session(&run).unwrap().subscribe_with_history().0;
    let spawned = history
        .iter()
        .filter(|event| matches!(event.event, SessionEvent::TaskSpawned { .. }))
        .count();
    assert_eq!(spawned, 1, "no second child");
}

#[tokio::test]
async fn a_run_that_never_had_its_turn_is_started_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let mut connection = connect(&state);
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let created = rpc(
        &mut connection,
        "session.create",
        json!({"project_dir": project.path()}),
    )
    .await
    .unwrap();
    let start = json!({"workflow": listed["workflows"][0]["name"],
        "session_id": created["session_id"]});
    let run = rpc(&mut connection, "workflows.run", start).await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let _ = rpc(
        &mut connection,
        "workflows.stop",
        json!({"session_id": run}),
    )
    .await;
    let session = state.session(&run).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while session.turn_message().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run ends");

    // As a daemon that stopped while the run waited for its turn leaves it.
    let dir = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("workflow-runs")
        .join(&run);
    let header = std::fs::read_to_string(dir.join("run.json")).unwrap();
    let mut header: Value = serde_json::from_str(&header).unwrap();
    header["status"] = json!("queued");
    std::fs::write(dir.join("run.json"), header.to_string()).unwrap();
    let _ = std::fs::remove_file(dir.join("tape.jsonl"));

    state.resume_workflows();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !dir.join("tape.jsonl").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run had its turn");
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
    let state = crate::common::config::configured_daemon(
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

/// What a session wrote into a run's arguments stays on that session's model.
#[tokio::test]
async fn a_run_started_from_a_session_takes_its_model() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), true);
    let mut connection = connect(&state);
    let parent = rpc(
        &mut connection,
        "session.create",
        json!({"project_dir": project.path(), "model": "fake:other"}),
    )
    .await
    .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let listed = rpc(&mut connection, "workflows.list", json!({}))
        .await
        .unwrap();
    let start = json!({"workflow": listed["workflows"][0]["name"], "session_id": parent});
    let run = rpc(&mut connection, "workflows.run", start).await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        summary(&mut connection, &run).await["model"],
        summary(&mut connection, &parent).await["model"]
    );
}
