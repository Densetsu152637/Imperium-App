//! The caller key (protocol 0.109): the connection that created a session may allow that
//! session's permission requests, and only that session's, from any later connection; an
//! agent-run process, a server and every other session's requests stay where they were.

use super::*;
use imperium_config::{Config, Layer, MemorySecrets, Paths};
use imperium_protocol::jsonrpc::Outcome;
use imperium_protocol::session::SessionEvent;

struct Daemon {
    state: Arc<DaemonState>,
    home: tempfile::TempDir,
}

fn daemon(server: bool) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let mut settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    settings.daemon.server = server;
    let state = DaemonState::with_secrets(
        Paths::under(home.path()),
        settings,
        None,
        Arc::new(MemorySecrets::new()),
    );
    Daemon { state, home }
}

fn request(id: i64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

fn handshaken(connection: Connection) -> Connection {
    let mut connection = connection;
    connection.handle_text(&request(
        1,
        Handshake::NAME,
        json!({
            "client": {"name": "test", "version": "0"},
            "protocol": {"major": PROTOCOL_VERSION.major, "minor": PROTOCOL_VERSION.minor}
        }),
    ));
    connection
}

fn outcome(handled: &Handled) -> Result<Value, ErrorObject> {
    match &handled
        .response
        .as_ref()
        .expect("an immediate reply")
        .outcome
    {
        Outcome::Result(result) => Ok(result.clone()),
        Outcome::Error(error) => Err(error.clone()),
    }
}

fn refused(handled: &Handled) -> String {
    match outcome(handled) {
        Err(error) if error.code == codes::FORBIDDEN => error.message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Creates a session over `creator`, asking for its caller key.
fn create(creator: &mut Connection, folder: &std::path::Path) -> Value {
    outcome(&creator.handle_text(&request(
        2,
        SessionCreate::NAME,
        json!({"project_dir": folder, "caller_key": true}),
    )))
    .expect("the session is created")
}

/// Records a permission request in session `id`, as its agent would raise one.
fn ask(connection: &Connection, id: &str, request_id: u64, tool: &str, user_only: bool) {
    connection
        .session(id)
        .unwrap()
        .notify(SessionEvent::PermissionRequested {
            request_id,
            tool: tool.into(),
            summary: format!("{tool} something"),
            suggested_rule: None,
            options: Vec::new(),
            suggested_rules: Vec::new(),
            user_only: user_only.then_some(true),
            worker: None,
            site: None,
        });
}

fn respond(connection: &mut Connection, id: &str, request_id: u64, key: Option<&str>) -> Handled {
    let mut params = json!({"session_id": id, "request_id": request_id, "decision": "allow"});
    if let Some(key) = key {
        params["caller_key"] = json!(key);
    }
    connection.handle_text(&request(3, SessionRespond::NAME, params))
}

/// A process that lives a few seconds; with `marked`, one an agent ran (it carries the spawn
/// mark).
fn process(marked: bool) -> std::process::Child {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("ping");
        command.args(["-n", "8", "127.0.0.1"]);
        command
    } else {
        let mut command = std::process::Command::new("sleep");
        command.arg("7");
        command
    };
    if marked {
        command.env(imperium_tools::SPAWNED_MARK, "1");
    } else {
        command.env_remove(imperium_tools::SPAWNED_MARK);
    }
    let child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    child
}

fn now() -> u64 {
    imperium_api::time::unix_ms() / 1000
}

/// The creator, here the user's own process, is given a key; a later connection over loopback
/// TCP (as the harness's is after it connects again) allows the session's request with it, and
/// without it is refused as before.
#[tokio::test]
async fn the_creator_answers_its_own_sessions_request_from_a_new_connection() {
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut creator =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut creator, folder.path());
    let id = created["session_id"].as_str().unwrap().to_string();
    let key = created["caller_key"]
        .as_str()
        .expect("a caller key")
        .to_string();
    assert_eq!(key.len(), 64);
    ask(&creator, &id, 7, "edit_file", false);

    let mut reconnected = handshaken(Connection::new(Arc::clone(&daemon.state)));
    refused(&respond(&mut reconnected, &id, 7, None));
    assert_eq!(
        outcome(&respond(&mut reconnected, &id, 7, Some(&key))),
        Ok(json!({}))
    );
    let for_session = reconnected.handle_text(&request(
        4,
        SessionRespond::NAME,
        json!({"session_id": id, "request_id": 7, "decision": "allow_for_session",
               "caller_key": key}),
    ));
    assert_eq!(outcome(&for_session), Ok(json!({})));

    // A daemon started again reads the key's digest back from the session's record when it
    // resumes the session, and not before.
    let again = restarted(&daemon);
    assert!(!again.caller_key_matches(&id, &key));
    again.resume_sessions();
    assert!(again.caller_key_matches(&id, &key));
    assert!(!again.caller_key_matches(&id, &"0".repeat(64)));
}

/// A key answers only the session it was given for, and a key nobody was given answers nothing:
/// another MCP client, which holds no key of this session, cannot allow its requests.
#[tokio::test]
async fn a_key_does_not_answer_another_session_or_another_clients_guess() {
    let daemon = daemon(false);
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut creator =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let first = create(&mut creator, one.path());
    let second = create(&mut creator, two.path());
    let first_key = first["caller_key"].as_str().unwrap();
    let second_id = second["session_id"].as_str().unwrap();
    ask(&creator, second_id, 1, "edit_file", false);

    let mut other = handshaken(Connection::new(Arc::clone(&daemon.state)));
    let message = refused(&respond(&mut other, second_id, 1, Some(first_key)));
    assert!(message.contains("not session"), "{message}");
    refused(&respond(&mut other, second_id, 1, Some(&"f".repeat(64))));
    refused(&respond(&mut other, second_id, 1, Some("")));
    // Denying stays open to anyone, key or not.
    let deny = other.handle_text(&request(
        5,
        SessionRespond::NAME,
        json!({"session_id": second_id, "request_id": 1, "decision": "deny"}),
    ));
    assert_eq!(outcome(&deny), Ok(json!({})));
}

/// The requests only the user may answer stay the user's with the key, and a request the session
/// never raised is not allowed blind.
#[tokio::test]
async fn a_key_does_not_answer_a_request_only_the_user_may() {
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut creator =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut creator, folder.path());
    let id = created["session_id"].as_str().unwrap();
    let key = created["caller_key"].as_str().unwrap();
    ask(&creator, id, 1, "write_file", true);
    ask(&creator, id, 2, "mcp_sampling", false);
    let mut harness = handshaken(Connection::new(Arc::clone(&daemon.state)));
    for request_id in [1, 2, 3] {
        refused(&respond(&mut harness, id, request_id, Some(key)));
    }
}

