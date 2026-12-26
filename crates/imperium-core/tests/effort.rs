//! Reasoning effort: sessions start at `models.effort`, `session.control` `set_effort` changes
//! it (refusing unknown levels), lists and model rows say whether the model can reason, and a
//! session resumed after a restart keeps the effort it was set to.

mod common;

use common::rpc::error_code;
use common::rpc::response_20 as call;
use common::rpc::result;

use std::sync::Arc;
use std::time::Duration;

use imperium_api::Effort;
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::codes;
use imperium_protocol::methods::SessionControlResult;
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
    let settings = common::config::settings(config);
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

/// A configured server on this machine whose chat template knows no `medium`, called by the
/// native loop (the one that records the level, so Ratio is off): the clients are told which
/// level its model is sent as soon as a call has shown it, after a switch of model too.
#[tokio::test]
async fn a_configured_local_server_shows_the_effort_it_was_really_sent() {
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
    let config = format!(
        "[models]\ndefault = \"a:o3\"\neffort = \"medium\"\n[endpoints.a]\nbase_url = \"{base_url}\"\n[workflow]\nenabled = false\n[ratio]\nenabled = false\n"
    );
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let settings = common::config::settings(&config);
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, _) = state
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    assert_eq!(state.effort_sent(&session), None, "nothing is known yet");

    let mut told = state.announcements();
    run_turn(&session).await;
    let sent: Vec<_> = {
        let bodies = bodies.lock().unwrap();
        bodies
            .iter()
            .map(|it| it["reasoning_effort"].clone())
            .collect()
    };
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
                SessionEvent::TurnFailed { message } => panic!("the turn failed: {message}"),
                _ => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), ended)
        .await
        .expect("the turn ends within 20 s");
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
