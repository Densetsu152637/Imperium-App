//! `session.move`: a session goes to another project (environment), or out of all of them, with
//! that project's folders and permissions and nothing it was granted before. Only the user may
//! move one, a busy one is refused rather than stopped, and what the move would allow is said
//! before anything changes.

use crate::common::config::environment as project;

use crate::common::config::fake_daemon as daemon;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use axum::response::IntoResponse;
use imperium_api::PermissionMode;
use imperium_core::{Connection, DaemonState, SessionOptions};
use imperium_engine::Session;
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, codes};
use imperium_protocol::methods::{
    EnvironmentCreateParams, EnvironmentUpdateParams, UNSORTED_ENVIRONMENT,
};
use imperium_protocol::permissions::{PermissionRule, PermissionSet, RuleAction};
use imperium_protocol::session::{PermissionDecision, SessionEvent, SessionStatus};
use serde_json::{Value, json};

/// An endpoint nothing listens on.
const NOWHERE: &str = "http://127.0.0.1:9/v1";

async fn call(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, ErrorObject> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(20), deferred)
            .await
            .expect("an answer within 20 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error),
    }
}

async fn shaken(mut connection: Connection) -> Connection {
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 67}});
    call(&mut connection, "system.handshake", handshake)
        .await
        .unwrap();
    connection
}

/// The user's own connection, as the desktop app makes it.
async fn user(state: &Arc<DaemonState>) -> Connection {
    shaken(Connection::new(Arc::clone(state)).as_desktop_app_for_tests()).await
}

fn rules(state: &DaemonState, environment: &str, rules: &[(&str, &str, RuleAction)]) {
    state
        .environments()
        .update(EnvironmentUpdateParams {
            id: environment.into(),
            permissions: Some(PermissionSet {
                grants: Vec::new(),
                rules: rules
                    .iter()
                    .map(|(tool, pattern, action)| PermissionRule {
                        tool: (*tool).into(),
                        pattern: (*pattern).into(),
                        action: *action,
                    })
                    .collect(),
            }),
            ..EnvironmentUpdateParams::default()
        })
        .unwrap();
}

fn session_in(state: &DaemonState, environment: &str) -> String {
    state
        .create_in_environment(environment, None, SessionOptions::default())
        .unwrap()
        .0
        .id()
        .to_string()
}

/// Moves the session, agreeing to whatever the daemon says it allows.
async fn agree(connection: &mut Connection, id: &str, to: Option<&str>) -> Vec<String> {
    let mut params = json!({"session_id": id, "environment_id": to});
    let first = call(connection, "session.move", params.clone())
        .await
        .unwrap();
    if first["moved"] == true {
        return Vec::new();
    }
    params["accepted"] = first["widens"].clone();
    let second = call(connection, "session.move", params).await.unwrap();
    assert_eq!(second["moved"], true, "{second}");
    serde_json::from_value(first["widens"].clone()).unwrap()
}

async fn refusal(connection: &mut Connection, id: &str, to: Option<&str>) -> String {
    let params = json!({"session_id": id, "environment_id": to});
    let error = call(connection, "session.move", params)
        .await
        .expect_err("the move is refused");
    assert_eq!(error.code, codes::INVALID_PARAMS, "{}", error.message);
    error.message
}

fn environment_of(state: &DaemonState, id: &str) -> Option<String> {
    let session = state.session(id).expect("the session runs");
    state.summary(&session).environment_id
}

fn same(a: &str, b: &Path) -> bool {
    Path::new(a).canonicalize().unwrap() == b.canonicalize().unwrap()
}

