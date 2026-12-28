//! `harness.code_mode` changed with `config.set` on a running daemon: sessions made afterwards
//! are offered `run_script` or not, and a missing worker is explained on the setting. One test,
//! because the worker hook and the daemon's launcher are per process.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use imperium_core::{Connection, DaemonState, SessionOptions, code_mode};
use imperium_engine::Session;
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::methods::{
    EnvironmentCodeMode, EnvironmentCreateParams, EnvironmentSessionDefaults,
    EnvironmentUpdateParams,
};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

type Requests = Arc<Mutex<Vec<Value>>>;

/// A model that keeps every request and answers `done`.
async fn serve() -> (String, Requests) {
    let requests = Requests::default();
    let kept = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |axum::Json(body): axum::Json<Value>| {
            let kept = Arc::clone(&kept);
            async move {
                kept.lock().unwrap().push(body);
                let chunk = json!({"choices": [
                    {"index": 0, "delta": {"content": "done"}, "finish_reason": "stop"}
                ]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, requests)
}

/// A daemon whose settings come from its user file, which `config.set` writes and re-reads.
fn daemon(
    home: &Path,
    base_url: &str,
    secrets: &Arc<imperium_config::MemorySecrets>,
) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{base_url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n[ratio]\nenabled = false\n"
    );
    let paths = imperium_config::Paths::under(home);
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    let secrets = Arc::clone(secrets);
    let state = DaemonState::with_secrets(paths, loaded.settings().unwrap(), None, secrets);
    state.remember_config(&loaded);
    state
}

async fn rpc(connection: &mut Connection, method: &str, params: Value) -> Value {
    let request =
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let reply = connection.handle_text(&request);
    let Response { outcome, .. } = match (reply.response, reply.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(60), deferred)
            .await
            .expect("the reply arrives"),
        (None, None) => panic!("no reply to {method}"),
    };
    match outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {}", error.message),
    }
}

async fn set_mode(user: &mut Connection, mode: &str) -> Value {
    let params = json!({"key": "harness.code_mode", "value": mode});
    rpc(user, "config.set", params).await["entry"].clone()
}

