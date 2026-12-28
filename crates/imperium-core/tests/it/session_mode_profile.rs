//! The user's selected agent profile (`harness.select`) keeps narrowing a session in every mode:
//! the chat default of Home, chat named by the caller, and the chat a custom environment falls
//! back to when code cannot run all keep the profile's tools and instructions.

use crate::common::rpc::reply_message_60 as rpc;

use std::path::Path;
use std::sync::{Arc, Mutex};

use imperium_core::{Connection, DaemonState};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

type Requests = Arc<Mutex<Vec<Value>>>;

const BODY: &str = "PROFILE-BODY-MARKER";

/// A model that records each request and answers `done`.
async fn recording_model(requests: Requests) -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let requests = Arc::clone(&requests);
            async move {
                requests.lock().unwrap().push(body);
                let chunk = json!({"choices": [{"delta": {"content": "done"}}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }),
    );
    crate::common::http::serve_chat(app).await
}

/// Writes the user's agent file `name`, narrowed to `Read`; `harness` is its extra front matter.
fn write_profile(home: &Path, name: &str, harness: &str) {
    let agents = imperium_config::Paths::under(home)
        .config_dir()
        .join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join(format!("{name}.md")),
        format!("---\nname: {name}\ndescription: d\ntools: Read\n{harness}---\n{BODY}\n"),
    )
    .unwrap();
}

fn daemon(home: &Path, url: &str, ratio: bool, select: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [ratio]\nenabled = {ratio}\n[harness]\nselect = \"{select}\"\n"
    );
    let paths = imperium_config::Paths::under(home);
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

/// A project whose own configuration turns Ratio off.
fn project_without_ratio() -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    let folder = project.path().join(".imperium");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.toml"), "[ratio]\nenabled = false\n").unwrap();
    project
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

async fn create(connection: &mut Connection, params: Value) -> String {
    rpc(connection, "session.create", params)
        .await
        .expect("created")["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn mode(connection: &mut Connection, id: &str) -> Value {
    let listed = rpc(connection, "session.list", json!({})).await.unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .expect("the session is listed")["mode"]
        .clone()
}

fn recorded_profile(home: &Path, id: &str) -> Value {
    let path = imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{id}.meta.json"));
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    meta["root_profile"].clone()
}

/// Runs one turn of session `id` and asserts that the model was offered only the profile's tool
/// and was given its instructions. Returns the session's notices.
async fn assert_narrowed(state: &Arc<DaemonState>, id: &str, requests: &Requests) -> Vec<String> {
    requests.lock().unwrap().clear();
    let session = state.session(id).expect("the session runs");
    crate::common::events::finish_turn(&session, "hello").await;
    let sent = requests.lock().unwrap().clone();
    let first = sent.first().expect("the model was called");
    let tools: Vec<&str> = first["tools"]
        .as_array()
        .expect("tools are offered")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert_eq!(tools, ["read_file"], "only the profile's tool is offered");
    let system = first["messages"][0]["content"].to_string();
    assert!(
        system.contains(BODY),
        "the profile's instructions: {system}"
    );
    let (history, _) = session.subscribe_with_history();
    history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::Notice { message } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

/// A project's own configuration that turns Ratio off changes the default mode, not the tools of
/// the user's profile.
#[tokio::test]
async fn a_project_that_turns_ratio_off_keeps_the_selected_profiles_limits() {
    let requests = Requests::default();
    let url = recording_model(Arc::clone(&requests)).await;
    let home = tempfile::tempdir().unwrap();
    write_profile(home.path(), "reader", "");
    let state = daemon(home.path(), &url, true, "reader");
    let project = project_without_ratio();
    let mut user = connect(&state);
    let id = create(
        &mut user,
        json!({"project_dir": project.path().to_string_lossy()}),
    )
    .await;
    assert_eq!(mode(&mut user, &id).await, "chat");
    assert_eq!(recorded_profile(home.path(), &id)["name"], "reader");
    assert_narrowed(&state, &id, &requests).await;
}

/// Home defaults to chat, and chat named by the caller is the same loop: both keep the limits of
/// a native profile and of one that names a Ratio harness.
#[tokio::test]
async fn chat_in_home_keeps_the_selected_profiles_limits() {
    for harness in ["", "harness: ratio:user:consul\n"] {
        for params in [json!({}), json!({"mode": "chat"})] {
            // A model of its own: a session asks for its title once its first turn is over, which
            // would be the first request the next session's turn is judged by.
            let requests = Requests::default();
            let url = recording_model(Arc::clone(&requests)).await;
            let home = tempfile::tempdir().unwrap();
            write_profile(home.path(), "reader", harness);
            let state = daemon(home.path(), &url, true, "reader");
            let mut user = connect(&state);
            let id = create(&mut user, params).await;
            assert_eq!(mode(&mut user, &id).await, "chat");
            assert_eq!(recorded_profile(home.path(), &id)["name"], "reader");
            assert_narrowed(&state, &id, &requests).await;
        }
    }
}

/// When code cannot run (Ratio is off, or the profile's package does not resolve), the chat it
/// falls back to keeps the profile's limits and says why it stands in.
#[tokio::test]
async fn the_fallback_from_code_to_chat_keeps_the_limits_and_says_so() {
    for (harness, ratio, why) in [
        ("harness: ratio:user:consul\n", false, "ratio.enabled"),
        (
            "harness: ratio:user:no_such_harness\n",
            true,
            "no_such_harness",
        ),
    ] {
        let requests = Requests::default();
        let url = recording_model(Arc::clone(&requests)).await;
        let home = tempfile::tempdir().unwrap();
        write_profile(home.path(), "reader", harness);
        let state = daemon(home.path(), &url, ratio, "reader");
        let project = tempfile::tempdir().unwrap();
        let mut user = connect(&state);
        let id = create(
            &mut user,
            json!({"project_dir": project.path().to_string_lossy()}),
        )
        .await;
        assert_eq!(mode(&mut user, &id).await, "chat");
        assert_eq!(recorded_profile(home.path(), &id)["name"], "reader");
        let notices = assert_narrowed(&state, &id, &requests).await;
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains(why) && notice.contains("the profile reader")),
            "{notices:?}"
        );
    }
}

/// A headless run in a custom environment, whose default is code, keeps the limits of the profile
/// code mode would have used when it runs in chat instead.
#[tokio::test]
async fn a_headless_runs_fallback_to_chat_keeps_the_selected_profiles_limits() {
    for harness in ["", "harness: ratio:user:no_such_harness\n"] {
        let requests = Requests::default();
        let url = recording_model(Arc::clone(&requests)).await;
        let home = tempfile::tempdir().unwrap();
        write_profile(home.path(), "reader", harness);
        let state = daemon(home.path(), &url, true, "reader");
        // The native profile meets Ratio turned off; the other a package that does not resolve.
        let project = if harness.is_empty() {
            project_without_ratio()
        } else {
            tempfile::tempdir().unwrap()
        };
        let mut user = connect(&state);
        let environment = rpc(
            &mut user,
            "environments.create",
            json!({"name": "Repo", "folders": [project.path().display().to_string()]}),
        )
        .await
        .unwrap();
        let created = rpc(
            &mut user,
            "session.eval_create",
            json!({"environment_id": environment["id"], "options":
                {"model": {"base_url": url, "model_id": "m"}, "sandbox": "none"}}),
        )
        .await
        .expect("the run starts");
        let id = created["session_id"].as_str().unwrap();
        assert_narrowed(&state, id, &requests).await;
    }
}
