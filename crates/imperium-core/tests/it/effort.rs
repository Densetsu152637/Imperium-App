//! Reasoning effort: sessions start at `models.effort`, `session.control` `set_effort` changes
//! it (refusing unknown levels), lists and model rows say whether the model can reason, and a
//! session resumed after a restart keeps the effort it was set to.

use crate::common::rpc::error_code;
use crate::common::rpc::response_20 as call;
use crate::common::rpc::result;

use std::sync::Arc;
use std::time::Duration;

use imperium_api::Effort;
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::codes;
use imperium_protocol::methods::{SessionControlResult, SessionMode};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

fn daemon(home: &std::path::Path) -> Arc<DaemonState> {
    // Nothing listens on this endpoint; no model call is made.
    let config = r#"
[models]
default = "a:o3"
effort = "high"

[endpoints.a]
base_url = "http://127.0.0.1:9/v1"

[[models.catalog]]
id = "plain"
spec = "a:gpt-4o"
location = "cloud"
tier = "standard"

[[models.catalog]]
id = "tagged"
spec = "a:house-model"
location = "cloud"
tier = "standard"
tags = ["thinking"]

[workflow]
enabled = false
"#;
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

#[tokio::test]
async fn set_effort_changes_the_session_and_survives_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let session_id = session.id().to_string();
    // New sessions start at `models.effort`.
    assert_eq!(session.effort(), Effort::High);

    let mut connection = Connection::new(Arc::clone(&state));
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 9}});
    result(call(&mut connection, 1, "system.handshake", handshake).await);

    let listed = result(call(&mut connection, 2, "session.list", json!({})).await);
    assert_eq!(listed["sessions"][0]["effort"], "high");
    assert_eq!(listed["sessions"][0]["reasoning"], true);

    let control = |id: &str, action: &str, extra: Value| {
        let mut params = json!({"session_id": id, "action": action});
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        params
    };
    let set: SessionControlResult = serde_json::from_value(result(
        call(
            &mut connection,
            3,
            "session.control",
            control(&session_id, "set_effort", json!({"effort": "max"})),
        )
        .await,
    ))
    .unwrap();
    assert_eq!(set.effort.as_deref(), Some("max"));
    assert_eq!(set.reasoning, Some(true));
    assert_eq!(session.effort(), Effort::Max);

    // Unknown or missing levels are refused, and nothing changes.
    for (id, extra) in [(4, json!({"effort": "extreme"})), (5, json!({}))] {
        let refused = call(
            &mut connection,
            id,
            "session.control",
            control(&session_id, "set_effort", extra),
        )
        .await;
        assert_eq!(error_code(refused), codes::INVALID_PARAMS);
    }
    assert_eq!(session.effort(), Effort::Max);

    // Switching to a model that cannot reason says so; the effort stays for later.
    let switched: SessionControlResult = serde_json::from_value(result(
        call(
            &mut connection,
            6,
            "session.control",
            control(&session_id, "set_model", json!({"model": "plain"})),
        )
        .await,
    ))
    .unwrap();
    assert_eq!(switched.reasoning, Some(false));
    let listed = result(call(&mut connection, 7, "session.list", json!({})).await);
    assert_eq!(listed["sessions"][0]["effort"], "max");
    assert_eq!(listed["sessions"][0]["reasoning"], false);

    // After a restart, the session keeps the effort it was set to.
    drop(connection);
    drop(session);
    drop(state);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let restarted = daemon(home.path());
    assert_eq!(restarted.resume_sessions(), 1);
    assert_eq!(
        restarted.session(&session_id).unwrap().effort(),
        Effort::Max
    );
}

#[tokio::test]
async fn model_rows_say_which_models_can_reason() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path());
    let table = state.model_table();
    let reasoning = |id: &str| {
        table
            .models
            .iter()
            .find(|row| row.id == id)
            .unwrap()
            .reasoning
    };
    assert!(!reasoning("plain"));
    assert!(reasoning("tagged"));
    assert!(state.model_reasons("a:o3"));
    assert!(state.model_reasons("tagged"));
    assert!(!state.model_reasons("plain"));
}

/// A configured server on this machine whose chat template knows no `medium`: its base URL and
/// the requests it was sent.
async fn server_without_medium() -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
    let bodies: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let kept = Arc::clone(&bodies);
    let template = "{%- if reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}{{- raise_exception('no') -}}{%- endif -%}";
    let app = axum::Router::new()
        .route(
            "/props",
            axum::routing::get(move || async move {
                axum::Json(json!({ "chat_template": template }))
            }),
        )
        .route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                kept.lock().unwrap().push(body);
                async {
                    let reply = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n";
                    ([("content-type", "text/event-stream")], reply)
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (base_url, bodies)
}

/// A daemon whose sessions start at medium effort on the server at `base_url`.
fn daemon_on(home: &std::path::Path, base_url: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"a:o3\"\neffort = \"medium\"\n[endpoints.a]\nbase_url = \"{base_url}\"\n[workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = true\n"
    );
    // An in-memory secret store: a Ratio session keeps keys, and the real OS keychain blocks on a
    // headless macOS runner.
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    crate::common::config::configured_daemon(home, &config, secrets)
}

