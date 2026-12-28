//! An environment holds zero or more persistent agents. A new one has none; agents of one
//! environment run independently, each with its own name, role and conversation; an environment
//! saved with the old single persistent session gets it back as an agent, history and all; and
//! the deprecated `persistent_agent` field still works for one protocol minor.

use crate::common::config::fake_daemon as daemon;
use crate::common::http::sse;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};
use tokio::net::TcpListener;

type Log = Arc<Mutex<Vec<Value>>>;

/// Opens (`send(true)`) the sessions the fake model holds back.
type Gate = Arc<tokio::sync::watch::Sender<bool>>;

/// Answers "Echo: <last user message>" and records every request. An agent asked to "please
/// start a session" does, and a session told "slow job" answers only once the gate is open.
async fn fake_model(log: Log) -> String {
    fake_model_gated(log, Arc::new(tokio::sync::watch::channel(true).0)).await
}

async fn fake_model_gated(log: Log, gate: Gate) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
            let log = Arc::clone(&log);
            let gate = Arc::clone(&gate);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let last_user = messages.iter().rposition(|m| m["role"] == "user");
                let said = last_user
                    .and_then(|at| messages[at]["content"].as_str())
                    .unwrap_or_default()
                    .to_string();
                let tools_since = last_user.map_or(0, |at| {
                    messages[at..].iter().filter(|m| m["role"] == "tool").count()
                });
                let system = messages[0]["content"].as_str().unwrap_or_default().to_string();
                log.lock().unwrap().push(body);
                if said.starts_with("slow job") {
                    let _ = gate.subscribe().wait_for(|open| *open).await;
                }
                let reply = if system.contains("persistent agents") && said.starts_with("please start a session") {
                    if tools_since == 0 {
                        let arguments = json!({"brief": said.replace("please start a session", "slow job")});
                        sse(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1",
                            "function":{"name":"start_session","arguments":arguments.to_string()}}]}}]}))
                    } else {
                        sse(json!({"choices":[{"delta":{"content":"Started."}}]}))
                    }
                } else {
                    sse(json!({"choices":[{"delta":{"content":format!("Echo: {said}")}}]}))
                };
                ([("content-type", "text/event-stream")], reply)
            }
        }).await
}

fn try_call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    match handled.response {
        Some(Response {
            outcome: Outcome::Result(value),
            ..
        }) => Ok(value),
        Some(Response {
            outcome: Outcome::Error(error),
            ..
        }) => Err(error.message),
        None => panic!("no immediate reply to {method}"),
    }
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Value {
    try_call(connection, method, params).unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    // These tests drive the daemon as the user would: answers, rules, profiles and modes are
    // the user's own calls now, so every caller here stands in for the user's own process.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    );
    connection
}

/// Sends a message to a session and returns its reply.
async fn say(state: &Arc<DaemonState>, session_id: &str, text: &str) -> String {
    let session = state.session(session_id).unwrap();
    let mut events = session.subscribe();
    session.send(text.into()).unwrap();
    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TextDelta { text } => reply.push_str(&text),
                SessionEvent::TurnCompleted { .. } => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 30 s");
    reply
}

fn new_environment(connection: &mut Connection, folder: &std::path::Path) -> String {
    let env = call(
        connection,
        "environments.create",
        json!({"name": "Work", "folders": [folder]}),
    );
    env["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_new_environment_has_no_agents_and_nothing_starts() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());

    let listed = call(&mut connection, "environments.list", json!({}));
    let env = &listed["environments"][1];
    assert_eq!(env["agents"], json!([]));
    assert_eq!(env["persistent_agent"], false);
    assert!(env["agent_session_id"].is_null());
    let agents = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert_eq!(agents["agents"], json!([]));
    state.start_project_agents();
    assert!(state.project_agents().environment_agents().is_empty());
    assert!(state.sessions().is_empty());
}

#[tokio::test]
async fn two_agents_in_one_environment_run_independently() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());

    let planner = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "role": "Keep the roadmap current."}),
    );
    let reviewer = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Reviewer", "role": "Critique open designs."}),
    );
    assert_ne!(planner["session_id"], reviewer["session_id"]);
    assert_eq!(state.project_agents().agents_of(&id).len(), 2);
    // The same name twice is refused, ignoring case.
    let duplicate = try_call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "planner"}),
    );
    assert!(duplicate.unwrap_err().contains("already has an agent"));

    let planner_session = planner["session_id"].as_str().unwrap().to_string();
    let reviewer_session = reviewer["session_id"].as_str().unwrap().to_string();
    assert_eq!(
        say(&state, &planner_session, "plan the week").await,
        "Echo: plan the week"
    );
    assert_eq!(
        say(&state, &reviewer_session, "review the memory design").await,
        "Echo: review the memory design"
    );

    // Each has its own role in its own instructions, and its conversation holds only what it
    // was told.
    {
        let log = log.lock().unwrap();
        let system_of = |needle: &str| -> String {
            log.iter()
                .filter_map(|body| {
                    let messages = body["messages"].as_array()?;
                    let said = messages
                        .iter()
                        .any(|m| m["content"].as_str().is_some_and(|text| text == needle));
                    said.then(|| {
                        messages[0]["content"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string()
                    })
                })
                .next()
                .unwrap()
        };
        let planner_system = system_of("plan the week");
        assert!(
            planner_system.contains("Your name is Planner."),
            "{planner_system}"
        );
        assert!(planner_system.contains("Keep the roadmap current."));
        assert!(!planner_system.contains("Critique open designs."));
        let reviewer_system = system_of("review the memory design");
        assert!(reviewer_system.contains("Your name is Reviewer."));
        assert!(reviewer_system.contains("Critique open designs."));
        let reviewer_saw_planner = log.iter().any(|body| {
            body["messages"].as_array().is_some_and(|messages| {
                messages
                    .iter()
                    .any(|m| m["content"].as_str() == Some("plan the week"))
                    && messages
                        .iter()
                        .any(|m| m["content"].as_str() == Some("review the memory design"))
            })
        });
        assert!(!reviewer_saw_planner, "the agents share no conversation");
    }

    // Deleting one stops and archives it; the other keeps running.
    call(
        &mut connection,
        "environments.agent_delete",
        json!({"environment_id": id, "agent_id": planner["id"]}),
    );
    assert!(state.session(&planner_session).is_none());
    assert!(
        state
            .archived_sessions()
            .iter()
            .any(|s| s.session_id == planner_session)
    );
    assert!(state.session(&reviewer_session).is_some());
    assert_eq!(
        say(&state, &reviewer_session, "still here?").await,
        "Echo: still here?"
    );

    // Renaming restarts the agent with its conversation and shows the new name.
    let renamed = call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": reviewer["id"], "name": "Critic"}),
    );
    assert_eq!(renamed["name"], "Critic");
    assert_eq!(renamed["session_id"], reviewer_session.as_str());
    assert_eq!(
        renamed["started"], true,
        "an update says whether the agent is running"
    );
    assert!(renamed.get("reason").is_none());
    let session = state.session(&reviewer_session).unwrap();
    assert_eq!(state.summary(&session).title, "Work · Critic");
}

#[tokio::test]
async fn an_old_persistent_session_becomes_an_agent_with_its_history() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let url = fake_model(Arc::default()).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    // The deprecated field still turns an agent on.
    let env = call(
        &mut connection,
        "environments.update",
        json!({"id": id, "persistent_agent": true}),
    );
    assert_eq!(env["agents"].as_array().unwrap().len(), 1);
    assert_eq!(env["agents"][0]["name"], "Persistent agent");
    assert_eq!(env["persistent_agent"], true);
    let session_id = env["agent_session_id"].as_str().unwrap().to_string();
    assert_eq!(env["agents"][0]["session_id"], session_id.as_str());
    say(&state, &session_id, "remember this").await;
    drop((connection, state));

    // Rewrite the saved environments as an older daemon wrote them: one persistent session,
    // no agents.
    let file = home.path().join("data").join("environments.json");
    let file = if file.exists() {
        file
    } else {
        find_file(home.path(), "environments.json")
    };
    let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    for env in saved["environments"].as_array_mut().unwrap() {
        // Only the environment the test made; Home stays as it is.
        if env["builtin"] == true {
            continue;
        }
        let object = env.as_object_mut().unwrap();
        object.remove("agents");
        object.insert("persistent_agent".into(), json!(true));
        object.insert("agent_session_id".into(), json!(session_id));
    }
    std::fs::write(&file, saved.to_string()).unwrap();

    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let listed = call(&mut connection, "environments.list", json!({}));
    let env = &listed["environments"][1];
    assert_eq!(env["agents"].as_array().unwrap().len(), 1, "{env}");
    assert_eq!(env["agents"][0]["session_id"], session_id.as_str());
    state.start_project_agents();
    let session = state.session(&session_id).unwrap();
    // Its history came back, and it is titled after the agent now, not its first message.
    assert!(
        session
            .subscribe_with_history()
            .0
            .iter()
            .any(|event| matches!(&event.event, SessionEvent::TurnStarted { text, .. } if text == "remember this")),
        "its history came back"
    );
    assert_eq!(state.summary(&session).title, "Work · Persistent agent");
    assert!(state.summary(&session).persistent);
    // The migration was saved: another start finds the agent without migrating again.
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        saved["environments"][1]["agents"].as_array().unwrap().len(),
        1
    );

    // Turning the deprecated field off deletes the agents.
    call(
        &mut connection,
        "environments.update",
        json!({"id": id, "persistent_agent": false}),
    );
    assert!(state.project_agents().environment_agents().is_empty());
    let env = call(&mut connection, "environments.list", json!({}));
    assert_eq!(env["environments"][1]["agents"], json!([]));
    assert_eq!(env["environments"][1]["persistent_agent"], false);
}