/// Records a permission request for `git status && npm run x` that offers what such a command does,
/// or (`one_time`) this call or no.
fn ask_with_options(connection: &Connection, id: &str, request_id: u64, one_time: bool) {
    use imperium_protocol::session::PermissionOption::{
        Allow, AllowAlways, AllowAndSwitchMode, Deny, DenyWithComment,
    };
    let options = if one_time {
        vec![Allow, Deny]
    } else {
        vec![
            Allow,
            AllowAlways,
            AllowAndSwitchMode,
            Deny,
            DenyWithComment,
        ]
    };
    let patterns: &[&str] = if one_time {
        &[]
    } else {
        &["git status", "npm run"]
    };
    let suggested_rules = patterns
        .iter()
        .map(|pattern| imperium_protocol::permissions::PermissionRule {
            tool: "run_command".into(),
            pattern: (*pattern).into(),
            action: imperium_protocol::permissions::RuleAction::Allow,
        })
        .collect();
    connection
        .session(id)
        .unwrap()
        .notify(SessionEvent::PermissionRequested {
            request_id,
            tool: "run_command".into(),
            summary: "run something".into(),
            suggested_rule: None,
            options,
            suggested_rules,
            user_only: None,
            worker: None,
            site: None,
        });
}

fn answer(connection: &mut Connection, id: &str, request_id: u64, decision: &Value) -> Handled {
    connection.handle_text(&request(
        6,
        SessionRespond::NAME,
        json!({"session_id": id, "request_id": request_id, "decision": decision}),
    ))
}

