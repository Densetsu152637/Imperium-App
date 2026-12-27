//! Phase 6 exit criterion (first half): a schedule runs in the daemon with no window open and
//! every connected client is notified when it completes. Then the tasks clients store: they are
//! checked, kept across a restart, and started by their triggers once approved.

mod common;

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use imperium_core::{AccessToken, Connection, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::{Outcome, codes};
use imperium_protocol::methods::{EnvironmentCreateParams, EnvironmentInfo};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// A model that answers every request with a short report.
async fn fake_model() -> String {
    common::http::serve_completions(|| async {
        let chunk = json!({"choices":[{"delta":{"content":"Triaged 3 issues."}}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

#[tokio::test]
async fn schedules_run_without_a_window_and_notify_clients() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let project_path = project.path().display().to_string().replace('\\', "/");
    let echo = "echo nightly audit done";
    let config = format!(
        r#"
        [models]
        default = "fake:model"
        [endpoints.fake]
        base_url = "{model}"
        [memory]
        enabled = false

        [[schedules]]
        id = "triage"
        trigger = {{ every = "1s" }}
        action = {{ project = "{project_path}", prompt = "Triage new issues." }}

        [[schedules]]
        id = "audit"
        trigger = {{ every = "1s" }}
        action = {{ project = "{project_path}", command = "{echo}" }}

        [[schedules]]
        id = "later"
        trigger = {{ cron = "0 3 * * *" }}
        action = {{ project = "{project_path}", command = "{echo}" }}
        "#,
        model = fake_model().await
    );
    let settings = common::config::settings(config);
    let daemon =
        imperium_core::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/rpc", listener.local_addr().unwrap());
    tokio::spawn(imperium_core::serve(
        listener,
        AccessToken::from("secret".to_string()),
        std::sync::Arc::clone(&daemon),
        std::future::pending(),
    ));

    // A client connects, as the desktop or phone app would, then the scheduler starts.
    let mut request = url.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", "Bearer secret".parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let handshake = json!({"jsonrpc":"2.0","id":1,"method":"system.handshake","params":{
        "client":{"name":"test","version":"0"},"protocol":PROTOCOL_VERSION}});
    socket
        .send(Message::Text(handshake.to_string().into()))
        .await
        .unwrap();
    socket.next().await.unwrap().unwrap();
    daemon.start_scheduler();

    let mut completed: Vec<(String, Value)> = Vec::new();
    while completed.len() < 2 {
        let message = tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .expect("a schedule event within 20 s")
            .unwrap()
            .unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["method"] != "schedule.event" {
            continue;
        }
        let params = value["params"].clone();
        let id = params["schedule_id"].as_str().unwrap().to_string();
        assert_ne!(params["status"], "failed", "{params}");
        if params["status"] == "completed" && !completed.iter().any(|(seen, _)| *seen == id) {
            completed.push((id, params));
        }
    }
    let triage = &completed.iter().find(|(id, _)| id == "triage").unwrap().1;
    assert_eq!(triage["summary"], "Triaged 3 issues.");
    let session_id = triage["session_id"].as_str().unwrap();
    assert!(daemon.session(session_id).is_some());
    let audit = &completed.iter().find(|(id, _)| id == "audit").unwrap().1;
    assert!(
        audit["summary"]
            .as_str()
            .unwrap()
            .contains("nightly audit done")
    );

    // The listing shows each schedule's history and next run; the run survives a reload.
    let list = json!({"jsonrpc":"2.0","id":2,"method":"schedules.list"});
    socket
        .send(Message::Text(list.to_string().into()))
        .await
        .unwrap();
    let rows = loop {
        let message = socket.next().await.unwrap().unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["id"] == 2 {
            break value["result"]["schedules"].as_array().unwrap().clone();
        }
    };
    let later = rows.iter().find(|row| row["id"] == "later").unwrap();
    assert!(later["last_run"].is_null() && later["next_run"].is_string());
    assert_eq!(
        rows.iter().find(|row| row["id"] == "audit").unwrap()["last_ok"],
        true
    );
    assert!(home.path().join("data/schedules/runs.jsonl").is_file());
}

/// A daemon whose data stays in `home`, with one `[[schedules]]` entry that is never due.
fn daemon_in(home: &tempfile::TempDir, extra: &str) -> Arc<DaemonState> {
    let folder = home.path().display().to_string().replace('\\', "/");
    let config = format!(
        r#"
        [models]
        default = "fake:model"
        [endpoints.fake]
        base_url = "http://127.0.0.1:9/v1"
        [memory]
        enabled = false
        {extra}

        [[schedules]]
        id = "report"
        trigger = {{ at = "2099-01-01 00:00" }}
        action = {{ project = "{folder}", agent = "ping" }}
        "#
    );
    let settings = common::config::settings(config);
    let daemon = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    daemon.start_scheduler();
    daemon
}

/// An environment on two new folders in `home`; the first is a git folder when `git`.
fn environment(
    daemon: &DaemonState,
    home: &tempfile::TempDir,
    name: &str,
    git: bool,
) -> EnvironmentInfo {
    let folders = ["one", "two"].map(|folder| {
        let folder = home.path().join(name).join(folder);
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        folder.display().to_string()
    });
    if git {
        std::fs::create_dir(home.path().join(name).join("one/.git")).unwrap();
    }
    daemon
        .environments()
        .create(EnvironmentCreateParams {
            name: name.into(),
            folders: folders.to_vec(),
            ..EnvironmentCreateParams::default()
        })
        .unwrap()
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, (i32, String)> {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let handled = connection.handle_text(&request.to_string());
    match handled.response.expect("an immediate reply").outcome {
        Outcome::Result(result) => Ok(result),
        Outcome::Error(error) => Err((error.code, error.message)),
    }
}

fn shake_hands(mut connection: Connection) -> Connection {
    let hello = json!({"client": {"name": "test", "version": "0"}, "protocol": PROTOCOL_VERSION});
    call(&mut connection, "system.handshake", hello).unwrap();
    connection
}

/// A connection that counts as the user's own.
fn user(daemon: &Arc<DaemonState>) -> Connection {
    shake_hands(Connection::new(Arc::clone(daemon)).as_desktop_app_for_tests())
}

fn rows(connection: &mut Connection) -> Vec<Value> {
    let listing = call(connection, "schedules.list", json!({})).unwrap();
    listing["schedules"].as_array().unwrap().clone()
}

/// The least a task needs.
fn task_in(environment: &str) -> Value {
    json!({
        "name": "Nightly",
        "triggers": [{"kind": "every", "interval": "1s"}],
        "prompt": "Look at the build.",
        "environment": environment,
    })
}

/// `base` with the fields of `changes` in place of its own.
fn with(mut base: Value, changes: &Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        base[key] = value.clone();
    }
    base
}

#[tokio::test]
async fn a_task_with_every_field_round_trips_and_survives_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let env = environment(&daemon, &home, "app", true);
    let sub = std::path::Path::new(&env.folders[1]).join("sub");
    let mut app = user(&daemon);
    let given = json!({
        "name": "Nightly audit",
        "enabled": false,
        "triggers": [
            {"kind": "cron", "expression": "0 3 * * *", "tz": "Europe/Paris"},
            {"kind": "every", "interval": "2h"},
            {"kind": "at", "time": "2099-01-01 08:00"},
            {"kind": "on_daemon_start"},
        ],
        "jitter": "5m",
        "prompt": "Audit the dependencies.",
        "environment": env.id,
        "folders": [env.folders[0], sub.display().to_string()],
        "profile": "aedile",
        "model": "fake:model",
        "mode": "code",
        "permission": "plan",
        "allow": ["Bash(cargo audit)", "Read"],
        "worktree": {"enabled": true, "name": "audit-{run}"},
        "budget": {"tokens": 200_000, "seconds": 900, "cost_usd": 1.5},
        "missed": "run_all",
        "catchup_max": 5,
        "overlap": "allow",
        "notify": ["os", "failure_only"],
        "prefer_quiet": true,
        "max_defer": "3h",
    });
    let created = call(&mut app, "schedules.create", json!({"task": given})).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    // Every field comes back as given, with what the daemon sets beside them.
    let expected = with(given, &json!({"id": id, "origin": "user"}));
    assert_eq!(created["task"], expected);

    // A change touches the fields it names; an empty text clears one.
    let changes = json!({"name": "Weekly audit", "jitter": ""});
    let updated = call(
        &mut app,
        "schedules.update",
        json!({"id": id, "task": changes}),
    )
    .unwrap();
    let mut expected = with(expected, &json!({"name": "Weekly audit"}));
    expected.as_object_mut().unwrap().remove("jitter");
    assert_eq!(updated["task"], expected);

    let enabled = json!({"id": id, "enabled": true});
    let enabled = call(&mut app, "schedules.enable", enabled).unwrap();
    let expected = with(expected, &json!({"enabled": true}));
    assert_eq!(enabled["task"], expected);

    let before = rows(&mut app);
    let row = before.iter().find(|row| row["id"] == id.as_str()).unwrap();
    assert_eq!(row["task"], expected);
    assert_eq!(row["name"], "Weekly audit");
    assert_eq!(
        row["trigger"],
        "cron 0 3 * * * (Europe/Paris); every 2h; at 2099-01-01 08:00; on daemon start"
    );
    drop(app);
    drop(daemon);

    let daemon = daemon_in(&home, "");
    let mut app = user(&daemon);
    // Its `on_daemon_start` is recorded as a run of its own, which the comparison leaves out.
    let unrun = |rows: Vec<Value>| -> Vec<Value> {
        rows.into_iter()
            .map(|row| with(row, &json!({"last_run": null, "last_ok": null})))
            .collect()
    };
    assert_eq!(unrun(rows(&mut app)), unrun(before));
    call(&mut app, "schedules.delete", json!({"id": id})).unwrap();
    assert_eq!(rows(&mut app).len(), 1, "only the configuration's entry");
    let again = call(&mut app, "schedules.delete", json!({"id": id}));
    assert_eq!(again.unwrap_err().0, codes::INVALID_PARAMS);
}

/// The least a task needs is stored with the safe defaults: `auto`, the first folder only,
/// nothing allowed, an hour.
#[tokio::test]
async fn a_task_that_names_no_permission_stores_auto_and_the_first_folder() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let env = environment(&daemon, &home, "app", false);
    let mut app = user(&daemon);
    // An environment may be named; its id is what is stored.
    let created = call(
        &mut app,
        "schedules.create",
        json!({"task": task_in("App")}),
    )
    .unwrap();
    let task = &created["task"];
    assert_eq!(task["permission"], "auto");
    assert_eq!(task["environment"], env.id.as_str());
    assert_eq!(task["folders"], json!([env.folders[0]]));
    assert_eq!(task["allow"], json!([]));
    assert_eq!(task["budget"], json!({"seconds": 3600}));
    assert_eq!(task["missed"], "run_once_on_wake");
    assert_eq!(task["catchup_max"], 3);
    assert!(task["approved_hash"].is_null());

    // An update that names no permission leaves a stricter one as it is.
    let id = &task["id"];
    for changes in [
        json!({"permission": "plan"}),
        json!({"prompt": "Only look."}),
    ] {
        let changed = json!({"id": id, "task": changes});
        let changed = call(&mut app, "schedules.update", changed).unwrap();
        assert_eq!(changed["task"]["permission"], "plan");
    }
}

#[tokio::test]
async fn a_task_that_may_not_be_stored_is_refused_at_create_and_at_update() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let env = environment(&daemon, &home, "app", false);
    let outside = home.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let climbing = std::path::Path::new(&env.folders[0]).join("../../outside");
    let mut app = user(&daemon);
    let good = task_in(&env.id);
    let stored = call(&mut app, "schedules.create", json!({"task": good})).unwrap();
    let id = stored["task"]["id"].clone();
    for (changes, reason) in [
        (
            json!({"permission": "full"}),
            "never runs with permission full",
        ),
        (json!({"environment": ""}), "needs an environment"),
        (json!({"environment": "nowhere"}), "no environment"),
        (
            json!({"folders": [outside.display().to_string()]}),
            "not inside any folder",
        ),
        (
            json!({"folders": [climbing.display().to_string()]}),
            "not inside any folder",
        ),
        (
            json!({"worktree": {"enabled": true}}),
            "not in a git repository",
        ),
        (json!({"triggers": []}), "triggers"),
        (
            json!({"triggers": [{"kind": "cron", "expression": "soon"}]}),
            "triggers",
        ),
        (
            json!({"triggers": [{"kind": "cron", "expression": "0 3 * * *", "tz": "Mars/Olympus"}]}),
            "not a known time zone",
        ),
        (json!({"prompt": " "}), "prompt"),
        (json!({"allow": ["Bash(unclosed"]}), "allow"),
        (json!({"budget": {"tokens": 0}}), "budget"),
        (json!({"catchup_max": 0}), "catchup_max"),
        (json!({"max_defer": "later"}), "max_defer"),
        (json!({"origin": "config"}), "unknown field"),
        (json!({"approved_hash": "x"}), "unknown field"),
    ] {
        let create = json!({"task": with(good.clone(), &changes)});
        let update = json!({"id": id, "task": changes});
        for (method, params) in [("schedules.create", create), ("schedules.update", update)] {
            let (code, message) = call(&mut app, method, params).unwrap_err();
            assert_eq!(code, codes::INVALID_PARAMS, "{method}: {message}");
            assert!(message.contains(reason), "{method}: {message}");
        }
    }
    // A task with no environment field at all.
    let mut bare = good;
    bare.as_object_mut().unwrap().remove("environment");
    let (_, message) = call(&mut app, "schedules.create", json!({"task": bare})).unwrap_err();
    assert!(message.contains("needs an environment"), "{message}");
    // Nothing was stored or changed.
    let listed = rows(&mut app);
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1]["task"], stored["task"]);
}