fn find_file(root: &std::path::Path, name: &str) -> std::path::PathBuf {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.file_name().is_some_and(|n| n == name) {
                return path;
            }
        }
    }
    panic!("no {name} under {}", root.display());
}

// --- review follow-ups ---------------------------------------------------------------------

fn system_prompts_of(log: &Log, needle: &str) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .filter_map(|body| {
            let messages = body["messages"].as_array()?;
            let system = messages[0]["content"].as_str()?.to_string();
            system.contains(needle).then_some(system)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_syncs_start_each_agent_exactly_once() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    for round in 0..8 {
        state
            .environments()
            .add_agent(&id, &format!("Agent {round}"), None)
            .unwrap();
        // Several places sync at once (an RPC, a restart, the daemon start).
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let state = Arc::clone(&state);
                let id = id.clone();
                tokio::task::spawn_blocking(move || state.sync_environment_agent(&id))
            })
            .collect();
        for handle in handles {
            handle.await.unwrap();
        }
        assert_eq!(state.project_agents().agents_of(&id).len(), round + 1);
        assert_eq!(state.sessions().len(), round + 1, "no duplicate sessions");
    }
    // Every agent's recorded session is the one running, and nothing else is.
    let env = state.environments().get(&id).unwrap();
    let mut recorded: Vec<_> = env
        .agents
        .iter()
        .filter_map(|a| a.session_id.clone())
        .collect();
    let mut running: Vec<_> = state
        .sessions()
        .iter()
        .map(|s| s.id().to_string())
        .collect();
    recorded.sort();
    running.sort();
    assert_eq!(recorded, running);
}

#[tokio::test]
async fn an_unchanged_agent_is_not_restarted_and_a_restart_keeps_its_limits_and_reports() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    // The sessions the agent starts stay running until the test lets them finish.
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let state = daemon(
        home.path(),
        &fake_model_gated(Arc::clone(&log), Arc::clone(&gate)).await,
    );
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "role": "Plans."}),
    );
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let session_id = agent["session_id"].as_str().unwrap().to_string();
    let first = state.session(&session_id).unwrap();

    // Saving the same name and role (padded) restarts nothing.
    call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": agent_id, "name": " Planner ", "role": "Plans."}),
    );
    call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": agent_id}),
    );
    assert!(Arc::ptr_eq(&first, &state.session(&session_id).unwrap()));

    // One session started (it runs for eight seconds), then the agent is renamed: a restart.
    say(&state, &session_id, "please start a session one").await;
    call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": agent_id, "name": "Planner 2"}),
    );
    let second = state.session(&session_id).unwrap();
    assert!(
        !Arc::ptr_eq(&first, &second),
        "a changed name restarts the agent"
    );
    assert_eq!(state.summary(&second).title, "Work · Planner 2");

    // The count of sessions running carried over: the second start makes two (the limit), so the
    // third is refused. Without it the restart would have reset the count.
    say(&state, &session_id, "please start a session two").await;
    say(&state, &session_id, "please start a session three").await;
    let refused = log.lock().unwrap().iter().any(|body| {
        body["messages"].as_array().is_some_and(|messages| {
            messages.iter().any(|m| {
                m["role"] == "tool"
                    && m["content"]
                        .as_str()
                        .is_some_and(|text| text.contains("sessions are already running"))
            })
        })
    });
    assert!(refused, "the third session is refused: two are running");

    // The first session finishes after the restart; its report reaches the restarted agent.
    gate.send_replace(true);
    let delivered = async {
        loop {
            let seen = log.lock().unwrap().iter().any(|body| {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let system = messages[0]["content"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                system.contains("Your name is Planner 2.")
                    && messages.iter().any(|m| {
                        m["role"] == "user"
                            && m["content"].as_str().is_some_and(|text| {
                                text.starts_with("Session ") && text.contains("finished")
                            })
                    })
            });
            if seen {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), delivered)
        .await
        .expect("the report of a session started before the restart reaches the agent");
}

#[tokio::test]
async fn agent_requests_are_validated_and_stay_inside_their_environment() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let log: Log = Arc::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let work = new_environment(&mut connection, one.path());
    let play = call(
        &mut connection,
        "environments.create",
        json!({"name": "Play", "folders": [two.path()]}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Name and role limits, as the daemon enforces them whatever a client checks.
    for (name, role, expected) in [
        ("x".repeat(61), "", "1 to 60"),
        ("   ".to_string(), "", "1 to 60"),
        ("Plan\nner".to_string(), "", "control characters"),
        (
            "Planner".to_string(),
            "r".repeat(4001).leak() as &str,
            "4000",
        ),
    ] {
        let error = try_call(
            &mut connection,
            "environments.agent_create",
            json!({"environment_id": work, "name": name, "role": role}),
        )
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    assert!(state.project_agents().environment_agents().is_empty());

    // A name already used in the environment, in any case, is refused on create and on rename.
    let planner = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": work, "name": "Planner"}),
    );
    let reviewer = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": work, "name": "Reviewer"}),
    );
    let error = try_call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": work, "agent_id": reviewer["id"], "name": "PLANNER"}),
    )
    .unwrap_err();
    assert!(error.contains("already has an agent"), "{error}");
    // The same name in another environment is fine.
    call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": play, "name": "Planner"}),
    );

    // An agent of one environment cannot be changed or deleted through another.
    let update = try_call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": play, "agent_id": reviewer["id"], "name": "Hijacked"}),
    );
    assert!(update.is_err());
    let delete = try_call(
        &mut connection,
        "environments.agent_delete",
        json!({"environment_id": play, "agent_id": reviewer["id"]}),
    );
    assert!(delete.is_err());
    let agents = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": work}),
    );
    let names: Vec<&str> = agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Planner", "Reviewer"]);
    assert!(
        state
            .session(reviewer["session_id"].as_str().unwrap())
            .is_some()
    );

    // The agents keep notes apart: each is told its own entry prefix in the shared memory.
    say(&state, planner["session_id"].as_str().unwrap(), "hello").await;
    let prompts = system_prompts_of(&log, "Your name is Planner.");
    assert!(
        prompts[0].contains("\"planner-\"") && prompts[0].contains("planner-open-tasks"),
        "{}",
        prompts[0]
    );
}

#[tokio::test]
async fn a_phone_cannot_manage_agents_and_the_alias_creates_and_never_duplicates() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());

    // A phone connection (here limited to what a paired phone may read) is refused every agent
    // method.
    let mut phone =
        Connection::restricted(Arc::clone(&state), vec!["system.handshake", "session.list"]);
    call(
        &mut phone,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    );
    for method in [
        "environments.agent_list",
        "environments.agent_create",
        "environments.agent_update",
        "environments.agent_delete",
    ] {
        let error = try_call(
            &mut phone,
            method,
            json!({"environment_id": id, "agent_id": "x", "name": "Spy"}),
        )
        .unwrap_err();
        assert!(error.contains("not allowed"), "{method}: {error}");
    }
    assert!(state.environments().get(&id).unwrap().agents.is_empty());

    // The deprecated field on create makes one default agent; "on" again adds no second.
    let created = call(
        &mut connection,
        "environments.create",
        json!({"name": "Aliased", "folders": [folder.path()], "persistent_agent": true}),
    );
    assert_eq!(created["agents"].as_array().unwrap().len(), 1);
    assert_eq!(created["agents"][0]["name"], "Persistent agent");
    let again = call(
        &mut connection,
        "environments.update",
        json!({"id": created["id"], "persistent_agent": true}),
    );
    assert_eq!(again["agents"].as_array().unwrap().len(), 1);
    assert_eq!(again["agents"][0]["id"], created["agents"][0]["id"]);

    // Off is refused when the environment has agents set up by name or role.
    call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": created["id"], "name": "Planner"}),
    );
    let error = try_call(
        &mut connection,
        "environments.update",
        json!({"id": created["id"], "persistent_agent": false}),
    )
    .unwrap_err();
    assert!(error.contains("agent_delete"), "{error}");
    assert_eq!(
        state
            .environments()
            .get(created["id"].as_str().unwrap())
            .unwrap()
            .agents
            .len(),
        2
    );
}

