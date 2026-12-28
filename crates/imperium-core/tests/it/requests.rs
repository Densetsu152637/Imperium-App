//! The request queue: what a typed message asks for is kept until it is settled, the agent sees
//! what is open, a turn does not end over it, and only the user drops or edits one.

use crate::common::config::{fake_daemon, fake_daemon_with_settings};
use crate::common::events::after_turns;
use crate::common::rpc::reply_message_30 as call;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_core::{Connection, DaemonState, SessionOptions};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde_json::{Value, json};

/// A model that answers each request with the next of `calls` (by the tool results it has been
/// given), then with text; every request body is kept but that of the session's title, which is
/// asked for beside the turns after the first exchange.
async fn model(calls: Vec<Value>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let calls = calls.into_iter().map(|call| ("request_update", call));
    model_calling(calls.collect()).await
}

/// [`model`] with each call's tool named.
async fn model_calling(calls: Vec<(&'static str, Value)>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = Arc::clone(&bodies);
    let calls = Arc::new(calls);
    let url = crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let seen = Arc::clone(&seen);
        let calls = Arc::clone(&calls);
        async move {
            let done = body["messages"].as_array().map_or(0, |messages| {
                messages.iter().filter(|m| m["role"] == "tool").count()
            });
            let asks_title = body["messages"][0]["content"]
                .as_str()
                .is_some_and(|text| text.starts_with("You name chat sessions."));
            if !asks_title {
                seen.lock().unwrap().push(body);
            }
            let delta = match calls.get(done).filter(|_| !asks_title) {
                Some((name, arguments)) => json!({"tool_calls": [{
                    "index": 0, "id": format!("c{done}"),
                    "function": {"name": name, "arguments": arguments.to_string()}
                }]}),
                None => json!({"content": "Done."}),
            };
            let chunk = json!({"choices": [{"delta": delta}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await;
    (url, bodies)
}

async fn greet(connection: &mut Connection) {
    call(
        connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}}),
    )
    .await
    .unwrap();
}

async fn user(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state)).as_desktop_app_for_tests();
    greet(&mut connection).await;
    connection
}

fn create(state: &Arc<DaemonState>, folder: &Path) -> String {
    let (session, _) = state
        .create_session(&folder.display().to_string(), None)
        .unwrap();
    session.id().to_string()
}

async fn send(connection: &mut Connection, id: &str, text: &str, typed: bool) {
    call(
        connection,
        "session.send",
        json!({"session_id": id, "text": text, "typed": typed}),
    )
    .await
    .unwrap();
}

async fn items(connection: &mut Connection, id: &str) -> Vec<Value> {
    let listed = call(connection, "session.requests", json!({"session_id": id}))
        .await
        .unwrap();
    listed["items"].as_array().unwrap().clone()
}

fn states(items: &[Value]) -> Vec<&str> {
    items
        .iter()
        .map(|item| item["state"].as_str().unwrap())
        .collect()
}

fn started(history: &[AgentEvent]) -> usize {
    history
        .iter()
        .filter(|event| matches!(event.event, SessionEvent::TurnStarted { .. }))
        .count()
}

/// The history once it holds the notice that requests are still open.
async fn after_notice(state: &Arc<DaemonState>, id: &str) -> Vec<AgentEvent> {
    for _ in 0..600 {
        let (history, _) = state.session(id).unwrap().subscribe_with_history();
        if history.iter().any(|event| {
            matches!(&event.event, SessionEvent::Notice { message }
                if message.starts_with("Requests still open: r1, r2"))
        }) {
            return history;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no notice of the open requests");
}

fn offered(body: &Value) -> bool {
    body["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "request_update")
    })
}

#[tokio::test]
async fn a_single_typed_request_is_recorded_and_answered_by_its_turn() {
    let (url, bodies) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());

    send(&mut connection, &id, "What does this do?", true).await;
    after_turns(&state, &id, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let kept = items(&mut connection, &id).await;
    assert_eq!(states(&kept), ["done"]);
    assert_eq!(kept[0]["words"], "What does this do?");
    assert_eq!(kept[0]["note"], "answered");
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1, "no reminder");
    assert!(
        bodies[0]
            .to_string()
            .contains("Open request r1: this message.")
    );
    assert!(!offered(&bodies[0]), "one request needs no tool");
}