/// `allow_always` saves the rules the request suggested, and only those, for the user alone; a
/// request asked one time only saves nothing. Nor does a request that no longer waits, as here,
/// where requests are only in the history: `tests/session_move.rs` answers waiting ones.
#[tokio::test]
async fn an_always_answer_saves_only_what_the_request_offered_and_only_for_the_user() {
    use imperium_policy::permissions::Target;
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut user =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut user, folder.path());
    let id = created["session_id"].as_str().unwrap().to_string();
    let key = created["caller_key"].as_str().unwrap().to_string();
    ask_with_options(&user, &id, 1, false);
    ask_with_options(&user, &id, 2, true);
    let session = daemon.state.session(&id).unwrap();
    let allowed = |line: &str| {
        session
            .workspace()
            .permissions()
            .evaluate("run_command", &Target::Command(line.into()))
            == Some(imperium_api::RuleAction::Allow)
    };
    let rule =
        |pattern: &str| json!({"tool": "run_command", "pattern": pattern, "action": "allow"});
    let always = |rules: Vec<Value>| json!({"allow_always": {"rules": rules}});

    // Not the user, with or without the session's key.
    let mut other = handshaken(Connection::new(Arc::clone(&daemon.state)));
    for lasting in [
        always(vec![rule("git status")]),
        json!("allow_and_switch_mode"),
    ] {
        refused(&answer(&mut other, &id, 1, &lasting));
        for connection in [&mut other, &mut user] {
            refused(&connection.handle_text(&request(
                7,
                SessionRespond::NAME,
                json!({"session_id": id, "request_id": 1, "decision": lasting,
                       "caller_key": key}),
            )));
        }
    }
    // Not a rule the request did not suggest, none at all, or one for a one-time request.
    for (request_id, rules) in [
        (1, vec![rule("git status"), rule("curl")]),
        (1, vec![]),
        (2, vec![rule("git status")]),
        (9, vec![rule("git status")]),
    ] {
        let error = outcome(&answer(&mut user, &id, request_id, &always(rules))).unwrap_err();
        assert_eq!(error.code, codes::INVALID_PARAMS, "{error:?}");
    }
    assert!(!allowed("git status") && !allowed("curl x"));

    let both = always(vec![rule("git status"), rule("npm run")]);
    let error = outcome(&answer(&mut user, &id, 1, &both)).unwrap_err();
    assert!(error.message.contains("no longer waits"), "{error:?}");
    assert!(!allowed("git status") && !allowed("npm run x"));
}

/// The mode switch is only for a request that offered it and still waits (here none does).
#[tokio::test]
async fn an_answer_switches_the_mode_only_where_that_was_offered() {
    use imperium_api::PermissionMode;
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut user =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut user, folder.path());
    let id = created["session_id"].as_str().unwrap().to_string();
    let session = daemon.state.session(&id).unwrap();
    session.set_permission_mode(PermissionMode::Default);
    ask_with_options(&user, &id, 1, true);
    ask_with_options(&user, &id, 2, false);
    let switch = json!("allow_and_switch_mode");
    for (request_id, why) in [(1, "does not offer"), (2, "no longer waits")] {
        let error = outcome(&answer(&mut user, &id, request_id, &switch)).unwrap_err();
        assert!(error.message.contains(why), "{error:?}");
        assert_eq!(session.permission_mode(), PermissionMode::Default);
    }
}

/// A bare No narrows, so anyone may give it; a comment speaks to the agent as the user, so only
/// the user (or the session's creator) may.
#[tokio::test]
async fn a_comment_on_a_denial_is_gated_as_allowing_is() {
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut user =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut user, folder.path());
    let id = created["session_id"].as_str().unwrap().to_string();
    ask_with_options(&user, &id, 1, false);
    let mut other = handshaken(Connection::new(Arc::clone(&daemon.state)));
    let comment = json!({"deny": {"comment": "do this instead"}});
    let message = refused(&answer(&mut other, &id, 1, &comment));
    assert!(message.contains("comment"), "{message}");
    assert_eq!(
        outcome(&answer(&mut other, &id, 1, &json!("deny"))),
        Ok(json!({}))
    );
    assert_eq!(outcome(&answer(&mut user, &id, 1, &comment)), Ok(json!({})));
}

/// A process an agent ran gets no key for a session it creates (so an agent cannot start a
/// session, or a harness of its own, and approve its own work), and a key it got hold of answers
/// nothing from it.
#[tokio::test]
async fn a_process_an_agent_ran_gets_no_key_and_cannot_use_one() {
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut agent = process(true);
    let mut marked =
        handshaken(Connection::new(Arc::clone(&daemon.state)).with_peer(Some((agent.id(), now()))));
    let created = create(&mut marked, folder.path());
    assert!(created.get("caller_key").is_none(), "{created}");
    let warning = created["warnings"][0].as_str().unwrap();
    assert!(warning.contains("no caller key"), "{warning}");

    // Over loopback TCP the daemon cannot see the creator, so it gives no key either.
    let mut loopback = handshaken(Connection::new(Arc::clone(&daemon.state)));
    assert!(
        create(&mut loopback, folder.path())
            .get("caller_key")
            .is_none()
    );

    let mut creator =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut creator, folder.path());
    let id = created["session_id"].as_str().unwrap();
    let key = created["caller_key"].as_str().unwrap();
    ask(&creator, id, 1, "edit_file", false);
    let message = refused(&respond(&mut marked, id, 1, Some(key)));
    assert!(message.contains("not one an agent ran"), "{message}");
    let _ = agent.kill();
    let _ = agent.wait();
}