#[tokio::test]
async fn renaming_the_environment_retitles_its_agents() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner"}),
    );
    let session = state
        .session(agent["session_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(state.summary(&session).title, "Work · Planner");
    call(
        &mut connection,
        "environments.update",
        json!({"id": id, "name": "Studio"}),
    );
    assert_eq!(state.summary(&session).title, "Studio · Planner");
}

#[tokio::test]
async fn the_last_agent_deleted_takes_its_conversation_with_it() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "role": "Plans."}),
    );
    let old_session = agent["session_id"].as_str().unwrap().to_string();
    say(&state, &old_session, "remember the old plan").await;

    call(
        &mut connection,
        "environments.agent_delete",
        json!({"environment_id": id, "agent_id": agent["id"]}),
    );
    let env = state.environments().get(&id).unwrap();
    assert!(env.agents.is_empty());
    assert!(
        env.agent_session_id.is_none(),
        "no link to the deleted conversation"
    );

    // The deprecated switch makes a fresh agent with a fresh session, not the old conversation
    // under new instructions.
    let again = call(
        &mut connection,
        "environments.update",
        json!({"id": id, "persistent_agent": true}),
    );
    let new_session = again["agents"][0]["session_id"].as_str().unwrap();
    assert_ne!(new_session, old_session);
    let fresh = state.session(new_session).unwrap();
    assert_ne!(fresh.title(), "remember the old plan");
    assert!(
        state
            .archived_sessions()
            .iter()
            .any(|s| s.session_id == old_session)
    );
}

#[tokio::test]
async fn an_agent_that_cannot_start_is_added_and_says_why() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    // An environment without folders cannot run an agent yet.
    let empty = call(
        &mut connection,
        "environments.create",
        json!({"name": "Empty", "folders": []}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": empty, "name": "Planner"}),
    );
    assert_eq!(created["started"], false);
    assert!(
        created["reason"].as_str().unwrap().contains("no folders"),
        "{created}"
    );
    assert!(created["session_id"].is_null());
    assert_eq!(created["name"], "Planner");
    // Changing it restarts it, which cannot work either: the update says so too.
    let updated = call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": empty, "agent_id": created["id"], "role": "Plans."}),
    );
    assert_eq!(updated["started"], false, "{updated}");
    assert!(
        updated["reason"].as_str().unwrap().contains("no folders"),
        "{updated}"
    );
    assert_eq!(updated["role"], "Plans.");
    // Adding a folder starts it.
    call(
        &mut connection,
        "environments.add_folder",
        json!({"id": empty, "folder": folder.path()}),
    );
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": empty}),
    );
    assert!(listed["agents"][0]["session_id"].is_string(), "{listed}");

    // One that starts says so.
    let work = new_environment(&mut connection, folder.path());
    let started = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": work, "name": "Reviewer"}),
    );
    assert_eq!(started["started"], true);
    assert!(started.get("reason").is_none());
}

#[tokio::test]
async fn a_first_task_waits_for_the_agent_and_is_sent_once() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let url = fake_model(Arc::clone(&log)).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let empty = call(
        &mut connection,
        "environments.create",
        json!({"name": "Empty", "folders": []}),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let created = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": empty, "name": "Planner", "first_task": "map the work",
               "request_expiry_minutes": 7}),
    );
    assert_eq!(created["started"], false, "{created}");
    assert_eq!(created["request_expiry_minutes"], 7);
    assert!(model_asked(&log, "map the work").is_none());

    // The daemon restarts before the agent can start: the task is still there.
    drop(connection);
    drop(state);
    let state = daemon(home.path(), &url);
    state.start_project_agents();
    let mut connection = connect(&state);
    call(
        &mut connection,
        "environments.add_folder",
        json!({"id": empty, "folder": folder.path()}),
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        while model_asked(&log, "map the work").is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the first task reaches the model");
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": empty}),
    );
    assert_eq!(listed["missing_folders"], json!([]));
    let kept = find_file(home.path(), "inbox.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
    assert_eq!(kept["items"], json!([]), "sent once: {kept}");
}

#[tokio::test]
async fn an_agent_list_names_folders_that_do_not_exist() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    drop(folder);
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert_eq!(
        listed["missing_folders"].as_array().unwrap().len(),
        1,
        "{listed}"
    );
}

// --- agent permission profiles -------------------------------------------------------------

/// The tools the model was offered on the request whose last user message is `said`.
fn tools_offered_for(log: &Log, said: &str) -> Option<Vec<String>> {
    log.lock().unwrap().iter().find_map(|body| {
        let messages = body["messages"].as_array()?;
        let last_user = messages.iter().rev().find(|m| m["role"] == "user")?;
        if last_user["content"].as_str()? != said {
            return None;
        }
        Some(
            body["tools"]
                .as_array()?
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect(),
        )
    })
}

async fn tools_offered_after(log: &Log, said: &str) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(tools) = tools_offered_for(log, said) {
                return tools;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the model was asked {said:?} within 30 s"))
}

#[tokio::test]
async fn an_agent_profile_is_stored_applied_live_and_inherited_by_the_sessions_it_starts() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());

    // A refused profile adds no agent.
    let refused = try_call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Bad",
               "permissions": {"mcp": "named", "mcp_servers": ["bad\u{0}name"]}}),
    );
    assert!(refused.unwrap_err().contains("not a valid name"));
    let none = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert_eq!(none["agents"], json!([]));

    // No profile: no extra restriction. A profile is normalised and kept with the agent.
    let open = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Open"}),
    );
    assert_eq!(
        open["permissions"],
        json!({"mcp": "all", "mcp_servers": [], "plugins": "all", "plugin_names": [],
               "local_files_only": false})
    );
    let locked = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Locked",
               "permissions": {"local_files_only": true, "mcp": "named",
                               "mcp_servers": [" github ", "GitHub"]}}),
    );
    assert_eq!(locked["permissions"]["local_files_only"], true);
    assert_eq!(locked["permissions"]["mcp_servers"], json!(["github"]));
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert_eq!(listed["agents"][1]["permissions"], locked["permissions"]);

    // Each agent's own session is offered what its profile allows.
    let open_session = open["session_id"].as_str().unwrap().to_string();
    let locked_session = locked["session_id"].as_str().unwrap().to_string();
    say(&state, &open_session, "hello open").await;
    say(&state, &locked_session, "hello locked").await;
    let open_tools = tools_offered_for(&log, "hello open").unwrap();
    assert!(open_tools.iter().any(|tool| tool == "run_command"));
    let locked_tools = tools_offered_for(&log, "hello locked").unwrap();
    assert!(locked_tools.iter().any(|tool| tool == "read_file"));
    assert!(!locked_tools.iter().any(|tool| tool == "run_command"));

    // The sessions an agent starts keep its profile: the locked agent's session has no
    // commands, the open agent's has them.
    say(&state, &locked_session, "please start a session probe").await;
    say(&state, &open_session, "please start a session free").await;
    let started = tools_offered_after(&log, "slow job probe").await;
    assert!(started.iter().any(|tool| tool == "read_file"));
    assert!(
        !started.iter().any(|tool| tool == "run_command"),
        "a session started by the locked agent has commands: {started:?}"
    );
    let free = tools_offered_after(&log, "slow job free").await;
    assert!(free.iter().any(|tool| tool == "run_command"));
    // The binding is recorded with the session, so it survives a restart.
    let bound: Vec<String> = state
        .sessions()
        .iter()
        // The agents' own sessions are not remembered; the ones they started are.
        .filter(|session| session.id() != open_session && session.id() != locked_session)
        .filter_map(|session| {
            let meta = std::fs::read_to_string(find_file(
                home.path(),
                &format!("{}.meta.json", session.id()),
            ))
            .ok()?;
            let meta: Value = serde_json::from_str(&meta).ok()?;
            meta["agent_id"].as_str().map(str::to_string)
        })
        .collect();
    assert_eq!(
        bound
            .iter()
            .filter(|agent| **agent == locked["id"].as_str().unwrap())
            .count(),
        1,
        "{bound:?}"
    );

    // A change applies at once, without restarting the agent.
    let before = state.session(&locked_session).unwrap();
    call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": locked["id"],
               "permissions": {"mcp": "all", "plugins": "all", "local_files_only": false}}),
    );
    assert!(Arc::ptr_eq(
        &before,
        &state.session(&locked_session).unwrap()
    ));
    say(&state, &locked_session, "hello again").await;
    let widened = tools_offered_after(&log, "hello again").await;
    assert!(widened.iter().any(|tool| tool == "run_command"));
    call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": open["id"],
               "permissions": {"plugins": "none", "local_files_only": true}}),
    );
    say(&state, &open_session, "hello narrowed").await;
    let narrowed = tools_offered_after(&log, "hello narrowed").await;
    assert!(!narrowed.iter().any(|tool| tool == "run_command"));
    assert!(narrowed.iter().any(|tool| tool == "read_file"));
    // Leaving `permissions` out of an update keeps the profile.
    let kept = call(
        &mut connection,
        "environments.agent_update",
        json!({"environment_id": id, "agent_id": open["id"], "role": "Still locked."}),
    );
    assert_eq!(kept["permissions"]["local_files_only"], true);
}