#[tokio::test]
async fn only_a_message_the_user_typed_makes_requests() {
    let (url, _) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());

    // Schedules, hooks, mods and agents' messages never say a person typed them.
    send(&mut connection, &id, "- a\n- b", false).await;
    after_turns(&state, &id, 1).await;
    assert!(items(&mut connection, &id).await.is_empty());
}

#[tokio::test]
async fn requests_of_a_session_that_reaches_further_are_changed_only_by_the_user() {
    let (url, _) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    let mut other = Connection::new(Arc::clone(&state));
    greet(&mut other).await;
    let change = json!({"session_id": id, "action": "add", "words": "x"});
    call(
        &mut connection,
        "session.control",
        json!({"session_id": id, "action": "set_permission_mode", "permission_mode": "full"}),
    )
    .await
    .unwrap();

    assert!(
        call(&mut other, "session.request_update", change.clone())
            .await
            .is_err()
    );
    assert!(items(&mut connection, &id).await.is_empty());
    call(&mut connection, "session.request_update", change)
        .await
        .unwrap();
    assert_eq!(states(&items(&mut connection, &id).await), ["new"]);
}

#[tokio::test]
async fn a_turn_over_open_requests_is_reminded_twice_and_then_ends() {
    let (url, bodies) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());

    send(&mut connection, &id, "- add a flag\n- write a test", true).await;
    let history = after_notice(&state, &id).await;

    assert_eq!(started(&history), 3, "the message and two reminders");
    assert_eq!(states(&items(&mut connection, &id).await), ["new", "new"]);
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 3);
    assert!(bodies[0].to_string().contains("Open requests (settle each"));
    assert!(offered(&bodies[0]));
    assert!(
        bodies[1]
            .to_string()
            .contains("these requests are still open")
    );
}

#[tokio::test]
async fn the_agent_settles_requests_and_is_refused_what_is_the_users() {
    let (url, bodies) = model(vec![
        json!({"id": "r1", "state": "dropped", "note": "n"}),
        json!({"id": "r9", "state": "done", "note": "n"}),
        json!({"id": "r1", "state": "done", "note": " "}),
        json!({"id": "r1", "state": "done", "note": "n", "words": "other"}),
        json!({"id": "r1", "state": "done", "note": "flag added"}),
        json!({"id": "r2", "state": "waiting", "note": "needs your key"}),
    ])
    .await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());

    send(&mut connection, &id, "- add a flag\n- write a test", true).await;
    let history = after_turns(&state, &id, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let kept = items(&mut connection, &id).await;
    assert_eq!(states(&kept), ["done", "waiting"]);
    assert_eq!(kept[0]["words"], "add a flag");
    assert_eq!(started(&history), 1);
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 7, "settled, so no reminder");
    let last = bodies[6].to_string();
    for refusal in [
        "only the user drops a request",
        "in this session",
        "done needs a note with the evidence",
        "only the user adds or edits a request",
    ] {
        assert!(last.contains(refusal), "{refusal}");
    }
}

#[tokio::test]
async fn with_the_setting_off_nothing_is_recorded_or_held_back() {
    let (url, bodies) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon_with_settings(home.path(), &url, "[sessions]\nrequests = false\n");
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());

    send(&mut connection, &id, "- a\n- b", true).await;
    after_turns(&state, &id, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(items(&mut connection, &id).await.is_empty());
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].to_string().contains("Open request"));
    assert!(!offered(&bodies[0]));
}

