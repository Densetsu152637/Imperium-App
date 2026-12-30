//! A session started in an environment can use every folder of it and nothing else: its agent
//! reads a file in the environment's second folder and is refused one outside all folders. The
//! session records its environment, and survives a restart in it.

use crate::common::config::fake_daemon as daemon;
use crate::common::http::sse;
use crate::common::rpc::immediate_value as call;

use std::sync::Arc;
use std::time::Duration;

use imperium_core::Connection;
use imperium_protocol::jsonrpc::Outcome;
use serde_json::{Value, json};

fn read(id: &str, path: &str) -> String {
    sse(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
        "function":{"name":"read_file","arguments":json!({"path": path}).to_string()}}]}}]}),
    )
}

/// Reads `inside`, then `outside`, then reports.
async fn fake_model(inside: String, outside: String) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let (inside, outside) = (inside.clone(), outside.clone());
        async move {
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let tool_results = messages.iter().filter(|m| m["role"] == "tool").count();
            let body = match tool_results {
                0 => read("a", &inside),
                1 => read("b", &outside),
                _ => sse(json!({"choices":[{"delta":{"content":"Done."}}]})),
            };
            ([("content-type", "text/event-stream")], body)
        }
    })
    .await
}

#[tokio::test]
async fn a_session_uses_every_folder_of_its_environment_and_nothing_else() {
    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(
        second.path().join("notes.txt"),
        "kept in the second folder\n",
    )
    .unwrap();
    std::fs::write(outside.path().join("secret.txt"), "not for the agent\n").unwrap();
    let url = fake_model(
        second.path().join("notes.txt").display().to_string(),
        outside.path().join("secret.txt").display().to_string(),
    )
    .await;

    let state = daemon(home.path(), &url);
    let mut connection = crate::common::rpc::user_connection(&state, 2);
    let env = call(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Both", "folders": [first.path(), second.path()]}),
    );
    let env_id = env["id"].as_str().unwrap().to_string();
    let created = call(
        &mut connection,
        3,
        "session.create",
        json!({"environment_id": env_id}),
    );
    assert_eq!(created["environment_id"], env_id.as_str());
    assert_eq!(created["folders"].as_array().unwrap().len(), 2);
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let listed = call(&mut connection, 4, "session.list", json!({}));
    assert_eq!(listed["sessions"][0]["environment_id"], env_id.as_str());

    let session = state.session(&session_id).unwrap();
    let mut events = session.subscribe();
    session.send("read both".into()).unwrap();
    let results = crate::common::events::collect_tool_results(&mut events).await;
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(
        results[0].0 && results[0].1.contains("kept in the second folder"),
        "{results:?}"
    );
    assert!(
        !results[1].0 && results[1].1.contains("outside the workspace"),
        "{results:?}"
    );

    // After a restart the session continues in its environment. The old daemon's process is
    // gone: its journals are released, as its end would.
    for session in state.sessions() {
        session.release_journal();
    }
    drop(events);
    drop(session);
    drop(connection);
    drop(state);
    let state = daemon(home.path(), &url);
    assert_eq!(state.resume_sessions(), 1);
    let mut connection = crate::common::rpc::user_connection(&state, 2);
    let listed = call(&mut connection, 2, "session.list", json!({}));
    assert_eq!(listed["sessions"][0]["environment_id"], env_id.as_str());
    assert_eq!(
        listed["sessions"][0]["folders"].as_array().unwrap().len(),
        2
    );
}

#[tokio::test]
async fn a_bare_project_folder_becomes_an_environment() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let mut connection = crate::common::rpc::user_connection(&state, 2);
    let first = call(
        &mut connection,
        2,
        "session.create",
        json!({"project_dir": project.path()}),
    );
    let second = call(
        &mut connection,
        3,
        "session.create",
        json!({"project_dir": project.path()}),
    );
    assert!(first["environment_id"].is_string());
    assert_eq!(first["environment_id"], second["environment_id"]);
    let envs = call(&mut connection, 4, "environments.list", json!({}));
    assert_eq!(
        envs["environments"].as_array().unwrap().len(),
        2,
        "Home and the project's environment"
    );
}