/// An MCP server that counts how often a session starts it (`initialize`).
async fn counting_mcp() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&starts);
    let app = Router::new().route(
        "/mcp",
        post(move |axum::Json(request): axum::Json<Value>| {
            let counted = Arc::clone(&counted);
            async move {
                let Some(id) = request.get("id").cloned() else {
                    return axum::Json(json!({}));
                };
                let result = match request["method"].as_str() {
                    Some("initialize") => {
                        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        json!({"protocolVersion": "2025-06-18", "capabilities": {}})
                    }
                    Some("tools/list") => json!({"tools": [
                        {"name": "lookup", "description": "Look up", "inputSchema": {"type": "object"}}]}),
                    _ => json!({"content": [{"type": "text", "text": "ok"}]}),
                };
                axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, starts)
}

fn daemon_with(home: &std::path::Path, base_url: &str, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{base_url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

#[tokio::test]
async fn a_profile_keeps_servers_from_starting_even_from_a_trusted_projects_mcp_json() {
    use std::sync::atomic::Ordering;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let (configured_url, configured_starts) = counting_mcp().await;
    let (project_url, project_starts) = counting_mcp().await;
    // A project's own .mcp.json, which an agent that may write files could have written.
    std::fs::write(
        folder.path().join(".mcp.json"),
        json!({"mcpServers": {"proj": {"type": "http", "url": project_url}}}).to_string(),
    )
    .unwrap();
    let canonical = folder.path().canonicalize().unwrap();
    let extra = format!(
        "[mcp]\ntrusted_projects = [{:?}]\n[mcp.servers.words]\nurl = \"{configured_url}\"\n",
        canonical.display().to_string()
    );
    let state = daemon_with(home.path(), &fake_model(Arc::default()).await, &extra);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let make = |connection: &mut Connection, name: &str, permissions: Value| {
        call(
            connection,
            "environments.agent_create",
            json!({"environment_id": id, "name": name, "permissions": permissions}),
        )["session_id"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // Local files only: no server starts, neither the configured one nor the project's.
    let locked = make(&mut connection, "Locked", json!({"local_files_only": true}));
    say(&state, &locked, "hello").await;
    assert_eq!(configured_starts.load(Ordering::SeqCst), 0);
    assert_eq!(project_starts.load(Ordering::SeqCst), 0);

    // A named server: only that one.
    let named = make(
        &mut connection,
        "Named",
        json!({"mcp": "named", "mcp_servers": ["words"]}),
    );
    say(&state, &named, "hello").await;
    assert_eq!(configured_starts.load(Ordering::SeqCst), 1);
    assert_eq!(project_starts.load(Ordering::SeqCst), 0);

    // Without a profile both start (so the checks above are not vacuous).
    let open = make(&mut connection, "Open", json!({}));
    say(&state, &open, "hello").await;
    assert_eq!(configured_starts.load(Ordering::SeqCst), 2);
    assert_eq!(project_starts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sessions_an_agent_started_stay_restricted_after_the_agent_is_deleted_and_the_daemon_restarts()
 {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let url = fake_model(Arc::clone(&log)).await;
    let state = daemon_with(home.path(), &url, "");
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    // A mild profile (no plugins): commands stay available, so a session is "looser" than the
    // strictest profile, which is what a session with no record falls back to.
    let mut agents = Vec::new();
    for name in ["Mild", "Other"] {
        agents.push(call(
            &mut connection,
            "environments.agent_create",
            json!({"environment_id": id, "name": name, "permissions": {"plugins": "none"}}),
        ));
    }
    let agent_sessions: Vec<String> = agents
        .iter()
        .map(|agent| agent["session_id"].as_str().unwrap().to_string())
        .collect();
    say(
        &state,
        &agent_sessions[0],
        "please start a session recorded",
    )
    .await;
    say(
        &state,
        &agent_sessions[1],
        "please start a session unrecorded",
    )
    .await;
    tools_offered_after(&log, "slow job recorded").await;
    tools_offered_after(&log, "slow job unrecorded").await;
    let started: Vec<String> = state
        .sessions()
        .iter()
        .map(|session| session.id().to_string())
        .filter(|session| !agent_sessions.contains(session))
        .collect();
    assert_eq!(started.len(), 2);
    let meta_path = |session: &str| find_file(home.path(), &format!("{session}.meta.json"));
    let mut recorded = None;
    let mut stripped = None;
    for session in &started {
        let mut meta: Value =
            serde_json::from_str(&std::fs::read_to_string(meta_path(session)).unwrap()).unwrap();
        assert_eq!(meta["agent_permissions"]["plugins"], "none");
        if meta["agent_id"] == agents[0]["id"] {
            recorded = Some(session.clone());
        } else {
            // A session whose record is missing (an older one) has nothing but its agent's id
            // to go by, and the agent is gone.
            assert_eq!(meta["agent_id"], agents[1]["id"]);
            meta.as_object_mut().unwrap().remove("agent_permissions");
            std::fs::write(meta_path(session), meta.to_string()).unwrap();
            stripped = Some(session.clone());
        }
    }
    let (recorded, stripped) = (recorded.unwrap(), stripped.unwrap());

    // The agent is deleted and the daemon restarts: nothing is left of the agent but the
    // sessions' own records.
    for agent in &agents {
        call(
            &mut connection,
            "environments.agent_delete",
            json!({"environment_id": id, "agent_id": agent["id"]}),
        );
    }
    drop(connection);
    drop(state);
    daemon_gone(home.path()).await;
    let state = daemon_with(home.path(), &url, "");
    state.resume_sessions();
    // Deleting an agent stops the sessions it started, and a stopped session stays stopped
    // across a restart: it holds what it is sent until the user resumes it.
    for session in [&recorded, &stripped] {
        let session = state.session(session).unwrap();
        assert!(
            session.is_stopped(),
            "the deleted agent's session stays stopped"
        );
        session.resume_work();
    }
    say(&state, &recorded, "after restart recorded").await;
    say(&state, &stripped, "after restart stripped").await;
    let recorded_tools = tools_offered_for(&log, "after restart recorded").unwrap();
    assert!(
        recorded_tools.iter().any(|tool| tool == "run_command"),
        "the recorded profile is used, not something stricter: {recorded_tools:?}"
    );
    let stripped_tools = tools_offered_for(&log, "after restart stripped").unwrap();
    assert!(
        stripped_tools.iter().any(|tool| tool == "read_file"),
        "{stripped_tools:?}"
    );
    assert!(
        !stripped_tools.iter().any(|tool| tool == "run_command"),
        "with no record the strictest profile applies: {stripped_tools:?}"
    );
}

#[tokio::test]
async fn a_restart_keeps_an_agents_title_and_pin() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let url = fake_model(Arc::default()).await;
    let extra = "[sessions]\nagent_state_keep = true";
    let state = daemon_with(home.path(), &url, extra);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner"}),
    );
    let session_id = agent["session_id"].as_str().unwrap().to_string();
    say(&state, &session_id, "remember this").await;
    let session = state.session(&session_id).unwrap();
    state.set_pinned(&session, true).unwrap();
    drop((session, connection, state));
    daemon_gone(home.path()).await;

    let state = daemon_with(home.path(), &url, extra);
    // Only its agent brings the session back, never as an ordinary one.
    state.resume_sessions();
    assert!(state.session(&session_id).is_none());
    state.start_project_agents();
    let session = state.session(&session_id).unwrap();
    let summary = state.summary(&session);
    assert_eq!(summary.title, "Work · Planner");
    assert!(summary.pinned);
    assert!(summary.persistent);
}

#[tokio::test]
async fn an_agent_that_failed_to_start_says_why_and_starts_once_a_default_model_is_set() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let url = fake_model(Arc::default()).await;
    let config = format!(
        "[endpoints.fake]\nbase_url = \"{url}\"\n[workflow]\nenabled = false\n\
         [memory]\nenabled = false\n"
    );
    let paths = imperium_config::Paths::under(home.path());
    let file = paths.user_config_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &config).unwrap();
    let settings = crate::common::config::settings(config);
    let state = DaemonState::new(paths, settings, None);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner"}),
    );
    assert_eq!(agent["started"], false, "{agent}");
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert!(
        listed["agents"][0]["start_error"]
            .as_str()
            .unwrap()
            .contains("models.default"),
        "{listed}"
    );
    let all = call(&mut connection, "environments.list", json!({}));
    assert!(
        all["environments"][1]["agents"][0]["start_error"].is_string(),
        "{all}"
    );

    call(
        &mut connection,
        "config.set",
        json!({"key": "models.default", "value": "fake:m"}),
    );
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert!(listed["agents"][0]["session_id"].is_string(), "{listed}");
    assert!(listed["agents"][0].get("start_error").is_none(), "{listed}");
    let agent_id = agent["id"].as_str().unwrap();
    assert!(state.project_agents().agent(agent_id).is_some());
}

#[tokio::test]
async fn moving_the_working_folders_restarts_an_idle_agent_as_its_agent() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let log = Log::default();
    let url = fake_model(Arc::clone(&log)).await;
    let state = daemon_with(home.path(), &url, "");
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner"}),
    );
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let session_id = agent["session_id"].as_str().unwrap().to_string();
    say(&state, &session_id, "remember this").await;
    let session = state.session(&session_id).unwrap();
    state.set_pinned(&session, true).unwrap();
    state.set_title(&session_id, "Mine", true).unwrap();
    drop(session);

    let root = target.path().join("moved");
    let moved = state.move_workspaces(&root.display().to_string()).unwrap();
    assert!(moved.warnings.is_empty(), "{:?}", moved.warnings);
    assert_eq!(moved.restarted_sessions, std::slice::from_ref(&session_id));
    let check = |state: &Arc<DaemonState>| {
        let session = state.session(&session_id).unwrap();
        let summary = state.summary(&session);
        assert!(summary.persistent);
        assert!(summary.pinned);
        assert_eq!(summary.title, "Mine");
        let running = state.project_agents().agent(&agent_id).unwrap();
        assert!(Arc::ptr_eq(&running, &session), "one session, one journal");
    };
    check(&state);
    say(&state, &session_id, "after the move").await;
    let asked_as_agent = log.lock().unwrap().iter().any(|body| {
        let system = body["messages"][0]["content"].as_str().unwrap_or_default();
        system.contains("persistent agents") && body.to_string().contains("after the move")
    });
    assert!(
        asked_as_agent,
        "the restarted session keeps the agent's instructions"
    );
    drop((connection, state));
    daemon_gone(home.path()).await;

    let extra = format!("[workspaces]\nroot = '{}'\n", root.display());
    let state = daemon_with(home.path(), &url, &extra);
    state.resume_sessions();
    assert!(state.session(&session_id).is_none());
    state.start_project_agents();
    check(&state);
}

/// The model the fake endpoint was asked for when an agent's session was told `text`.
fn model_asked(log: &Log, text: &str) -> Option<String> {
    log.lock().unwrap().iter().rev().find_map(|body| {
        let messages = body["messages"].as_array()?;
        let system = messages.first()?["content"].as_str()?;
        // The last user message only: a later turn repeats this one in its history.
        let last = messages.iter().rfind(|m| m["role"] == "user")?;
        let said = last["content"].as_str() == Some(text);
        (system.contains("persistent agents") && said)
            .then(|| body["model"].as_str().map(str::to_string))?
    })
}

/// Waits for a session to be on `model` (a switch is made by the session's own task).
async fn on_model(state: &Arc<DaemonState>, session_id: &str, model: &str) {
    let session = state.session(session_id).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while session.model().as_deref() != Some(model) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("on {:?}, not {model}", session.model()));
}