/// The setting's description, which carries why `run_script` is unavailable.
async fn described(user: &mut Connection) -> String {
    let listed = rpc(user, "config.describe", json!({})).await;
    listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == "harness.code_mode")
        .expect("the setting is listed")["description"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Makes a session, runs one turn and says whether the model was offered `run_script`.
async fn offered(state: &Arc<DaemonState>, project: &Path, requests: &Requests) -> bool {
    requests.lock().unwrap().clear();
    let made = state
        .create_session_with(&project.to_string_lossy(), None, SessionOptions::default())
        .expect("the session starts");
    turn_offers_scripts(made, requests).await
}

/// [`offered`] for a session a person starts in the environment `id`.
async fn offered_in(state: &Arc<DaemonState>, id: &str, requests: &Requests) -> bool {
    requests.lock().unwrap().clear();
    let made = state
        .create_in_environment(id, None, SessionOptions::default())
        .expect("the session starts");
    turn_offers_scripts(made, requests).await
}

async fn turn_offers_scripts(
    (session, mut events): (
        Arc<Session>,
        tokio::sync::broadcast::Receiver<imperium_protocol::session::AgentEvent>,
    ),
    requests: &Requests,
) -> bool {
    session.send("hello".into()).unwrap();
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => break,
                SessionEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends");
    let sent = requests.lock().unwrap();
    // The turn's own call; one that names the session offers no tools.
    let tools = sent
        .iter()
        .find_map(|request| request["tools"].as_array())
        .expect("tools are offered");
    tools
        .iter()
        .any(|tool| tool["function"]["name"] == "run_script")
}

#[tokio::test]
async fn code_mode_changes_apply_to_new_sessions_and_a_missing_worker_is_explained() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (url, requests) = serve().await;
    let secrets = Arc::new(imperium_config::MemorySecrets::new());
    let state = daemon(home.path(), &url, &secrets);
    let mut user = Connection::new(Arc::clone(&state)).as_desktop_app_for_tests();
    let hello =
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}});
    rpc(&mut user, "system.handshake", hello).await;

    // No worker: the setting says so while off too, since an environment can turn it on.
    let worker = home.path().join("worker");
    code_mode::testing::set_worker(worker.clone());
    set_mode(&mut user, "off").await;
    assert!(described(&mut user).await.contains("is not installed"));
    let entry = set_mode(&mut user, "on").await;
    let shown = entry["description"].as_str().unwrap();
    assert!(shown.contains("is not installed"), "{shown}");
    assert!(described(&mut user).await.contains("is not installed"));

    // An environment that turns code mode on starts its session all the same, and says why.
    set_mode(&mut user, "off").await;
    let environment = state
        .environments()
        .create(EnvironmentCreateParams {
            name: "Scripts".into(),
            folders: vec![project.path().display().to_string()],
            sessions: Some(EnvironmentSessionDefaults {
                code_mode: Some(EnvironmentCodeMode::On),
                ..EnvironmentSessionDefaults::default()
            }),
            ..EnvironmentCreateParams::default()
        })
        .unwrap();
    let (session, _events) = state
        .create_in_environment(&environment.id, None, SessionOptions::default())
        .expect("the session starts without the worker");
    // The session's own task tells its start notices, after the start has returned.
    let (history, mut told) = session.subscribe_with_history();
    let explains = |event: &imperium_protocol::session::AgentEvent| {
        matches!(
            &event.event,
            SessionEvent::Notice { message }
                if message.contains("turns code mode on") && message.contains("is not installed")
        )
    };
    if !history.iter().any(explains) {
        tokio::time::timeout(Duration::from_secs(60), async {
            while !explains(&told.recv().await.unwrap()) {}
        })
        .await
        .expect("the session says why it has no run_script");
    }
    set_mode(&mut user, "on").await;

    // A worker file (never started here: no program runs).
    std::fs::write(&worker, "").unwrap();
    set_mode(&mut user, "off").await;
    assert!(!offered(&state, project.path(), &requests).await);
    set_mode(&mut user, "on").await;
    assert!(!described(&mut user).await.contains("Not available"));
    assert!(offered(&state, project.path(), &requests).await);
    set_mode(&mut user, "off").await;
    assert!(!offered(&state, project.path(), &requests).await);

    // The setting is off: the environment's own `on` offers it to a session a person starts
    // there, `off` does not offer it, and a resumed or unrelated session is not changed.
    assert!(offered_in(&state, &environment.id, &requests).await);
    for (mode, expected) in [
        (EnvironmentCodeMode::Off, false),
        // `auto` is for a model that runs on this machine; `fake:m` is not one.
        (EnvironmentCodeMode::Auto, false),
    ] {
        state
            .environments()
            .update(EnvironmentUpdateParams {
                id: environment.id.clone(),
                sessions: Some(EnvironmentSessionDefaults {
                    code_mode: Some(mode),
                    ..EnvironmentSessionDefaults::default()
                }),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
        assert_eq!(
            offered_in(&state, &environment.id, &requests).await,
            expected,
            "{mode:?}"
        );
    }
    assert!(!offered(&state, project.path(), &requests).await);

    // A session keeps the `code_mode` it took from its environment across a restart, after the
    // environment has been turned off.
    let set_environment = |code_mode| {
        state
            .environments()
            .update(EnvironmentUpdateParams {
                id: environment.id.clone(),
                sessions: Some(EnvironmentSessionDefaults {
                    code_mode: Some(code_mode),
                    ..EnvironmentSessionDefaults::default()
                }),
                ..EnvironmentUpdateParams::default()
            })
            .unwrap();
    };
    set_environment(EnvironmentCodeMode::On);
    requests.lock().unwrap().clear();
    let (session, events) = state
        .create_in_environment(&environment.id, None, SessionOptions::default())
        .expect("the session starts");
    let id = session.id().to_owned();
    assert!(turn_offers_scripts((session, events), &requests).await);
    set_environment(EnvironmentCodeMode::Off);
    // The old daemon's process is gone: its journals are released, as its end would.
    for session in state.sessions() {
        session.release_journal();
    }
    drop(user);
    drop(state);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let restarted = daemon(home.path(), &url, &secrets);
    assert!(restarted.resume_sessions() > 0, "the sessions resume");
    let session = restarted.session(&id).expect("the session is resumed");
    let (_, events) = session.subscribe_with_history();
    requests.lock().unwrap().clear();
    assert!(turn_offers_scripts((session, events), &requests).await);
}
