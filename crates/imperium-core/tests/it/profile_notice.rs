//! A new session that starts in chat although `harness.select` names a Ratio harness says so once,
//! and says how to get the choice back (#797). Nothing is said when nothing was replaced or when
//! the user named the mode or the harness.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

/// A model that reads each request and answers `done`.
async fn model() -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|axum::Json(_): axum::Json<Value>| async move {
            let chunk = json!({"choices": [{"delta": {"content": "done"}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }),
    );
    crate::common::http::serve_chat(app).await
}

/// A daemon with the user's own `harness.select`, and an agent file `reader` that names no harness.
fn daemon(home: &Path, url: &str, ratio: bool, select: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [ratio]\nenabled = {ratio}\n[harness]\nselect = \"{select}\"\n"
    );
    let paths = imperium_config::Paths::under(home);
    let agents = paths.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("reader.md"),
        "---\nname: reader\ndescription: d\ntools: Read\n---\nRead.\n",
    )
    .unwrap();
    std::fs::create_dir_all(paths.user_config_file().parent().unwrap()).unwrap();
    std::fs::write(paths.user_config_file(), config).unwrap();
    let loaded =
        imperium_config::load(&paths, None, std::iter::empty::<(String, String)>()).unwrap();
    // An in-memory secret store: the real OS keychain blocks on a headless macOS runner.
    let state = DaemonState::with_secrets(
        paths,
        loaded.settings().unwrap(),
        None,
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    state.remember_config(&loaded);
    state
}

/// The user's own connection, as the `imperium` command makes it.
fn connect(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection =
        Connection::new(Arc::clone(state)).with_peer(Some((std::process::id(), 0)));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": imperium_protocol::methods::EVAL_CLIENT, "version": "0"},
         "protocol": imperium_protocol::methods::SESSION_MODE_PROTOCOL}});
    connection.handle_text(&frame.to_string());
    connection
}

async fn rpc(connection: &mut Connection, method: &str, params: Value) -> Value {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let Response { outcome, .. } = match (handled.response, handled.deferred) {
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

async fn create(connection: &mut Connection, params: Value) -> String {
    rpc(connection, "session.create", params).await["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Runs one turn of session `id` (its start notices come before it) and returns the notices in
/// its history that point at `/mode code`.
async fn profile_notices(state: &Arc<DaemonState>, id: &str) -> Vec<String> {
    let session = state.session(id).expect("the session runs");
    crate::common::events::finish_turn(&session, "hello").await;
    let (history, _) = session.subscribe_with_history();
    history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::Notice { message } if message.contains("/mode code") => {
                Some(message.clone())
            }
            _ => None,
        })
        .collect()
}

/// A Ratio profile and a Ratio package: one notice naming the choice, not repeated when the same
/// session is resumed, and `/mode code` starts that choice.
#[tokio::test]
async fn a_replaced_ratio_selection_is_told_once_and_mode_code_starts_it() {
    for (select, harness) in [("consul", "user:consul"), ("std:default", "std:default")] {
        let url = model().await;
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &url, true, select);
        let mut user = connect(&state);
        let id = create(&mut user, json!({})).await;
        let notices = profile_notices(&state, &id).await;
        assert_eq!(notices.len(), 1, "{select}: {notices:?}");
        assert!(notices[0].contains(select), "{notices:?}");

        state.archive(&id).unwrap();
        state.unarchive(&id).unwrap();
        let resumed = profile_notices(&state, &id).await;
        assert_eq!(resumed, notices, "{select}: said again on resume");

        let switched = rpc(
            &mut user,
            "session.control",
            json!({"session_id": id, "action": "set_mode", "mode": "code"}),
        )
        .await;
        assert_eq!(switched["previous_mode"], "chat");
        assert_eq!(switched["harness"]["name"], harness);
    }
}

#[tokio::test]
async fn nothing_is_told_when_nothing_was_replaced_or_the_user_chose() {
    for (select, ratio, params) in [
        ("", true, json!({})),
        ("native", true, json!({})),
        // A profile with no harness of its own runs in chat as it is.
        ("reader", true, json!({})),
        ("consul", true, json!({"mode": "chat"})),
        ("consul", true, json!({"harness": "native"})),
        // `/mode code` could not start it.
        ("consul", false, json!({})),
    ] {
        let url = model().await;
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path(), &url, ratio, select);
        let mut user = connect(&state);
        let id = create(&mut user, params.clone()).await;
        let notices = profile_notices(&state, &id).await;
        assert!(notices.is_empty(), "{select} {params}: {notices:?}");
    }
}