/// Waits for the session's status, which follows its turn's last event.
async fn until(session: &Session, status: SessionStatus) {
    for _ in 0..400 {
        if session.status().0 == status {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the session stays {:?}, not {status:?}", session.status());
}

/// An agent's command (this process, which the daemon knows for its own), a client over loopback
/// TCP (no process on the local socket) and a paired phone are refused, and nothing moves.
#[tokio::test]
async fn only_the_user_may_move_a_session() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), NOWHERE);
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    let id = session_in(&state, &from);
    let params = json!({"session_id": id, "environment_id": to});

    let new = || Connection::new(Arc::clone(&state));
    for (who, connection) in [
        ("an agent", new().with_peer(Some((std::process::id(), 0)))),
        ("loopback TCP", new()),
        (
            "a phone",
            Connection::restricted(Arc::clone(&state), vec!["session.move"]),
        ),
    ] {
        let mut connection = shaken(connection).await;
        let error = call(&mut connection, "session.move", params.clone())
            .await
            .expect_err(who);
        assert_eq!(error.code, codes::FORBIDDEN, "{who}: {}", error.message);
    }
    assert_eq!(environment_of(&state, &id), Some(from));
}

#[tokio::test]
async fn a_move_says_what_it_allows_first_and_takes_the_new_projects_settings() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), NOWHERE);
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    rules(&state, &from, &[("run_command", "rm", RuleAction::Deny)]);
    rules(
        &state,
        &to,
        &[("run_command", "cargo test", RuleAction::Allow)],
    );
    let mut connection = user(&state).await;
    let created = call(
        &mut connection,
        "session.create",
        json!({"environment_id": from, "caller_key": true}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_string();
    assert!(created["caller_key"].is_string(), "{created}");
    let session = state.session(&id).unwrap();
    state.set_permission_mode(&session, PermissionMode::Full);
    drop(session);

    // Asked first: nothing changes, and each change is named.
    let params = json!({"session_id": id, "environment_id": to});
    let asked = call(&mut connection, "session.move", params.clone())
        .await
        .unwrap();
    assert_eq!(asked["moved"], false);
    let widens: Vec<String> = serde_json::from_value(asked["widens"].clone()).unwrap();
    assert_eq!(widens.len(), 3, "{widens:?}");
    assert!(widens[0].starts_with("It can read and change files in"));
    assert!(widens[1].contains("without asking: run_command cargo test"));
    assert!(widens[2].contains("no longer applies: run_command rm"));
    assert_eq!(environment_of(&state, &id), Some(from.clone()));

    // Agreeing to only some of it moves nothing either.
    let mut partly = params.clone();
    partly["accepted"] = json!([widens[0]]);
    let still = call(&mut connection, "session.move", partly).await.unwrap();
    assert_eq!(still["moved"], false);
    assert_eq!(environment_of(&state, &id), Some(from.clone()));

    let mut announced = state.announcements();
    let mut agreed = params;
    agreed["accepted"] = json!(widens);
    let moved = call(&mut connection, "session.move", agreed).await.unwrap();
    assert_eq!(moved["moved"], true);

    let session = state.session(&id).unwrap();
    let summary = state.summary(&session);
    assert_eq!(summary.environment_id.as_deref(), Some(to.as_str()));
    assert_eq!(summary.folders.len(), 1);
    assert!(same(&summary.folders[0], two.path()));
    assert_eq!(
        summary.permission_mode.as_deref(),
        Some("default"),
        "a mode given in the old project does not come along"
    );
    // Every list hears of it at once.
    let mut told = false;
    while let Ok(notice) = announced.try_recv() {
        told |= notice.method == imperium_protocol::methods::SESSION_UPDATED
            && notice.params["session_id"] == id.as_str()
            && notice.params["environment_id"] == to.as_str();
    }
    assert!(told, "no session.updated for the move");
    // Journalled, with what the user agreed to.
    let (history, _) = session.subscribe_with_history();
    assert!(
        history.iter().any(|event| matches!(
            &event.event,
            SessionEvent::Notice { message }
                if message.contains("moved from one to two") && message.contains(&widens[1])
        )),
        "{history:?}"
    );
    // The creator's right to answer its requests ended with the old project.
    let record = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{id}.meta.json"));
    let record: Value = serde_json::from_str(&std::fs::read_to_string(record).unwrap()).unwrap();
    assert!(record.get("caller_key_sha256").is_none(), "{record}");

    // And it is still there after a restart.
    drop((session, connection, state));
    let state = daemon(home.path(), NOWHERE);
    assert_eq!(state.resume_sessions(), 1);
    assert_eq!(environment_of(&state, &id), Some(to));
    let summary = state.summary(&state.session(&id).unwrap());
    assert!(same(&summary.folders[0], two.path()));
}

/// What the tests ask the writing model for.
const ASK: &str = "please write it down";

/// Writes a file on every message that says [`ASK`], then answers.
async fn writing_model() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let done = messages
            .iter()
            .rev()
            .take_while(|message| !message["content"].to_string().contains(ASK))
            .any(|message| message["role"] == "tool");
        let delta = if done {
            json!({"content": "Done."})
        } else {
            let arguments = json!({"path": "out.txt", "content": "x"}).to_string();
            json!({"tool_calls": [{"index": 0, "id": format!("c{}", messages.len()),
                       "function": {"name": "write_file", "arguments": arguments}}]})
        };
        let chunk = json!({"choices": [{"delta": delta}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
            .into_response()
    })
    .await
}

/// Sends a message, answers what it asks with `answer`, and returns how many times it asked.
async fn turn(session: &Session, answer: PermissionDecision) -> usize {
    let mut events = session.subscribe();
    session.send(ASK.into()).unwrap();
    let mut asked = 0;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap()
            .event;
        match event {
            SessionEvent::PermissionRequested { request_id, .. } => {
                asked += 1;
                session.respond(request_id, answer.clone()).unwrap();
            }
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    until(session, SessionStatus::Idle).await;
    asked
}

#[tokio::test]
async fn an_always_allow_given_in_the_old_project_does_not_come_along() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &writing_model().await);
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    let id = session_in(&state, &from);
    let session = state.session(&id).unwrap();
    assert_eq!(turn(&session, PermissionDecision::AllowForSession).await, 1);
    assert_eq!(turn(&session, PermissionDecision::Deny).await, 0);
    drop(session);

    agree(&mut user(&state).await, &id, Some(&to)).await;

    let session = state.session(&id).unwrap();
    assert_eq!(turn(&session, PermissionDecision::Allow).await, 1);
    assert!(
        two.path().join("out.txt").is_file(),
        "it works in the new folder"
    );
}