/// The configuration's schedules are listed as before, with their origin, and only their file
/// changes them.
#[tokio::test]
async fn a_configured_schedule_keeps_its_row_and_is_changed_only_in_its_file() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let mut app = user(&daemon);
    let before = rows(&mut app);
    let folder = home.path().display().to_string().replace('\\', "/");
    let next_run = before[0]["next_run"].as_str().unwrap();
    assert!(next_run.starts_with("2099-01-01T00:00:00"), "{next_run}");
    assert_eq!(
        before[0],
        json!({
            "id": "report",
            "enabled": true,
            "trigger": "at 2099-01-01 00:00",
            "action": "agent",
            "project": folder,
            "environment": null,
            "next_run": next_run,
            "last_run": null,
            "last_ok": null,
            "running": false,
            "deferred": null,
            "problem": null,
            "origin": "config",
        })
    );
    let file = daemon.paths().user_config_file().display().to_string();
    for (method, params) in [
        (
            "schedules.update",
            json!({"id": "report", "task": {"name": "x"}}),
        ),
        (
            "schedules.enable",
            json!({"id": "report", "enabled": false}),
        ),
        ("schedules.delete", json!({"id": "report"})),
    ] {
        let (code, message) = call(&mut app, method, params).unwrap_err();
        assert_eq!(code, codes::INVALID_PARAMS);
        assert!(message.contains(&file), "{method}: {message}");
    }
    assert_eq!(rows(&mut app), before);
}