/// A session in `mode`, which is asserted: without one the default is chat outside an environment.
fn session_in(
    state: &Arc<DaemonState>,
    project: &std::path::Path,
    mode: SessionMode,
) -> Arc<imperium_engine::Session> {
    let options = imperium_core::SessionOptions {
        mode: Some(mode),
        ..imperium_core::SessionOptions::default()
    };
    let (session, _) = state
        .create_session_with(&project.display().to_string(), None, options)
        .unwrap();
    assert_eq!(state.summary(&session).mode, Some(mode));
    session
}

/// The efforts the requests carried, one for each that named one.
fn efforts(bodies: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
    let bodies = bodies.lock().unwrap();
    bodies
        .iter()
        .filter_map(|body| body.get("reasoning_effort").cloned())
        .collect()
}

/// A program that asks for the effort itself.
const ASKS_MEDIUM: &str = r#"meta { name: "asks", version: "0.1.0", description: "One call at medium effort" }

const ASKED_MODEL: ModelRef = "princeps"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: ASKED_MODEL, effort: medium }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  { text: said, status: ReplyStatus.done }
}
"#;

/// A Ratio harness's call records the level its model was sent, as the native loop's does.
#[tokio::test]
async fn a_ratio_harness_shows_the_effort_its_model_was_really_sent() {
    let (base_url, bodies) = server_without_medium().await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_on(home.path(), &base_url);
    let folder = imperium_config::Paths::under(home.path())
        .config_dir()
        .join("harnesses/asks");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("main.ratio"), ASKS_MEDIUM).unwrap();
    let project = tempfile::tempdir().unwrap();
    let (session, _) = state
        .create_session_with(
            &project.path().display().to_string(),
            None,
            imperium_core::SessionOptions {
                harness: Some("user:asks".into()),
                ..imperium_core::SessionOptions::default()
            },
        )
        .unwrap();
    assert_eq!(state.effort_sent(&session), None, "nothing is known yet");
    let mut told = state.announcements();
    run_turn(&session).await;
    assert_eq!(efforts(&bodies), [json!("high")]);
    assert_eq!(state.effort_sent(&session).as_deref(), Some("high"));
    told_high(&mut told, "a:o3").await;
}

/// The default harness of a code session asks for no effort itself, so its calls have the
/// session's, on a configured server too, and the level sent is recorded.
#[tokio::test]
async fn the_default_harness_sends_a_configured_server_the_sessions_effort() {
    let (base_url, bodies) = server_without_medium().await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_on(home.path(), &base_url);
    let project = tempfile::tempdir().unwrap();
    let session = session_in(&state, project.path(), SessionMode::Code);
    let harness = state.summary(&session).harness.expect("a harness runs");
    assert_eq!(harness.name, "std:default");
    let mut told = state.announcements();
    run_turn(&session).await;
    // One request of the turn: the session's title and other side calls name no effort.
    assert_eq!(efforts(&bodies), [json!("high")]);
    assert_eq!(state.effort_sent(&session).as_deref(), Some("high"));
    told_high(&mut told, "a:o3").await;

    session.set_effort(Effort::Low);
    run_turn(&session).await;
    assert_eq!(efforts(&bodies), [json!("high"), json!("low")]);
    assert_eq!(state.effort_sent(&session), None);
}

/// The native loop, which a chat session runs: the clients are told which level the model is sent as soon as
/// a call has shown it, after a switch of model too.
#[tokio::test]
async fn a_configured_local_server_shows_the_effort_it_was_really_sent() {
    let (base_url, bodies) = server_without_medium().await;
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon_on(home.path(), &base_url);
    let session = session_in(&state, project.path(), SessionMode::Chat);
    assert_eq!(state.effort_sent(&session), None, "nothing is known yet");

    let mut told = state.announcements();
    run_turn(&session).await;
    let sent = efforts(&bodies);
    assert!(sent.contains(&json!("high")), "{sent:?}");
    assert_eq!(state.effort_sent(&session).as_deref(), Some("high"));
    told_high(&mut told, "a:o3").await;

    // A switch to a model not called yet tells the clients that nothing is known of it, so its
    // first call tells them again, though it is sent the same level as the model before.
    let mut connection = Connection::new(Arc::clone(&state));
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 9}});
    result(call(&mut connection, 1, "system.handshake", handshake).await);
    let switch = json!({"session_id": session.id(), "action": "set_model", "model": "a:o4-mini"});
    let switched = result(call(&mut connection, 2, "session.control", switch).await);
    assert_eq!(switched["model"], "a:o4-mini");
    assert_eq!(switched.get("effort_sent"), None);
    let mut told = state.announcements();
    run_turn(&session).await;
    told_high(&mut told, "a:o4-mini").await;

    // Another level it knows goes as it is.
    session.set_effort(Effort::Low);
    assert_eq!(state.effort_sent(&session), None);
}

/// Sends a message and waits for its turn to end.
async fn run_turn(session: &imperium_engine::Session) {
    let mut events = session.subscribe();
    session.send("hello".into()).unwrap();
    let ended = async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => return,
                SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), ended)
        .await
        .expect("the turn ends within 60 s");
}

/// Waits until the clients are told that the session's model is `model`, sent `high`.
async fn told_high(
    told: &mut tokio::sync::broadcast::Receiver<imperium_protocol::jsonrpc::Notification>,
    model: &str,
) {
    let updated = async {
        loop {
            let notice = serde_json::to_value(told.recv().await.unwrap()).unwrap();
            let summary = &notice["params"];
            if notice["method"] == "session.updated"
                && summary["model"] == model
                && summary["effort_sent"] == "high"
            {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), updated)
        .await
        .expect("the clients are told");
}