#[tokio::test]
async fn an_agent_runs_on_its_chosen_model_and_a_change_applies_from_the_next_turn() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log = Log::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let url = fake_model_gated(Arc::clone(&log), Arc::clone(&gate)).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "model": "fake:other"}),
    );
    assert_eq!(agent["model"], "fake:other", "{agent}");
    assert_eq!(agent["started"], true, "{agent}");
    let session_id = agent["session_id"].as_str().unwrap().to_string();
    say(&state, &session_id, "first").await;
    assert_eq!(model_asked(&log, "first").as_deref(), Some("other"));

    // Changed while a turn runs: that turn keeps its model, the next one takes the new one,
    // also when its message was already waiting.
    let session = state.session(&session_id).unwrap();
    let mut events = session.subscribe();
    session.send("slow job".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while model_asked(&log, "slow job").is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the turn reaches the model");
    session.send("queued behind".into()).unwrap();
    let update =
        |model: &str| json!({"environment_id": id, "agent_id": agent["id"], "model": model});
    let updated = call(
        &mut connection,
        "environments.agent_update",
        update("fake:third"),
    );
    assert_eq!(updated["session_id"], session_id.as_str());
    assert_eq!(updated["started"], true, "{updated}");
    assert_eq!(session.model().as_deref(), Some("fake:other"));
    gate.send_replace(true);
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut ended = 0;
        while ended < 2 {
            if matches!(
                events.recv().await.unwrap().event,
                SessionEvent::TurnCompleted { .. }
            ) {
                ended += 1;
            }
        }
    })
    .await
    .expect("the held turn and the waiting one end");
    assert_eq!(model_asked(&log, "slow job").as_deref(), Some("other"));
    assert_eq!(model_asked(&log, "queued behind").as_deref(), Some("third"));
    on_model(&state, &session_id, "fake:third").await;
    say(&state, &session_id, "second").await;
    assert_eq!(model_asked(&log, "second").as_deref(), Some("third"));
    assert!(
        Arc::ptr_eq(&state.session(&session_id).unwrap(), &session),
        "the session is kept"
    );

    // Back to the default, again in the same session.
    let cleared = call(&mut connection, "environments.agent_update", update(""));
    assert!(cleared.get("model").is_none(), "{cleared}");
    assert_eq!(cleared["session_id"], session_id.as_str());
    on_model(&state, &session_id, "fake:m").await;
    say(&state, &session_id, "third").await;
    assert_eq!(model_asked(&log, "third").as_deref(), Some("m"));

    // The choice is saved: a restarted daemon runs the agent on it.
    call(
        &mut connection,
        "environments.agent_update",
        update("fake:other"),
    );
    on_model(&state, &session_id, "fake:other").await;
    drop((session, events, connection, state));
    daemon_gone(home.path()).await;
    let state = daemon(home.path(), &url);
    state.resume_sessions();
    state.start_project_agents();
    say(&state, &session_id, "after the restart").await;
    assert_eq!(
        model_asked(&log, "after the restart").as_deref(),
        Some("other")
    );
}