/// On a server nobody is given a key, whoever creates the session, and answering is judged as it
/// was without one.
#[tokio::test]
async fn a_server_gives_no_key() {
    let daemon = daemon(true);
    let folder = tempfile::tempdir().unwrap();
    let mut person = process(false);
    for connection in [
        Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests(),
        Connection::new(Arc::clone(&daemon.state)).with_peer(Some((person.id(), now()))),
    ] {
        let mut connection = handshaken(connection);
        let created = create(&mut connection, folder.path());
        assert!(created.get("caller_key").is_none(), "{created}");
        let warning = created["warnings"][0].as_str().unwrap();
        assert!(warning.contains("server mode"), "{warning}");
    }
    let _ = person.kill();
    let _ = person.wait();
}

/// A daemon over the same data folder as `daemon`, as after a restart.
fn restarted(daemon: &Daemon) -> Arc<DaemonState> {
    end_journals(&daemon.state);
    DaemonState::with_secrets(
        Paths::under(daemon.home.path()),
        Config::from_layers([Layer::defaults()]).settings().unwrap(),
        None,
        Arc::new(MemorySecrets::new()),
    )
}

/// Releases the journals `state`'s sessions hold, as the end of its process would.
fn end_journals(state: &DaemonState) {
    for session in state.sessions() {
        session.release_journal();
    }
}

/// The digest in session `id`'s record (`caller_key_sha256`), if any.
fn recorded_digest(daemon: &Daemon, id: &str) -> Option<String> {
    let path = Paths::under(daemon.home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{id}.meta.json"));
    let text = std::fs::read_to_string(path).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["caller_key_sha256"]
        .as_str()
        .map(str::to_string)
}

/// A daemon started again resumes the session, which rewrites its record from scratch; the
/// key's digest is carried into the new record, so the creator's key still allows the resumed
/// session's request, and still does after one more restart.
#[tokio::test]
async fn the_creators_key_answers_the_session_after_a_daemon_restart() {
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut creator =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut creator, folder.path());
    let id = created["session_id"].as_str().unwrap().to_string();
    let key = created["caller_key"].as_str().unwrap().to_string();
    let digest = recorded_digest(&daemon, &id).expect("the digest is recorded");

    let again = restarted(&daemon);
    assert!(again.resume_sessions() >= 1);
    assert!(again.session(&id).is_some(), "the session is resumed");
    assert_eq!(recorded_digest(&daemon, &id), Some(digest.clone()));
    let mut harness = handshaken(Connection::new(Arc::clone(&again)));
    ask(&harness, &id, 4, "edit_file", false);
    refused(&respond(&mut harness, &id, 4, None));
    assert_eq!(
        outcome(&respond(&mut harness, &id, 4, Some(&key))),
        Ok(json!({}))
    );

    end_journals(&again);
    let third = restarted(&daemon);
    assert!(third.resume_sessions() >= 1);
    assert_eq!(recorded_digest(&daemon, &id), Some(digest));
    assert!(third.caller_key_matches(&id, &key));

    // Deleting the session forgets the digest in memory too.
    assert!(third.holds_caller_key(&id));
    third
        .delete_session(&id, false)
        .expect("the session is deleted");
    assert!(!third.holds_caller_key(&id));
    assert!(!third.caller_key_matches(&id, &key));
}