#[tokio::test]
async fn the_user_changes_requests_and_they_follow_a_branch_and_a_delete() {
    let (url, _) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    send(&mut connection, &id, "first", true).await;
    after_turns(&state, &id, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    for change in [
        json!({"session_id": id, "action": "add", "words": "added by hand"}),
        json!({"session_id": id, "action": "edit", "id": "r2", "words": "in other words"}),
        json!({"session_id": id, "action": "drop", "id": "r2"}),
        json!({"session_id": id, "action": "reopen", "id": "r1"}),
    ] {
        call(&mut connection, "session.request_update", change)
            .await
            .unwrap();
    }
    let kept = items(&mut connection, &id).await;
    assert_eq!(states(&kept), ["new", "dropped"]);
    assert_eq!(kept[1]["words"], "in other words");
    let file = state
        .paths()
        .data_dir()
        .join("sessions")
        .join(format!("{id}.requests"));
    assert!(file.exists(), "on disk, so a restart keeps them");

    let branched = call(&mut connection, "session.branch", json!({"session_id": id}))
        .await
        .unwrap();
    let branch = branched["session_id"].as_str().unwrap().to_string();
    assert_eq!(items(&mut connection, &branch).await, kept);

    call(&mut connection, "session.delete", json!({"session_id": id}))
        .await
        .unwrap();
    assert!(!file.exists());
    assert_eq!(
        items(&mut connection, &branch).await,
        kept,
        "a copy of its own"
    );
}

/// Waits until the session's turn, with any turns held after it, is over.
async fn idle(state: &Arc<DaemonState>, id: &str) -> Vec<AgentEvent> {
    after_turns(state, id, 1).await;
    let session = state.session(id).unwrap();
    for _ in 0..600 {
        if session.turn_message().is_none() {
            return session.subscribe_with_history().0;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the turn does not end");
}

/// The text of every message of a request body.
fn contents(body: &Value) -> Vec<&str> {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| message["content"].as_str())
        .collect()
}

/// Waits for the event `wanted` picks a request id out of.
async fn asked(
    events: &mut tokio::sync::broadcast::Receiver<AgentEvent>,
    wanted: fn(&SessionEvent) -> Option<u64>,
) -> u64 {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(id) = wanted(&events.recv().await.unwrap().event) {
                return id;
            }
        }
    })
    .await
    .expect("the agent asks")
}

#[tokio::test]
async fn the_session_list_counts_open_requests() {
    let (url, _) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());

    send(&mut connection, &id, "- add a flag\n- write a test", true).await;
    after_notice(&state, &id).await;

    let listed = call(&mut connection, "session.list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["sessions"][0]["open_requests"], 2);
}

const NESTED: &str = "- first point\n  - nested\n- second point";
const NESTED_OPEN: &str = "r1 new: first point\n  - nested";

#[tokio::test]
async fn a_compaction_puts_open_requests_back_word_for_word() {
    let (url, bodies) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon_with_settings(
        home.path(),
        &url,
        "[[models.catalog]]\nid = \"m\"\nspec = \"fake:m\"\nlocation = \"cloud\"\n\
         tier = \"standard\"\ncontext_window = 200000\n",
    );
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    send(&mut connection, &id, NESTED, true).await;
    after_notice(&state, &id).await;
    idle(&state, &id).await;
    for (turns, text) in [(4, "one more"), (5, "and another")] {
        send(&mut connection, &id, text, false).await;
        after_turns(&state, &id, turns).await;
        idle(&state, &id).await;
    }

    call(
        &mut connection,
        "session.control",
        json!({"session_id": id, "action": "compact"}),
    )
    .await
    .unwrap();
    send(&mut connection, &id, "go on", false).await;
    after_turns(&state, &id, 6).await;

    let bodies = bodies.lock().unwrap();
    assert!(
        contents(bodies.last().unwrap())
            .iter()
            .any(|text| text.contains(NESTED_OPEN))
    );
}