/// An approved task runs once at a daemon start, however many clients connect, in a session
/// that carries it. One in `auto` is recorded as skipped, with no other mode put in its place.
#[tokio::test]
async fn a_stored_task_runs_at_a_daemon_start_and_auto_does_not() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let env = environment(&daemon, &home, "app", false);
    let mut app = user(&daemon);
    let mut ids = Vec::new();
    for permission in ["auto", "plan"] {
        let changes = json!({
            "triggers": [{"kind": "on_daemon_start"}],
            "permission": permission,
        });
        let task = with(task_in(&env.id), &changes);
        let created = call(&mut app, "schedules.create", json!({"task": task})).unwrap();
        ids.push(created["task"]["id"].as_str().unwrap().to_string());
    }
    drop(app);
    drop(daemon);

    let folder = home.path().display().to_string().replace('\\', "/");
    let config = format!(
        r#"
        [models]
        default = "fake:model"
        [endpoints.fake]
        base_url = "{model}"
        [memory]
        enabled = false

        [[schedules]]
        id = "report"
        trigger = {{ at = "2099-01-01 00:00" }}
        action = {{ project = "{folder}", agent = "ping" }}
        "#,
        model = fake_model().await
    );
    let settings = common::config::settings(config);
    let daemon = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    daemon.start_scheduler();
    let mut app = user(&daemon);
    let _second = user(&daemon);
    let history = |app: &mut Connection, id: &str| {
        let answer = call(app, "schedules.history", json!({"id": id})).unwrap();
        answer["runs"].as_array().unwrap().clone()
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        while history(&mut app, &ids[1])
            .first()
            .is_none_or(|run| run["status"] != "completed")
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the run completes within 20 s");
    let runs = history(&mut app, &ids[1]);
    assert_eq!(runs.len(), 1, "once per daemon start: {runs:?}");
    let session = runs[0]["session_id"].as_str().unwrap();
    assert!(daemon.session(session).is_some());
    let skipped = history(&mut app, &ids[0]);
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    // No classifier is measured yet: the run waits for the user and no tool runs.
    assert_eq!(skipped[0]["status"], "needs_you");
    assert_eq!(skipped[0]["reason"], "auto unavailable");
    assert!(skipped[0].get("session_id").is_none());
}