/// A branch of the session is a session of its own: its record carries no digest, so the
/// parent's key does not allow the branch's requests, before or after a restart.
#[tokio::test]
async fn a_branch_does_not_accept_the_parents_key() {
    let daemon = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut creator =
        handshaken(Connection::new(Arc::clone(&daemon.state)).as_desktop_app_for_tests());
    let created = create(&mut creator, folder.path());
    let id = created["session_id"].as_str().unwrap().to_string();
    let key = created["caller_key"].as_str().unwrap().to_string();
    let branch = daemon
        .state
        .branch(&SessionBranchParams {
            session_id: id.clone(),
            at: None,
            title: None,
            worktree: false,
            environment_id: None,
        })
        .expect("the session is branched")
        .session_id;
    assert_ne!(branch, id);
    assert_eq!(recorded_digest(&daemon, &branch), None);

    let mut harness = handshaken(Connection::new(Arc::clone(&daemon.state)));
    ask(&harness, &branch, 1, "edit_file", false);
    let message = refused(&respond(&mut harness, &branch, 1, Some(&key)));
    assert!(message.contains("not session"), "{message}");
    // The parent keeps its own.
    ask(&harness, &id, 2, "edit_file", false);
    assert_eq!(
        outcome(&respond(&mut harness, &id, 2, Some(&key))),
        Ok(json!({}))
    );

    let again = restarted(&daemon);
    again.resume_sessions();
    assert!(again.caller_key_matches(&id, &key));
    assert!(!again.caller_key_matches(&branch, &key));
}

pub(super) const ENVELOPED_FILE: &str = "release-notes.md";
pub(super) const UNLISTED_FILE: &str = "unlisted.md";
pub(super) const NOTE_CONTENTS: &str = "A synthetic release note.\n";