#[tokio::test]
async fn a_resumed_session_is_given_its_open_requests_word_for_word() {
    let (url, bodies) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    send(&mut connection, &id, NESTED, true).await;
    after_notice(&state, &id).await;
    idle(&state, &id).await;
    drop(connection);
    drop(state);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let state = fake_daemon(home.path(), &url);
    assert_eq!(state.resume_sessions(), 1);
    let mut connection = user(&state).await;
    let before = bodies.lock().unwrap().len();
    send(&mut connection, &id, "go on", false).await;
    for _ in 0..600 {
        if bodies.lock().unwrap().len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let bodies = bodies.lock().unwrap();
    assert!(
        contents(&bodies[before])
            .iter()
            .any(|text| text.contains(NESTED_OPEN))
    );
}

#[tokio::test]
async fn a_question_to_the_user_ends_a_turn_over_open_requests() {
    let (url, _) = model_calling(vec![(
        "ask_user",
        json!({"questions": [{"question": "Which?", "recommended": "a"}]}),
    )])
    .await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    let mut events = state.session(&id).unwrap().subscribe();

    send(&mut connection, &id, "- a\n- b", true).await;
    let request = asked(&mut events, |event| match event {
        SessionEvent::QuestionsAsked { request_id, .. } => Some(*request_id),
        _ => None,
    })
    .await;
    call(
        &mut connection,
        "session.answer",
        json!({"session_id": id, "request_id": request, "answers": ["a"]}),
    )
    .await
    .unwrap();

    assert_eq!(started(&idle(&state, &id).await), 1);
    assert_eq!(states(&items(&mut connection, &id).await), ["new", "new"]);
}

#[tokio::test]
async fn a_declined_call_ends_a_turn_over_open_requests() {
    let (url, _) = model_calling(vec![(
        "write_file",
        json!({"path": "a.txt", "content": "x"}),
    )])
    .await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    call(
        &mut connection,
        "session.control",
        json!({"session_id": id, "action": "set_permission_mode", "permission_mode": "ask"}),
    )
    .await
    .unwrap();
    let mut events = state.session(&id).unwrap().subscribe();

    send(&mut connection, &id, "- a\n- b", true).await;
    let request = asked(&mut events, |event| match event {
        SessionEvent::PermissionRequested { request_id, .. } => Some(*request_id),
        _ => None,
    })
    .await;
    call(
        &mut connection,
        "session.respond",
        json!({"session_id": id, "request_id": request, "decision": "deny"}),
    )
    .await
    .unwrap();

    assert_eq!(started(&idle(&state, &id).await), 1);
    assert_eq!(states(&items(&mut connection, &id).await), ["new", "new"]);
}

/// A process as an agent's command is: it carries the spawn mark.
fn agents_process() -> std::process::Child {
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        ("ping", &["-n", "30", "127.0.0.1"])
    } else {
        ("sleep", &["30"])
    };
    std::process::Command::new(program)
        .args(args)
        .env(imperium_tools::SPAWNED_MARK, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

#[tokio::test]
async fn an_agents_process_neither_records_reads_nor_changes_requests() {
    let (url, _) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    let mut agent = agents_process();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let now = imperium_api::time::unix_ms() / 1000;
    let mut command = Connection::new(Arc::clone(&state)).with_peer(Some((agent.id(), now)));
    greet(&mut command).await;

    send(&mut command, &id, "- a\n- b", true).await;
    after_turns(&state, &id, 1).await;
    let recorded = items(&mut connection, &id).await;
    let read = call(&mut command, "session.requests", json!({"session_id": id})).await;
    let changed = call(
        &mut command,
        "session.request_update",
        json!({"session_id": id, "action": "add", "words": "x"}),
    )
    .await;
    let _ = agent.kill();
    let _ = agent.wait();

    assert!(recorded.is_empty(), "{recorded:?}");
    assert!(read.is_err(), "{read:?}");
    assert!(changed.is_err(), "{changed:?}");
}

#[tokio::test]
async fn an_unattended_session_is_not_held_over_requests() {
    let (url, bodies) = model(Vec::new()).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let options = SessionOptions {
        unattended: true,
        ..SessionOptions::default()
    };
    let (session, _) = state
        .create_session_with(&folder.path().display().to_string(), None, options)
        .unwrap();
    let id = session.id().to_string();

    send(&mut connection, &id, "- a\n- b", true).await;

    assert_eq!(started(&idle(&state, &id).await), 1);
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    assert!(!offered(&bodies[0]));
}

#[tokio::test]
async fn a_subagent_is_not_offered_the_request_tool() {
    let (url, bodies) = model_calling(vec![("spawn_agent", json!({"brief": "look around"}))]).await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = fake_daemon(home.path(), &url);
    let mut connection = user(&state).await;
    let id = create(&state, folder.path());
    let of_subagent = |body: &Value| {
        let text = contents(body).join("\n");
        text.contains("look around") && !text.contains("- add a flag")
    };

    send(&mut connection, &id, "- add a flag\n- write a test", true).await;
    for _ in 0..600 {
        if bodies.lock().unwrap().iter().any(of_subagent) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let bodies = bodies.lock().unwrap();
    assert!(offered(&bodies[0]), "the root is offered it");
    let body = bodies
        .iter()
        .find(|body| of_subagent(body))
        .expect("the subagent calls the model");
    assert!(!offered(body));
}