#[tokio::test]
async fn a_busy_session_is_refused_and_nothing_is_stopped() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // Accepts connections and never answers: a turn on it keeps running.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", silent.local_addr().unwrap());
    let state = daemon(home.path(), &url);
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    let mut connection = user(&state).await;

    let running = session_in(&state, &from);
    let session = state.session(&running).unwrap();
    session.send("go".into()).unwrap();
    until(&session, SessionStatus::Working).await;
    let why = refusal(&mut connection, &running, Some(&to)).await;
    assert!(why.contains("a turn is running"), "{why}");
    assert_eq!(session.status().0, SessionStatus::Working);

    let delegating = session_in(&state, &from);
    state
        .session(&delegating)
        .unwrap()
        .notify(SessionEvent::TaskSpawned {
            task_id: "t1".into(),
            brief: "look around".into(),
            model: "fake:m".into(),
            title: "Look around".into(),
            at_ms: None,
            profile: None,
            effort: None,
            parent_id: None,
        });
    let why = refusal(&mut connection, &delegating, Some(&to)).await;
    assert!(why.contains("a subagent is still working"), "{why}");

    for id in [&running, &delegating] {
        assert_eq!(environment_of(&state, id), Some(from.clone()));
    }
}

#[tokio::test]
async fn a_session_waiting_for_an_approval_is_refused_and_keeps_waiting() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &writing_model().await);
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    let id = session_in(&state, &from);
    let session = state.session(&id).unwrap();
    session.send(ASK.into()).unwrap();
    until(&session, SessionStatus::NeedsAttention).await;

    let why = refusal(&mut user(&state).await, &id, Some(&to)).await;
    assert!(why.contains("waits for your answer"), "{why}");
    assert!(session.is_asking());
    assert_eq!(environment_of(&state, &id), Some(from));
}