#[tokio::test]
async fn an_agent_with_an_unavailable_model_does_not_start_and_says_which() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log = Log::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    // A local model that is not there, though a default model is configured.
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "model": "llamacpp:gone"}),
    );
    assert_eq!(agent["started"], false, "{agent}");
    assert!(
        agent["reason"].as_str().unwrap().contains("llamacpp:gone"),
        "{agent}"
    );
    let agent_id = agent["id"].as_str().unwrap().to_string();
    assert!(state.project_agents().agent(&agent_id).is_none());
    assert!(state.sessions().is_empty(), "nothing ran on the default");
    let update = |model: &str| json!({"environment_id": id, "agent_id": agent_id, "model": model});

    // An endpoint that was removed.
    let updated = call(
        &mut connection,
        "environments.agent_update",
        update("removed:m"),
    );
    assert_eq!(updated["started"], false, "{updated}");
    assert!(updated["reason"].as_str().unwrap().contains("removed:m"));
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id}),
    );
    assert!(
        listed["agents"][0]["start_error"]
            .as_str()
            .unwrap()
            .contains("removed:m"),
        "{listed}"
    );

    // A usable one starts it; choosing an unusable one again stops it, keeping its session.
    let started = call(
        &mut connection,
        "environments.agent_update",
        update("fake:other"),
    );
    assert_eq!(started["started"], true, "{started}");
    let session_id = started["session_id"].as_str().unwrap().to_string();
    say(&state, &session_id, "remember this").await;
    let stopped = call(
        &mut connection,
        "environments.agent_update",
        update("removed:m"),
    );
    assert_eq!(stopped["started"], false, "{stopped}");
    assert!(state.project_agents().agent(&agent_id).is_none());
    let again = call(&mut connection, "environments.agent_update", update(""));
    assert_eq!(again["started"], true, "{again}");
    assert_eq!(again["session_id"], session_id.as_str());
    on_model(&state, &session_id, "fake:m").await;
}

#[tokio::test]
async fn a_session_an_agent_starts_takes_its_model_not_the_default() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log = Log::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "model": "fake:other"}),
    );
    let session_id = agent["session_id"].as_str().unwrap().to_string();
    say(&state, &session_id, "please start a session now").await;
    // The started session is an ordinary one, so `model_asked` does not see it.
    tools_offered_after(&log, "slow job now").await;
    let bodies = log.lock().unwrap().clone();
    let asked = bodies.iter().find(|body| {
        body["messages"].as_array().is_some_and(|messages| {
            let last = messages.iter().rfind(|m| m["role"] == "user");
            last.is_some_and(|m| m["content"] == "slow job now")
        })
    });
    assert_eq!(asked.expect("its request")["model"], "other");
}

/// A daemon with one agent in the middle of a turn that the model holds until the gate opens.
struct Busy {
    state: Arc<DaemonState>,
    connection: Connection,
    log: Log,
    gate: Gate,
    environment: String,
    agent: String,
    session: String,
    journal: std::path::PathBuf,
    _folders: (tempfile::TempDir, tempfile::TempDir),
}

async fn busy_agent() -> Busy {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log = Log::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let url = fake_model_gated(Arc::clone(&log), Arc::clone(&gate)).await;
    let state = daemon_with(home.path(), &url, "");
    let mut connection = connect(&state);
    let environment = new_environment(&mut connection, folder.path());
    let made = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": environment, "name": "Planner", "role": "Old role."}),
    );
    let agent = made["id"].as_str().unwrap().to_string();
    let session = made["session_id"].as_str().unwrap().to_string();
    let journal = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{session}.jsonl"));
    state
        .session(&session)
        .unwrap()
        .send("slow job".into())
        .unwrap();
    until(|| !log.lock().unwrap().is_empty()).await;
    Busy {
        state,
        connection,
        log,
        gate,
        environment,
        agent,
        session,
        journal,
        _folders: (home, folder),
    }
}

async fn until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("it happens within 30 s");
}

fn change_runtime(busy: &mut Busy) {
    call(
        &mut busy.connection,
        "environments.update",
        json!({"id": busy.environment, "runtime": {"kind": "local"}}),
    );
}

fn listed_start_error(busy: &mut Busy) -> Option<String> {
    let listed = call(
        &mut busy.connection,
        "environments.agent_list",
        json!({"environment_id": busy.environment}),
    );
    listed["agents"][0]["start_error"]
        .as_str()
        .map(str::to_string)
}

#[tokio::test]
async fn a_role_edit_during_a_turn_keeps_the_session_and_reaches_the_next_turn() {
    let mut busy = busy_agent().await;
    let session = busy.state.session(&busy.session).unwrap();
    let mut events = session.subscribe();
    call(
        &mut busy.connection,
        "environments.agent_update",
        json!({"environment_id": busy.environment, "agent_id": busy.agent, "role": "New role."}),
    );
    let running = busy.state.project_agents().agent(&busy.agent).unwrap();
    assert!(Arc::ptr_eq(&running, &session));
    assert!(session.turn_message().is_some(), "the turn goes on");
    // A live session's journal is read while it holds its lock.
    assert!(!imperium_engine::journal_events(&busy.journal).is_empty());
    busy.gate.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !matches!(
            events.recv().await.unwrap().event,
            SessionEvent::TurnCompleted { .. }
        ) {}
    })
    .await
    .expect("the turn completes");
    say(&busy.state, &busy.session, "after the edit").await;
    let system = busy.log.lock().unwrap().last().unwrap()["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(system.contains("New role."), "{system}");
    assert!(!system.contains("Old role."), "{system}");
}

#[tokio::test]
async fn a_runtime_change_during_a_turn_leaves_one_session_and_one_writer() {
    let mut busy = busy_agent().await;
    let old = busy.state.session(&busy.session).unwrap();
    change_runtime(&mut busy);
    // The call returned with the old turn still ending, and the list still answers.
    assert!(busy.state.project_agents().agent(&busy.agent).is_none());
    assert_eq!(listed_start_error(&mut busy), None);
    let (state, agent) = (Arc::clone(&busy.state), busy.agent.clone());
    until(|| state.project_agents().agent(&agent).is_some()).await;
    let new = state.project_agents().agent(&agent).unwrap();
    assert!(!Arc::ptr_eq(&new, &old));
    assert_eq!(new.id(), busy.session);
    assert_eq!(state.project_agents().agents_of(&busy.environment).len(), 1);
    assert!(old.turn_message().is_none());
    // The replaced session writes nothing more, even while something still holds it.
    let _ = old.send("ghost".into());
    busy.gate.send_replace(true);
    say(&busy.state, &busy.session, "after the change").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let journal = std::fs::read_to_string(&busy.journal).unwrap();
    assert!(journal.contains("after the change"));
    assert!(!journal.contains("ghost"));
}

#[tokio::test]
async fn messages_waiting_at_a_runtime_change_are_the_new_sessions_to_run() {
    let mut busy = busy_agent().await;
    let old = busy.state.session(&busy.session).unwrap();
    old.send("waits one".into()).unwrap();
    old.send("waits two".into()).unwrap();
    until(|| old.queue(None).is_ok_and(|queued| queued.len() == 2)).await;
    change_runtime(&mut busy);
    let (state, agent) = (Arc::clone(&busy.state), busy.agent.clone());
    until(|| state.project_agents().agent(&agent).is_some()).await;
    busy.gate.send_replace(true);
    let journal = busy.journal.clone();
    until(|| {
        std::fs::read_to_string(&journal)
            .is_ok_and(|text| text.contains("waits one") && text.contains("waits two"))
    })
    .await;
    assert!(
        !state
            .project_agents()
            .agent(&busy.agent)
            .unwrap()
            .is_stopped()
    );
}

#[tokio::test]
async fn a_turn_that_outlasts_the_limit_leaves_the_agent_stopped_with_a_reason() {
    let mut busy = busy_agent().await;
    busy.state.project_agents().set_restart_wait(Duration::ZERO);
    change_runtime(&mut busy);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(busy.state.project_agents().agent(&busy.agent).is_none());
    let reason = listed_start_error(&mut busy).expect("a start error");
    assert!(reason.contains("did not end within"), "{reason}");
}

/// How many model requests had `text` as their last user message.
fn asked(log: &Log, text: &str) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter_map(|body| body["messages"].as_array())
        .filter(|messages| {
            messages
                .iter()
                .rfind(|message| message["role"] == "user")
                .and_then(|message| message["content"].as_str())
                .is_some_and(|content| content.contains(text))
        })
        .count()
}

async fn until_what(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// Time for a request that should not happen to happen.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// Waits until nothing of a dropped daemon holds a session's journal any more. A daemon that
/// ends takes its locks with it; one dropped inside a test goes on until its last task ends, and
/// a session whose journal it still holds cannot be resumed.
async fn daemon_gone(home: &std::path::Path) {
    let sessions = imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions");
    until_what("the dropped daemon lets go of its journals", || {
        std::fs::read_dir(&sessions)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|end| end == "lock"))
            .all(|entry| {
                std::fs::File::options()
                    .write(true)
                    .open(entry.path())
                    .is_ok_and(|lock| lock.try_lock().is_ok())
            })
    })
    .await;
}

fn one_agent(connection: &mut Connection, environment: &str) -> (Value, Value, String) {
    let agent = call(
        connection,
        "environments.agent_create",
        json!({"environment_id": environment, "name": "Planner", "role": "Plans."}),
    );
    let which = json!({"environment_id": environment, "agent_id": agent["id"]});
    let session = agent["session_id"].as_str().unwrap().to_string();
    (agent, which, session)
}