#[tokio::test]
async fn an_unapproved_task_never_starts_until_the_user_approves_what_was_shown() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let env = environment(&daemon, &home, "app", false);
    let mut app = user(&daemon);
    let given = json!({"task": task_in(&env.id), "as_agent": true});
    let created = call(&mut app, "schedules.create", given).unwrap();
    assert_eq!(created["task"]["origin"], "agent");
    assert!(created["task"].get("approved_hash").is_none());
    let id = created["task"]["id"].clone();
    let (_, message) = call(&mut app, "schedules.run", json!({"id": id})).unwrap_err();
    assert!(message.contains("not approved"), "{message}");
    let problem = rows(&mut app)[1]["problem"].as_str().unwrap().to_string();
    let hash = problem
        .split("(hash ")
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap();
    for wrong in [json!({"id": id}), json!({"id": id, "hash": "0"})] {
        let (code, message) = call(&mut app, "schedules.approve", wrong).unwrap_err();
        assert_eq!(code, codes::INVALID_PARAMS, "{message}");
    }
    let mut agent = shake_hands(Connection::new(Arc::clone(&daemon)));
    let given = json!({"id": id, "hash": hash});
    let (code, _) = call(&mut agent, "schedules.approve", given.clone()).unwrap_err();
    assert_eq!(code, codes::FORBIDDEN);
    let approved = call(&mut app, "schedules.approve", given).unwrap();
    assert_eq!(approved["task"]["approved_hash"], hash);
    let renamed = json!({"id": id, "task": {"name": "other"}});
    let renamed = call(&mut app, "schedules.update", renamed).unwrap();
    assert_eq!(renamed["task"]["approved_hash"], hash);
    let changed = json!({"id": id, "task": {"name": "third"}, "as_agent": true});
    let changed = call(&mut app, "schedules.update", changed).unwrap();
    assert!(changed["task"].get("approved_hash").is_none());
}