/// As in the daemon's agent configuration tests, emit one tool call per model request.
pub(super) async fn envelope_model() -> (String, tokio::task::JoinHandle<()>) {
    let router = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
            let done = body["messages"]
                .as_array()
                .expect("the model request has messages")
                .iter()
                .filter(|message| message["role"] == "tool")
                .count();
            let delta = match [ENVELOPED_FILE, UNLISTED_FILE].get(done) {
                Some(path) => json!({"tool_calls": [{
                    "index": 0,
                    "id": format!("write-{done}"),
                    "function": {
                        "name": "write_file",
                        "arguments": json!({"path": path, "content": NOTE_CONTENTS}).to_string()
                    }
                }]}),
                None => json!({"content": "Done."}),
            };
            let chunk = json!({"choices": [{"delta": delta}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, task)
}

pub(super) async fn verify_envelope_turn(connection: &mut Connection, subscription: Subscription) {
    let Subscription {
        session_id,
        mut events,
    } = subscription;
    outcome(&connection.handle_text(&request(
        9,
        SessionSend::NAME,
        json!({"session_id": session_id, "text": "Write the two test notes."}),
    )))
    .expect("the turn starts");

    let mut prompts = Vec::new();
    let mut writes = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match events.recv().await.expect("a session event").event {
                SessionEvent::PermissionRequested {
                    request_id,
                    tool,
                    summary,
                    ..
                } => {
                    prompts.push((tool, summary));
                    outcome(&connection.handle_text(&request(
                        10,
                        SessionRespond::NAME,
                        json!({
                            "session_id": session_id,
                            "request_id": request_id,
                            "decision": "deny"
                        }),
                    )))
                    .expect("the permission request is denied");
                }
                SessionEvent::ToolFinished { tool, ok, .. }
                    if tool.as_deref() == Some("write_file") =>
                {
                    writes.push(ok);
                }
                SessionEvent::TurnCompleted { .. } => break,
                // The bare No to the unlisted write ends the turn there.
                SessionEvent::TurnFailed { message, .. }
                    if prompts.len() == 1 && message.starts_with("You declined a call") =>
                {
                    break;
                }
                SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the scripted turn finishes");

    assert_eq!(writes, [true, false]);
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    let (tool, summary) = &prompts[0];
    assert_eq!(tool, "write_file");
    assert!(summary.contains(UNLISTED_FILE), "{summary}");
}

pub(super) fn envelope_daemon(home: &std::path::Path, url: &str) -> Arc<DaemonState> {
    let paths = Paths::under(home);
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[permissions]\nmode = \"default\""
    );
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

pub(super) fn verify_envelope_journal(home: &std::path::Path, id: &str, envelope_id: &str) {
    let journal = Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{id}.jsonl"));
    let approval = format!("Permission envelope {envelope_id} approved write_file");
    assert!(
        imperium_engine::journal_events(&journal)
            .iter()
            .any(|event| {
                matches!(&event.event, SessionEvent::Notice { message } if message == &approval)
            }),
        "missing approval in the session journal: {approval}"
    );
}

#[tokio::test]
async fn a_permission_envelope_requires_a_trusted_creator_and_stays_with_one_session() {
    let (url, model) = envelope_model().await;
    let home = tempfile::tempdir().unwrap();
    let state = envelope_daemon(home.path(), &url);
    let folder = tempfile::tempdir().unwrap();
    let mut creator = handshaken(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests());
    let mut loopback = handshaken(Connection::new(Arc::clone(&state)));
    let request_with_envelope = request(
        8,
        SessionCreate::NAME,
        json!({
            "project_dir": folder.path(),
            "permission_envelope": {
                "paths": [ENVELOPED_FILE],
                "expires_at_ms": imperium_api::time::unix_ms() + 60_000
            }
        }),
    );
    assert!(refused(&loopback.handle_text(&request_with_envelope)).contains("local socket"));
    let handled = creator.handle_text(&request_with_envelope);
    let created = outcome(&handled).unwrap();
    let id = created["session_id"].as_str().unwrap();
    let envelope_id = created["permission_envelope_id"].as_str().unwrap();
    assert_eq!(envelope_id, format!("{id}:envelope"));

    verify_envelope_turn(&mut creator, handled.subscription.unwrap()).await;
    assert_eq!(
        std::fs::read_to_string(folder.path().join(ENVELOPED_FILE)).unwrap(),
        NOTE_CONTENTS
    );
    assert!(!folder.path().join(UNLISTED_FILE).try_exists().unwrap());
    verify_envelope_journal(home.path(), id, envelope_id);

    let separate = create(&mut creator, folder.path());
    let separate_id = separate["session_id"].as_str().unwrap();
    assert!(
        !state
            .session(separate_id)
            .unwrap()
            .has_permission_envelope()
    );
    let branch = state
        .branch(&SessionBranchParams {
            session_id: id.into(),
            at: None,
            title: None,
            worktree: false,
            environment_id: None,
        })
        .expect("the session is branched");
    assert_ne!(branch.session_id, id);
    assert!(
        !state
            .session(&branch.session_id)
            .unwrap()
            .has_permission_envelope()
    );
    assert!(state.session(id).unwrap().has_permission_envelope());

    // Its tasks may still hold the daemon, so end its hold on the journals as its end would.
    end_journals(&state);
    drop((creator, loopback, state));
    let again = envelope_daemon(home.path(), &url);
    assert!(again.resume_sessions() >= 1);
    assert!(
        !again
            .session(id)
            .expect("the parent resumed")
            .has_permission_envelope()
    );

    model.abort();
    let _ = model.await;
}

/// Letting a model whose refusals were removed decide auto-mode permissions is the user's own yes:
/// not a token holder's (a client over TCP, the MCP bridge), not the session creator's with its
/// key, not the approvals list's, and on a server, where nobody can be told from a person, no
/// one's.
#[tokio::test]
async fn only_the_user_lets_a_model_without_refusals_classify() {
    const TOOL: &str = imperium_engine::FLAGGED_CLASSIFIER_REQUEST;
    let desktop = daemon(false);
    let folder = tempfile::tempdir().unwrap();
    let mut user =
        handshaken(Connection::new(Arc::clone(&desktop.state)).as_desktop_app_for_tests());
    let created = create(&mut user, folder.path());
    let id = created["session_id"].as_str().unwrap();
    let key = created["caller_key"].as_str().unwrap();
    ask(&user, id, 1, TOOL, true);
    let mut other = handshaken(Connection::new(Arc::clone(&desktop.state)));
    refused(&respond(&mut other, id, 1, None));
    refused(&respond(&mut other, id, 1, Some(key)));
    let session = desktop.state.session(id).unwrap();
    desktop.state.bridge_permission(
        &session,
        imperium_protocol::session::ROOT_AGENT,
        1,
        TOOL,
        "let it".into(),
    );
    // The user's first session also asks about the maths tool, where there is a download for it;
    // the classifier's request has no card.
    let cards = desktop.state.approvals().list();
    assert!(
        cards
            .iter()
            .all(|card| card.kind == crate::cas_setup::APPROVAL_KIND),
        "{cards:?}"
    );
    assert_eq!(outcome(&respond(&mut user, id, 1, None)), Ok(json!({})));

    let server = daemon(true);
    let mut client = handshaken(Connection::new(Arc::clone(&server.state)));
    let created = create(&mut client, folder.path());
    let id = created["session_id"].as_str().unwrap();
    ask(&client, id, 1, "write_file", false);
    ask(&client, id, 2, TOOL, true);
    assert_eq!(outcome(&respond(&mut client, id, 1, None)), Ok(json!({})));
    refused(&respond(&mut client, id, 2, None));
}