#[tokio::test]
async fn a_move_to_the_same_an_unknown_or_an_empty_project_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let one = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), NOWHERE);
    let from = project(&state, "one", one.path());
    let empty = state
        .environments()
        .create(EnvironmentCreateParams {
            name: "empty".into(),
            ..EnvironmentCreateParams::default()
        })
        .unwrap()
        .id;
    let id = session_in(&state, &from);
    let mut connection = user(&state).await;
    for (to, expected) in [
        (from.as_str(), "already in one"),
        ("nowhere", "there is no project"),
        (empty.as_str(), "has no folders yet"),
    ] {
        let why = refusal(&mut connection, &id, Some(to)).await;
        assert!(why.contains(expected), "{why}");
    }
    state.archive(&id).unwrap();
    let why = refusal(&mut connection, &id, None).await;
    assert!(why.contains("archived"), "{why}");
}

/// Out of every project: it keeps its folder under the user's own rules, stays out after a
/// restart, and can be put back.
#[tokio::test]
async fn a_session_moved_to_unsorted_stays_there_after_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let one = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), NOWHERE);
    let from = project(&state, "one", one.path());
    rules(&state, &from, &[("run_command", "rm", RuleAction::Deny)]);
    let id = session_in(&state, &from);
    let widens = agree(&mut user(&state).await, &id, None).await;
    assert_eq!(widens.len(), 1, "only the lost rule: {widens:?}");
    assert!(widens[0].contains("run_command rm"), "{widens:?}");

    drop(state);
    let state = daemon(home.path(), NOWHERE);
    assert_eq!(state.resume_sessions(), 1);
    let summary = state.summary(&state.session(&id).unwrap());
    assert_eq!(
        summary.environment_id.as_deref(),
        Some(UNSORTED_ENVIRONMENT)
    );
    assert!(same(&summary.folders[0], one.path()));

    let mut connection = user(&state).await;
    let why = refusal(&mut connection, &id, None).await;
    assert!(why.contains("already in Unsorted"), "{why}");
    let widens = agree(&mut connection, &id, Some(&from)).await;
    assert_eq!(widens, Vec::<String>::new(), "the project allows no more");
    assert_eq!(environment_of(&state, &id), Some(from));
}

/// Home's sessions work in their scratch folder: what is in it goes with the session.
#[tokio::test]
async fn the_files_of_a_home_session_go_with_it() {
    let home = tempfile::tempdir().unwrap();
    let one = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), NOWHERE);
    let to = project(&state, "one", one.path());
    let id = session_in(&state, "home");
    let old = state.summary(&state.session(&id).unwrap()).folders[0].clone();
    std::fs::write(Path::new(&old).join("draft.md"), "kept").unwrap();
    let mut connection = user(&state).await;

    agree(&mut connection, &id, None).await;
    let unsorted = state.summary(&state.session(&id).unwrap()).folders[0].clone();
    assert!(!Path::new(&old).exists(), "moved, not copied");
    let draft = std::fs::read_to_string(Path::new(&unsorted).join("draft.md")).unwrap();
    assert_eq!(draft, "kept");

    agree(&mut connection, &id, Some(&to)).await;
    let scratch = state
        .workspaces_root()
        .join(&to)
        .join("sessions")
        .join(&id)
        .join("draft.md");
    assert_eq!(std::fs::read_to_string(scratch).unwrap(), "kept");
}

/// A Home session taken out of every project, and the folder it works in.
async fn unsorted_from_home(state: &Arc<DaemonState>) -> (String, String) {
    let id = session_in(state, "home");
    agree(&mut user(state).await, &id, None).await;
    let folder = folder_of(state, &id);
    (id, folder)
}

fn folder_of(state: &DaemonState, id: &str) -> String {
    let summary = state.summary(&state.session(id).unwrap());
    summary.folders[0].clone()
}