#[tokio::test]
async fn pins_on_environments_and_sessions_survive_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let handshake =
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}});
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    // These tests drive the daemon as the user would: answers, rules, profiles and modes are
    // the user's own calls now, so every caller here stands in for the user's own process.
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    call(&mut connection, 1, "system.handshake", handshake.clone());
    let env = call(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Pinned", "folders": [folder.path()]}),
    );
    assert_eq!(env["pinned"], false);
    let env_id = env["id"].as_str().unwrap().to_string();
    let pinned = call(
        &mut connection,
        3,
        "environments.update",
        json!({"id": env_id, "pinned": true}),
    );
    assert_eq!(pinned["pinned"], true);
    // Updating something else leaves the pin alone.
    let renamed = call(
        &mut connection,
        4,
        "environments.update",
        json!({"id": env_id, "name": "Still pinned"}),
    );
    assert_eq!(renamed["pinned"], true);

    let created = call(
        &mut connection,
        5,
        "session.create",
        json!({"environment_id": env_id}),
    );
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let listed = call(&mut connection, 6, "session.list", json!({}));
    assert_eq!(listed["sessions"][0]["pinned"], false);
    let mut announcements = state.announcements();
    let control = |pinned: Option<bool>| {
        let mut params = json!({"session_id": session_id, "action": "set_pinned"});
        if let Some(pinned) = pinned {
            params["pinned"] = json!(pinned);
        }
        json!({"jsonrpc": "2.0", "id": 7, "method": "session.control", "params": params})
            .to_string()
    };
    let handled = connection.handle_text(&control(Some(true)));
    let response = handled.deferred.expect("a deferred reply").await;
    assert!(
        matches!(response.outcome, Outcome::Result(_)),
        "{response:?}"
    );
    let updated = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let notice = announcements.recv().await.unwrap();
            if notice.method == "session.updated" {
                break notice.params;
            }
        }
    })
    .await
    .expect("session.updated is announced");
    assert_eq!(updated["pinned"], true);
    let listed = call(&mut connection, 8, "session.list", json!({}));
    assert_eq!(listed["sessions"][0]["pinned"], true);
    // set_pinned needs `pinned`.
    let handled = connection.handle_text(&control(None));
    let response = handled.deferred.expect("a deferred reply").await;
    assert!(
        matches!(response.outcome, Outcome::Error(_)),
        "{response:?}"
    );

    // After a restart both are still pinned.
    drop(announcements);
    drop(connection);
    drop(state);
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    assert_eq!(state.resume_sessions(), 1);
    // These tests drive the daemon as the user would: answers, rules, profiles and modes are
    // the user's own calls now, so every caller here stands in for the user's own process.
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    call(&mut connection, 1, "system.handshake", handshake);
    let envs = call(&mut connection, 2, "environments.list", json!({}));
    assert_eq!(envs["environments"][1]["pinned"], true);
    let listed = call(&mut connection, 3, "session.list", json!({}));
    assert_eq!(listed["sessions"][0]["session_id"], session_id.as_str());
    assert_eq!(listed["sessions"][0]["pinned"], true);
}