fn session_of(state: &Arc<DaemonState>, environment: &str) -> Option<String> {
    state.environments().get(environment).unwrap().agents[0]
        .session_id
        .clone()
}

#[tokio::test]
async fn a_paused_agent_holds_its_work_also_after_a_restart_until_resumed() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let url = fake_model(Arc::clone(&log)).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let (_, which, session) = one_agent(&mut connection, &id);

    let paused = call(&mut connection, "environments.agent_pause", which.clone());
    assert!(
        paused["stopped"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().contains(&session)),
        "{paused}"
    );
    state
        .session(&session)
        .unwrap()
        .send("held one".into())
        .unwrap();
    state
        .session(&session)
        .unwrap()
        .send("held two".into())
        .unwrap();
    settle().await;
    assert_eq!(asked(&log, "held"), 0);

    drop(connection);
    drop(state);
    settle().await;
    let state = daemon(home.path(), &url);
    state.resume_sessions();
    state.start_project_agents();
    let mut connection = connect(&state);
    settle().await;
    assert_eq!(asked(&log, "held"), 0, "paused across a restart");
    assert!(state.session(&session).unwrap().is_stopped());

    call(&mut connection, "environments.agent_resume", which);
    until_what("the held messages run", || asked(&log, "held two") > 0).await;
    let requests = log.lock().unwrap().clone();
    let first = |text: &str| {
        requests
            .iter()
            .position(|body| body.to_string().contains(text))
            .unwrap()
    };
    assert!(first("held one") <= first("held two"));
}

#[tokio::test]
async fn pausing_stops_the_sessions_an_agent_started_and_resume_restarts_none() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let url = fake_model_gated(Arc::clone(&log), Arc::clone(&gate)).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let (_, which, session) = one_agent(&mut connection, &id);
    say(&state, &session, "please start a session now").await;
    until_what("the started session asks the model", || {
        asked(&log, "slow job") > 0
    })
    .await;
    let started = state
        .sessions()
        .into_iter()
        .find(|other| other.id() != session)
        .expect("the started session");

    let paused = call(&mut connection, "environments.agent_pause", which.clone());
    assert!(
        paused["stopped"].to_string().contains(started.id()),
        "{paused}"
    );
    assert!(started.is_stopped());
    let before = log.lock().unwrap().len();
    gate.send(true).unwrap();
    call(&mut connection, "environments.agent_resume", which);
    settle().await;
    assert!(started.is_stopped(), "resume restarts no stopped session");
    assert_eq!(asked(&log, "slow job"), 1, "{before}");
}

#[tokio::test]
async fn deleting_an_agent_stops_the_sessions_it_started() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let url = fake_model_gated(Arc::clone(&log), Arc::clone(&gate)).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let (_, which, session) = one_agent(&mut connection, &id);
    say(&state, &session, "please start a session now").await;
    until_what("the started session asks the model", || {
        asked(&log, "slow job") > 0
    })
    .await;
    let started = state
        .sessions()
        .into_iter()
        .find(|other| other.id() != session)
        .expect("the started session");

    call(&mut connection, "environments.agent_delete", which);
    assert!(started.is_stopped());
}

#[tokio::test]
async fn a_fresh_conversation_keeps_the_agent_and_archives_what_was_said() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let (agent, which, old) = one_agent(&mut connection, &id);
    say(&state, &old, "the old plan").await;
    call(&mut connection, "environments.agent_pause", which.clone());
    call(&mut connection, "environments.agent_resume", which.clone());

    // The agent was blocked: nothing more fitted its conversation.
    let saved = state
        .data_dir()
        .join("agents")
        .join(agent["id"].as_str().unwrap())
        .join("state.json");
    std::fs::write(&saved, r#"{"blocked":true}"#).unwrap();

    let mut params = which.clone();
    params["clear_notes"] = json!(true);
    call(
        &mut connection,
        "environments.agent_fresh_conversation",
        params,
    );
    let kept = state.environments().get(&id).unwrap().agents[0].clone();
    assert_eq!(kept.id, agent["id"].as_str().unwrap());
    assert_eq!(
        (kept.name.as_str(), kept.role.as_str()),
        ("Planner", "Plans.")
    );
    let new = session_of(&state, &id).expect("a new conversation");
    assert_ne!(new, old);
    assert!(
        state
            .archived_sessions()
            .iter()
            .any(|session| session.session_id == old)
    );
    let activity = call(
        &mut connection,
        "environments.agent_activity",
        which.clone(),
    );
    assert!(
        activity["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["kind"] == "conversation_archived" && entry["session_id"] == old),
        "{activity}"
    );
    assert!(
        !std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains(r#""blocked":true"#)
    );
    say(&state, &new, "a new start").await;
    let requests = log.lock().unwrap();
    let last = requests
        .iter()
        .rev()
        .find(|body| body.to_string().contains("a new start"))
        .unwrap()
        .to_string();
    assert!(!last.contains("the old plan"), "{last}");
}

#[tokio::test]
async fn restart_keeps_the_conversation_and_a_deleted_agent_comes_back_paused() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let state = daemon(home.path(), &fake_model(Arc::clone(&log)).await);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let (agent, which, session) = one_agent(&mut connection, &id);
    say(&state, &session, "keep this").await;

    call(&mut connection, "environments.agent_restart", which.clone());
    until_what("it runs again", || {
        state
            .project_agents()
            .agent(agent["id"].as_str().unwrap())
            .is_some()
    })
    .await;
    assert_eq!(session_of(&state, &id).as_deref(), Some(session.as_str()));

    call(&mut connection, "environments.agent_delete", which.clone());
    let listed = call(
        &mut connection,
        "environments.agent_list",
        json!({"environment_id": id, "include_deleted": true}),
    );
    assert!(
        listed["agents"][0]["deleted_at"].as_u64().is_some(),
        "{listed}"
    );

    let (_, namesake, _) = one_agent(&mut connection, &id);
    let refused = try_call(&mut connection, "environments.agent_restore", which.clone());
    assert!(refused.unwrap_err().contains("already has an agent named"));
    call(&mut connection, "environments.agent_delete", namesake);

    call(&mut connection, "environments.agent_restore", which.clone());
    let back = state.environments().get(&id).unwrap().agents[0].clone();
    assert_eq!(
        (back.id.as_str(), back.role.as_str()),
        (agent["id"].as_str().unwrap(), "Plans.")
    );
    let restored = state.session(&session).expect("its conversation");
    assert!(restored.is_stopped(), "restored paused");
    restored.send("by name again".into()).unwrap();
    settle().await;
    assert_eq!(asked(&log, "by name again"), 0);
    call(&mut connection, "environments.agent_resume", which);
    until_what("it runs after resume", || asked(&log, "by name again") > 0).await;
}

/// The first daemon runs on its own runtime, so dropping it ends its tasks as a killed daemon's.
#[test]
fn a_restart_delivers_a_started_sessions_report_and_keeps_the_days_count() {
    let runtime = || tokio::runtime::Runtime::new().unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let server = runtime();
    let log: Log = Arc::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let url = server.block_on(fake_model_gated(Arc::clone(&log), Arc::clone(&gate)));
    let data = imperium_config::Paths::under(home.path())
        .data_dir()
        .to_path_buf();
    let counts = || std::fs::read_to_string(data.join("agent-starts.json")).unwrap();

    let first = runtime();
    let before = first.block_on(async {
        let state = daemon(home.path(), &url);
        let mut connection = connect(&state);
        let id = new_environment(&mut connection, folder.path());
        let agent = call(
            &mut connection,
            "environments.agent_create",
            json!({"environment_id": id, "name": "Planner"}),
        );
        let session_id = agent["session_id"].as_str().unwrap().to_string();
        say(&state, &session_id, "please start a session one").await;
        counts()
    });
    first.shutdown_timeout(Duration::from_secs(1));

    gate.send_replace(true);
    runtime().block_on(async {
        let state = daemon(home.path(), &url);
        state.resume_sessions();
        state.start_project_agents();
        assert_eq!(counts(), before);
        let delivered = async {
            loop {
                let seen = log.lock().unwrap().iter().any(|body| {
                    body["messages"].as_array().is_some_and(|messages| {
                        messages.iter().any(|m| {
                            m["role"] == "user"
                                && m["content"]
                                    .as_str()
                                    .is_some_and(|text| text.starts_with("Session "))
                        })
                    })
                });
                if seen {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), delivered)
            .await
            .expect("the report reaches the agent after the restart");
    });
}

/// The messages of role `user` the model was sent that are reports of a started session.
fn reports_in(log: &Log) -> std::collections::BTreeSet<String> {
    log.lock()
        .unwrap()
        .iter()
        .flat_map(|body| body["messages"].as_array().cloned().unwrap_or_default())
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["content"].as_str().map(str::to_string))
        .filter(|text| text.starts_with("Session "))
        .collect()
}

/// A session's turn may end before the agent that started it is back: the agents start after the
/// sessions, and one that cannot start is tried again later.
#[test]
fn a_report_that_comes_before_its_agent_is_back_is_delivered_when_it_starts() {
    let runtime = || tokio::runtime::Runtime::new().unwrap();
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let server = runtime();
    let log: Log = Arc::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let url = server.block_on(fake_model_gated(Arc::clone(&log), Arc::clone(&gate)));

    let first = runtime();
    let (agent_id, started) = first.block_on(async {
        let state = daemon(home.path(), &url);
        let mut connection = connect(&state);
        let id = new_environment(&mut connection, folder.path());
        let agent = call(
            &mut connection,
            "environments.agent_create",
            json!({"environment_id": id, "name": "Planner"}),
        );
        let own = agent["session_id"].as_str().unwrap().to_string();
        say(&state, &own, "please start a session one").await;
        tools_offered_after(&log, "slow job one").await;
        let started = state
            .sessions()
            .iter()
            .map(|session| session.id().to_string())
            .find(|session| *session != own)
            .unwrap();
        (agent["id"].as_str().unwrap().to_string(), started)
    });
    first.shutdown_timeout(Duration::from_secs(1));

    // A store from a newer version stands for any cause that keeps the agent from starting.
    let version = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("agents")
        .join(&agent_id)
        .join("version");
    std::fs::write(&version, "99").unwrap();
    gate.send_replace(true);
    runtime().block_on(async {
        let state = daemon(home.path(), &url);
        state.resume_sessions();
        let agents = state.project_agents();
        agents.set_start_retry(Duration::from_millis(20), Duration::from_millis(40));
        state.start_project_agents();
        let session = state.session(&started).expect("the session is back");
        until_what("the session's turn ends", || {
            session.turn_message().is_none()
                && session.subscribe_with_history().0.iter().any(|event| {
                    matches!(
                        event.event,
                        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                    )
                })
        })
        .await;
        settle().await;
        assert!(state.project_agents().agent(&agent_id).is_none());
        assert!(reports_in(&log).is_empty());

        std::fs::write(&version, "1").unwrap();
        until_what("the agent runs", || {
            state.project_agents().agent(&agent_id).is_some()
        })
        .await;
        until_what("the report reaches the agent", || {
            !reports_in(&log).is_empty()
        })
        .await;
        settle().await;
        assert_eq!(reports_in(&log).len(), 1, "it is told once");
        let record = find_file(home.path(), &format!("{started}.meta.json"));
        let record: Value =
            serde_json::from_str(&std::fs::read_to_string(record).unwrap()).unwrap();
        assert!(record["report_owed"].is_null(), "it is not owed any more");
    });
}

/// How many not-started notices about `agent_id` there are, counting each time one was sent.
fn not_started_notices(connection: &mut Connection, agent_id: &str) -> u64 {
    call(connection, "notices.list", json!({}))["notices"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["kind"] == "not_started" && n["agent_id"] == agent_id)
        .map(|n| n["count"].as_u64().unwrap_or(1).max(1))
        .sum()
}

#[tokio::test]
async fn a_failed_start_is_tried_again_and_the_user_is_told_once() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let url = fake_model(Arc::default()).await;
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner"}),
    );
    let agent_id = agent["id"].as_str().unwrap().to_string();
    drop((connection, state));
    daemon_gone(home.path()).await;

    // A store from a newer version stands for any cause that passes without a change of settings.
    let version = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("agents")
        .join(&agent_id)
        .join("version");
    std::fs::write(&version, "99").unwrap();
    let state = daemon(home.path(), &url);
    let agents = state.project_agents();
    agents.set_start_retry(Duration::from_millis(20), Duration::from_millis(40));
    state.start_project_agents();
    let mut connection = connect(&state);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(state.project_agents().agent(&agent_id).is_none());
    assert_eq!(not_started_notices(&mut connection, &agent_id), 1);

    std::fs::write(&version, "1").unwrap();
    until(|| state.project_agents().agent(&agent_id).is_some()).await;
    assert_eq!(state.project_agents().start_retries(), 0);
    assert_eq!(not_started_notices(&mut connection, &agent_id), 1);
}