/// Archiving deletes its scratch folder; unarchiving makes a new, empty one, as for Home.
#[tokio::test]
async fn a_home_session_moved_to_unsorted_can_be_unarchived() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), NOWHERE);
    let (id, folder) = unsorted_from_home(&state).await;
    // Twice: the record the session writes when it starts keeps what the move wrote.
    for _ in 0..2 {
        state.archive(&id).unwrap();
        assert!(!Path::new(&folder).exists());
        state.unarchive(&id).unwrap();
        assert_eq!(folder_of(&state, &id), folder);
        assert!(Path::new(&folder).is_dir());
        assert_eq!(
            environment_of(&state, &id).as_deref(),
            Some(UNSORTED_ENVIRONMENT)
        );
    }
}

/// Its scratch folder goes with the working folders, and the session with it.
#[tokio::test]
async fn a_home_session_moved_to_unsorted_follows_the_working_folders() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), NOWHERE);
    let (id, folder) = unsorted_from_home(&state).await;
    std::fs::write(Path::new(&folder).join("draft.md"), "kept").unwrap();

    let target = elsewhere.path().join("moved");
    let moved = state
        .move_workspaces(&target.display().to_string())
        .unwrap();
    assert_eq!(moved.warnings, Vec::<String>::new());
    assert_eq!(moved.restarted_sessions, vec![id.clone()]);
    let expected = target.join("unsorted").join("sessions").join(&id);
    assert!(same(&folder_of(&state, &id), &expected));
    let draft = std::fs::read_to_string(expected.join("draft.md")).unwrap();
    assert_eq!(draft, "kept");

    // And once more from its record alone.
    state.archive(&id).unwrap();
    state.unarchive(&id).unwrap();
    assert!(same(&folder_of(&state, &id), &expected));
}

/// "Always allow" in a session of no project has nowhere to go: it must not become a rule for
/// every project.
#[tokio::test]
async fn an_always_allow_in_unsorted_is_refused_and_adds_no_global_rule() {
    let home = tempfile::tempdir().unwrap();
    let one = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), NOWHERE);
    let from = project(&state, "one", one.path());
    let id = session_in(&state, &from);
    let mut connection = user(&state).await;
    agree(&mut connection, &id, None).await;

    let before = call(&mut connection, "permissions.get", json!({}))
        .await
        .unwrap();
    let rule = json!({"tool": "run_command", "pattern": "git status", "action": "allow"});
    let error = call(
        &mut connection,
        "permissions.add_rule",
        json!({"session_id": id, "rule": rule}),
    )
    .await
    .expect_err("there is no project to add the rule to");
    assert_eq!(error.code, codes::INVALID_PARAMS, "{}", error.message);
    assert!(error.message.contains("in no project"), "{}", error.message);
    let after = call(&mut connection, "permissions.get", json!({}))
        .await
        .unwrap();
    assert_eq!(after["global"], before["global"]);
}

/// Sends a message and waits until its file write asks: the request's id and suggested rules.
async fn asked(session: &Session) -> (u64, Vec<PermissionRule>) {
    let mut events = session.subscribe();
    session.send(ASK.into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("a request within 20 s")
            .unwrap()
            .event;
        if let SessionEvent::PermissionRequested {
            request_id,
            suggested_rules,
            ..
        } = event
        {
            assert!(!suggested_rules.is_empty(), "the write suggests a rule");
            return (request_id, suggested_rules);
        }
    }
}

fn rules_of(state: &DaemonState, environment: &str) -> Vec<PermissionRule> {
    let environment = state.environments().get(environment).unwrap();
    environment.permissions.rules
}