#[tokio::test]
async fn environment_grants_open_paths_and_rules_deny_calls() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    std::fs::write(cache.path().join("index.txt"), "from the cache\n").unwrap();
    std::fs::write(project.path().join("secret.txt"), "not for the agent\n").unwrap();
    let url = fake_model(
        cache.path().join("index.txt").display().to_string(),
        "secret.txt".into(),
    )
    .await;

    let state = daemon(home.path(), &url);
    let mut connection = crate::common::rpc::user_connection(&state, 5);
    let env = call(
        &mut connection,
        2,
        "environments.create",
        json!({
            "name": "Granted",
            "folders": [project.path()],
            "permissions": {
                "grants": [{"path": cache.path(), "mode": "read"}],
                "rules": [{"tool": "read_file", "pattern": "secret.txt", "action": "deny"}]
            }
        }),
    );
    assert_eq!(env["permissions"]["grants"][0]["mode"], "read");
    let env_id = env["id"].as_str().unwrap().to_string();
    let created = call(
        &mut connection,
        3,
        "session.create",
        json!({"environment_id": env_id}),
    );
    let session = state
        .session(created["session_id"].as_str().unwrap())
        .unwrap();
    let results = crate::common::events::tool_results(&session, "read both").await;
    assert!(
        results[0].0 && results[0].1.contains("from the cache"),
        "{results:?}"
    );
    assert!(
        !results[1].0 && results[1].1.contains("permission rule denies"),
        "{results:?}"
    );

    // Global rules are saved in the user config; "always allow" adds to the environment.
    let saved = call(
        &mut connection,
        4,
        "permissions.set",
        json!({"rules": [{"tool": "run_command", "pattern": "cargo test", "action": "allow"}]}),
    );
    assert_eq!(saved["global"]["rules"][0]["pattern"], "cargo test");
    assert!(!saved["presets"].as_array().unwrap().is_empty());
    let added = call(
        &mut connection,
        5,
        "permissions.add_rule",
        json!({
            "session_id": created["session_id"],
            "rule": {"tool": "write_file", "pattern": "src/**", "action": "allow"}
        }),
    );
    assert_eq!(added["environment_id"], env_id.as_str());
    let listed = call(&mut connection, 6, "environments.list", json!({}));
    assert_eq!(
        listed["environments"][1]["permissions"]["rules"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let global = call(&mut connection, 7, "permissions.get", json!({}));
    assert_eq!(global["global"]["rules"].as_array().unwrap().len(), 1);
}

/// How sessions start in an environment is part of its record: saved and listed, replaced as a
/// whole by a sent `sessions`, left alone by a caller that sends none (an older app), and absent
/// from a daemon file that never had it.
#[tokio::test]
async fn an_environments_sessions_record_is_saved_replaced_and_left_alone_when_absent() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "http://127.0.0.1:9/v1");
    let mut connection = crate::common::rpc::user_connection(&state, 133);
    let env = call(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Work", "folders": [folder.path()]}),
    );
    let id = env["id"].as_str().unwrap().to_string();
    assert!(env.get("sessions").is_none(), "none means follow Settings");
    let set = json!({"mode": "code", "profile": "consul", "code_mode": "auto"});
    let updated = call(
        &mut connection,
        3,
        "environments.update",
        json!({"id": id, "sessions": set}),
    );
    assert_eq!(updated["sessions"], set);

    // An older app renames the environment and sends no `sessions`.
    let renamed = call(
        &mut connection,
        4,
        "environments.update",
        json!({"id": id, "name": "Work 2"}),
    );
    assert_eq!(renamed["sessions"], set);
    let reloaded = daemon(home.path(), "http://127.0.0.1:9/v1");
    let kept = reloaded.environments().get(&id).expect("saved");
    assert_eq!(serde_json::to_value(kept.sessions).unwrap(), set);

    // A sent record replaces the whole one: what it leaves empty follows Settings again.
    let replaced = call(
        &mut connection,
        5,
        "environments.update",
        json!({"id": id, "sessions": {"mode": "chat", "profile": ""}}),
    );
    assert_eq!(replaced["sessions"], json!({"mode": "chat"}));
    let cleared = call(
        &mut connection,
        6,
        "environments.update",
        json!({"id": id, "sessions": {}}),
    );
    assert!(cleared.get("sessions").is_none(), "{cleared}");

    // A profile that does not resolve is refused and nothing is saved.
    let refused = crate::common::rpc::immediate_result(
        &mut connection,
        7,
        "environments.update",
        json!({"id": id, "sessions": {"profile": "no-such-profile"}}),
    )
    .expect_err("refused");
    assert!(
        refused.message.contains("no-such-profile"),
        "{}",
        refused.message
    );
    assert!(state.environments().get(&id).unwrap().sessions.is_none());
}