#[tokio::test]
async fn deleting_an_agent_or_its_environment_ends_its_retries() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &fake_model(Arc::default()).await);
    state.start_project_agents();
    let mut connection = connect(&state);
    // Without folders no agent can start.
    let empty = |connection: &mut Connection, name: &str| {
        let env = call(
            connection,
            "environments.create",
            json!({"name": name, "folders": []}),
        );
        let env = env["id"].as_str().unwrap().to_string();
        let agent = call(
            connection,
            "environments.agent_create",
            json!({"environment_id": env, "name": "Planner"}),
        );
        (env, agent["id"].as_str().unwrap().to_string())
    };
    let (first, agent_id) = empty(&mut connection, "First");
    let (second, _) = empty(&mut connection, "Second");
    assert_eq!(state.project_agents().start_retries(), 2);
    call(
        &mut connection,
        "environments.agent_delete",
        json!({"environment_id": first, "agent_id": agent_id}),
    );
    assert_eq!(state.project_agents().start_retries(), 1);
    call(
        &mut connection,
        "environments.delete",
        json!({"id": second}),
    );
    assert_eq!(state.project_agents().start_retries(), 0);
}

#[derive(Debug, Default)]
struct CountedAwake(Arc<std::sync::atomic::AtomicUsize>);

struct CountedHold(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for CountedHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl imperium_ipc::Awake for CountedAwake {
    fn hold(&self) -> Result<Box<dyn Send>, String> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::new(CountedHold(Arc::clone(&self.0))))
    }
}

#[tokio::test]
async fn the_machine_is_kept_awake_only_while_a_turn_runs_and_only_when_asked_to() {
    // A model that accepts and never answers, so a turn runs until it is stopped.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            open.push(stream);
        }
    });
    for on in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let state = daemon_with(
            home.path(),
            &url,
            &format!("[initiative]\nkeep_awake = {on}"),
        );
        let held = CountedAwake::default();
        let live = Arc::clone(&held.0);
        state.set_awake_holder(Arc::new(held));
        let mut connection = connect(&state);
        let id = new_environment(&mut connection, folder.path());
        let agent = call(
            &mut connection,
            "environments.agent_create",
            json!({"environment_id": id, "name": "Planner"}),
        );
        let session = state
            .session(agent["session_id"].as_str().unwrap())
            .unwrap();
        session.send("work".into()).unwrap();
        let count = || live.load(std::sync::atomic::Ordering::SeqCst);
        if on {
            until(|| count() == 1).await;
        } else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(count(), 0);
        }
        session.stop();
        until(|| count() == 0).await;
    }
}

/// A session an agent starts in a turn nobody typed counts as unattended work; one it starts
/// because the user asked does not.
#[tokio::test]
async fn a_session_started_in_an_unattended_turn_counts_as_unattended() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let log: Log = Arc::default();
    let gate: Gate = Arc::new(tokio::sync::watch::channel(false).0);
    let state = daemon(
        home.path(),
        &fake_model_gated(Arc::clone(&log), Arc::clone(&gate)).await,
    );
    let mut connection = connect(&state);
    let id = new_environment(&mut connection, folder.path());
    let agent = call(
        &mut connection,
        "environments.agent_create",
        json!({"environment_id": id, "name": "Planner", "role": "Plans."}),
    );
    let session_id = agent["session_id"].as_str().unwrap().to_string();
    let ids = || -> Vec<String> {
        state
            .sessions()
            .iter()
            .map(|session| session.id().to_string())
            .filter(|id| id != &session_id)
            .collect()
    };

    say(&state, &session_id, "please start a session typed").await;
    let typed = ids();
    assert_eq!(typed.len(), 1, "{typed:?}");
    assert!(!state.budgets().is_self_started(&typed[0]));

    let session = state.session(&session_id).unwrap();
    session
        .send_unattended("please start a session alone".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while ids().len() < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the unattended turn starts a session");
    let own = ids().into_iter().find(|id| id != &typed[0]).unwrap();
    assert!(state.budgets().is_self_started(&own));
    gate.send_replace(true);
}