/// Answers `request_id` in a way that lasts, and expects the refusal `why` for each such answer.
async fn too_late(
    connection: &mut Connection,
    id: &str,
    (request_id, rules): (u64, &[PermissionRule]),
    why: &str,
) {
    for decision in [
        json!({"allow_always": {"rules": rules}}),
        json!("allow_and_switch_mode"),
    ] {
        let params = json!({"session_id": id, "request_id": request_id, "decision": decision});
        let error = call(connection, "session.respond", params)
            .await
            .expect_err("the request no longer waits");
        assert_eq!(error.code, codes::INVALID_PARAMS, "{}", error.message);
        assert!(error.message.contains(why), "{}", error.message);
    }
}

/// "Always" on a request that waits is saved to the session's project. The same answer on that old
/// card again saves nothing, neither there nor, after a move, in the project the session is in now.
#[tokio::test]
async fn an_always_answer_to_an_answered_request_saves_nothing_also_after_a_move() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let state = daemon(home.path(), &writing_model().await);
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    let id = session_in(&state, &from);
    let session = state.session(&id).unwrap();
    let mut connection = user(&state).await;

    let (request_id, suggested) = asked(&session).await;
    let always = json!({"session_id": id, "request_id": request_id,
                        "decision": {"allow_always": {"rules": suggested}}});
    call(&mut connection, "session.respond", always)
        .await
        .unwrap();
    until(&session, SessionStatus::Idle).await;
    assert_eq!(rules_of(&state, &from), suggested);
    rules(&state, &from, &[]);

    let mode = session.permission_mode();
    let answered = (request_id, suggested.as_slice());
    too_late(&mut connection, &id, answered, "no longer waits").await;
    assert!(rules_of(&state, &from).is_empty());
    assert_eq!(session.permission_mode(), mode);
    drop(session);

    agree(&mut connection, &id, Some(&to)).await;
    too_late(&mut connection, &id, answered, "no longer waits").await;
    assert!(rules_of(&state, &from).is_empty());
    assert!(rules_of(&state, &to).is_empty());
    let session = state.session(&id).unwrap();
    assert_eq!(session.permission_mode(), PermissionMode::Default);
}

/// Stopping the session takes its request back: a lasting answer to it saves nothing.
#[tokio::test]
async fn an_always_answer_to_a_withdrawn_request_saves_nothing() {
    let home = tempfile::tempdir().unwrap();
    let one = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &writing_model().await);
    let from = project(&state, "one", one.path());
    let id = session_in(&state, &from);
    let session = state.session(&id).unwrap();
    let mut connection = user(&state).await;

    let (request_id, suggested) = asked(&session).await;
    let mut events = session.subscribe();
    let stop = json!({"session_id": id, "action": "stop"});
    call(&mut connection, "session.control", stop)
        .await
        .unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("the request is taken back within 20 s")
            .unwrap();
        if matches!(event.event, SessionEvent::PermissionWithdrawn { .. }) {
            break;
        }
    }
    let withdrawn = (request_id, suggested.as_slice());
    too_late(&mut connection, &id, withdrawn, "was withdrawn").await;
    assert!(rules_of(&state, &from).is_empty());
    assert_eq!(session.permission_mode(), PermissionMode::Default);
}