/// On a server nobody can be told from the user, so what is stored there is an agent's.
#[tokio::test]
async fn a_task_stored_on_a_server_counts_as_an_agents() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "[daemon]\n        server = true");
    let env = environment(&daemon, &home, "app", false);
    let mut caller = shake_hands(Connection::new(Arc::clone(&daemon)));
    let task = json!({"task": task_in(&env.id)});
    let created = call(&mut caller, "schedules.create", task).unwrap();
    assert_eq!(created["task"]["origin"], "agent");
}

/// A scheduled run's process looks like any other agent's to the daemon, so while one runs every
/// schedule method is refused to all but the user. A changed entry waits in the approvals queue.
#[tokio::test]
async fn a_caller_in_a_scheduled_run_is_refused_every_schedule_method() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().display().to_string().replace('\\', "/");
    let long = format!(
        r#"[[schedules]]
        id = "long"
        trigger = {{ every = "24h" }}
        action = {{ command = "sleep 5", project = "{folder}" }}"#
    );
    let daemon = daemon_in(&home, &long);
    let env = environment(&daemon, &home, "app", false);
    let mut app = user(&daemon);
    call(&mut app, "schedules.run", json!({"id": "long"})).unwrap();
    let mut agent = shake_hands(Connection::new(Arc::clone(&daemon)));
    for (method, params) in [
        ("schedules.list", json!({})),
        ("schedules.create", json!({"task": task_in(&env.id)})),
        ("schedules.update", json!({"id": "long", "task": {}})),
        ("schedules.enable", json!({"id": "long", "enabled": false})),
        ("schedules.delete", json!({"id": "long"})),
        ("schedules.run", json!({"id": "long"})),
        ("schedules.approve", json!({"id": "long", "hash": "0"})),
        ("schedules.history", json!({})),
        ("schedules.stop", json!({"run_id": "long-1"})),
    ] {
        let (code, message) = call(&mut agent, method, params).unwrap_err();
        assert_eq!(code, codes::FORBIDDEN, "{method}: {message}");
    }
    drop(agent);
    drop(app);
    drop(daemon);

    // The entry changed while the daemon was down: it waits, and asks in the queue.
    let daemon = daemon_in(&home, &long.replace("sleep 5", "sleep 6"));
    let mut app = user(&daemon);
    let queue = call(&mut app, "approvals.list", json!({})).unwrap();
    assert_eq!(queue["approvals"].as_array().unwrap().len(), 1, "{queue}");
    assert_eq!(queue["approvals"][0]["kind"], "schedule");
    let (_, message) = call(&mut app, "schedules.run", json!({"id": "long"})).unwrap_err();
    assert!(message.contains("not approved"), "{message}");
}