/// Switching the mode from a request that waits works; it is refused only once that is over.
#[tokio::test]
async fn a_waiting_request_may_switch_the_mode() {
    let home = tempfile::tempdir().unwrap();
    let one = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &writing_model().await);
    let from = project(&state, "one", one.path());
    let id = session_in(&state, &from);
    let session = state.session(&id).unwrap();
    let (request_id, _) = asked(&session).await;
    let switch = json!({"session_id": id, "request_id": request_id,
                        "decision": "allow_and_switch_mode"});
    call(&mut user(&state).await, "session.respond", switch)
        .await
        .unwrap();
    assert_eq!(session.permission_mode(), PermissionMode::Auto);
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn a_worktree_is_kept_only_by_a_project_with_its_repository() {
    let home = tempfile::tempdir().unwrap();
    let (repo, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    git(repo.path(), &["init", "-q"]);
    std::fs::create_dir(repo.path().join("app")).unwrap();
    std::fs::write(repo.path().join("app/main.txt"), "hello\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    let state = daemon(home.path(), NOWHERE);
    let from = project(&state, "whole", repo.path());
    let part = project(&state, "part", &repo.path().join("app"));
    let other = project(&state, "other", elsewhere.path());
    let options = SessionOptions {
        worktree: true,
        ..SessionOptions::default()
    };
    let (session, _) = state.create_in_environment(&from, None, options).unwrap();
    let id = session.id().to_string();
    drop(session);
    let before = state.summary(&state.session(&id).unwrap()).worktrees;
    assert_eq!(before.len(), 1);
    let mut connection = user(&state).await;

    let why = refusal(&mut connection, &id, Some(&other)).await;
    assert!(why.contains("no folder in that repository"), "{why}");
    let why = refusal(&mut connection, &id, None).await;
    assert!(why.contains("git worktree"), "{why}");
    assert_eq!(environment_of(&state, &id), Some(from));

    // The other project of the same repository names a folder in it: the session works in the
    // same folder of its own worktree, on its own branch.
    agree(&mut connection, &id, Some(&part)).await;
    let summary = state.summary(&state.session(&id).unwrap());
    assert_eq!(summary.environment_id.as_deref(), Some(part.as_str()));
    assert_eq!(summary.worktrees.len(), 1);
    assert_eq!(summary.worktrees[0].branch, before[0].branch);
    assert!(same(
        &summary.folders[0],
        &Path::new(&before[0].path).join("app")
    ));
    assert!(Path::new(&before[0].path).join("app/main.txt").is_file());
}

/// A folder link where `at` is, to `target`: a symbolic link on Unix, a junction (which needs no
/// privilege) on Windows.
fn link_folder(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

/// An agent may write in its own worktree, so it can put a link where the other project's folder
/// is: the move would open what the link leads to, under the name of the folder.
#[tokio::test]
async fn a_linked_folder_in_the_worktree_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (repo, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    git(repo.path(), &["init", "-q"]);
    std::fs::create_dir(repo.path().join("app")).unwrap();
    std::fs::write(repo.path().join("app/main.txt"), "hello\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    let state = daemon(home.path(), NOWHERE);
    let whole = project(&state, "whole", repo.path());
    let part = project(&state, "part", &repo.path().join("app"));
    let options = SessionOptions {
        worktree: true,
        ..SessionOptions::default()
    };
    let (session, _) = state.create_in_environment(&whole, None, options).unwrap();
    let id = session.id().to_string();
    drop(session);
    let summary = state.summary(&state.session(&id).unwrap());
    let app = Path::new(&summary.worktrees[0].path).join("app");
    std::fs::remove_dir_all(&app).unwrap();
    link_folder(outside.path(), &app);

    let why = refusal(&mut user(&state).await, &id, Some(&part)).await;
    assert!(why.contains("is a link, or leads out of it"), "{why}");
    assert_eq!(environment_of(&state, &id), Some(whole));
}

#[tokio::test]
async fn a_session_preparing_a_turn_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    // A prompt hook that takes long keeps the turn in preparation, with the session idle.
    let slow = if cfg!(windows) {
        "ping -n 30 127.0.0.1"
    } else {
        "sleep 30"
    };
    let state = crate::common::config::fake_daemon_with_settings(
        home.path(),
        NOWHERE,
        &format!("[[hooks]]\nevent = \"prompt.submit\"\ncommand = \"{slow}\"\n"),
    );
    let from = project(&state, "one", one.path());
    let to = project(&state, "two", two.path());
    let mut connection = user(&state).await;

    let id = session_in(&state, &from);
    let session = state.session(&id).unwrap();
    session.send("go".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while session.turn_message().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the message is taken");
    let why = refusal(&mut connection, &id, Some(&to)).await;
    assert!(why.contains("about to start its turn"), "{why}");
    assert_eq!(environment_of(&state, &id), Some(from));
    let _ = session
        .cancel_turn(imperium_protocol::session::StopCause::User)
        .await;
}