#[tokio::test]
async fn an_auto_call_that_is_not_allowed_pauses_the_run_and_only_the_user_answers_it() {
    let home = tempfile::tempdir().unwrap();
    // The agent writes a file; the classifier (a request with no tools) does not allow it.
    let model = common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let classifying = body["tools"].as_array().is_none_or(Vec::is_empty);
        let done = messages.iter().any(|m| m["role"] == "tool");
        let delta = if classifying {
            json!({"content": r#"{"verdict":"ask","reason":"not asked for"}"#})
        } else if done {
            json!({"content": "Done."})
        } else {
            let arguments = json!({"path": "made.txt", "content": "x"}).to_string();
            json!({"tool_calls": [{"index": 0, "id": "c0",
                "function": {"name": "write_file", "arguments": arguments}}]})
        };
        let chunk = json!({"choices": [{"delta": delta}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await;
    let config = format!(
        "[models]\ndefault = \"fake:model\"\n[endpoints.fake]\nbase_url = \"{model}\"\n\
         [memory]\nenabled = false\n"
    );
    let daemon = DaemonState::new(
        imperium_config::Paths::under(home.path()),
        common::config::settings(config),
        None,
    );
    daemon.start_scheduler();
    daemon
        .scheduler()
        .unwrap()
        .measure_classifier_for_test("fake:model");
    let env = environment(&daemon, &home, "app", false);
    let mut app = user(&daemon);
    let task = with(
        task_in(&env.id),
        &json!({"permission": "auto", "triggers": [{"kind": "at", "time": "2099-01-01 00:00"}]}),
    );
    let created = call(&mut app, "schedules.create", json!({"task": task})).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    call(&mut app, "schedules.run", json!({"id": id})).unwrap();

    let run = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let answer = call(&mut app, "schedules.history", json!({"id": id})).unwrap();
            let run = answer["runs"][0].clone();
            if run["status"] == "needs_you" {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the run pauses within 20 s");
    assert!(run["session_id"].is_string(), "{run}");
    // Nothing was written, and nothing was recorded as having run.
    assert!(!home.path().join("app/one/made.txt").exists());
    let calls = home.path().join("data/schedules/auto-calls.jsonl");
    assert!(
        std::fs::read_to_string(calls)
            .unwrap_or_default()
            .is_empty()
    );
}

#[tokio::test]
async fn the_kill_switch_survives_a_restart_and_holds_every_start() {
    let home = tempfile::tempdir().unwrap();
    let daemon = daemon_in(&home, "");
    let env = environment(&daemon, &home, "app", false);
    let mut app = user(&daemon);
    let task = with(
        task_in(&env.id),
        &json!({"permission": "dont_ask", "triggers": [{"kind": "at", "time": "2099-01-01 00:00"}]}),
    );
    let created = call(&mut app, "schedules.create", json!({"task": task})).unwrap();
    let id = created["task"]["id"].as_str().unwrap().to_string();
    let paused = call(&mut app, "schedules.kill_switch", json!({"engaged": true})).unwrap();
    assert_eq!(paused["engaged"], true);
    drop(app);
    drop(daemon);

    let daemon = daemon_in(&home, "");
    let mut app = user(&daemon);
    let read = call(&mut app, "schedules.kill_switch", json!({})).unwrap();
    assert_eq!(read["engaged"], true);
    assert!(call(&mut app, "schedules.run", json!({"id": id})).is_err());
    let history = call(&mut app, "schedules.history", json!({"id": id})).unwrap();
    assert_eq!(history["runs"][0]["status"], "skipped");
    assert_eq!(history["runs"][0]["reason"], "paused");
    let resumed = call(&mut app, "schedules.kill_switch", json!({"engaged": false})).unwrap();
    assert_eq!(resumed["engaged"], false);
}
