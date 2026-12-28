//! Roadmap node MODE through the daemon: every session has a mode, chat (the native loop) or
//! code (a Ratio harness). The default is the environment's (chat in Home, code elsewhere when
//! Ratio is on), `session.create` `mode` and `session.control` `set_mode` name one, and a mode
//! and a harness named together must agree.

use crate::common::rpc::reply_message_60 as rpc;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use serde_json::{Value, json};

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    daemon_with_secrets(home, extra, Arc::new(imperium_config::MemorySecrets::new()))
}

fn daemon_with_secrets(
    home: &Path,
    extra: &str,
    secrets: Arc<dyn imperium_config::SecretStore>,
) -> Arc<DaemonState> {
    daemon_at(home, extra, "http://127.0.0.1:9/v1", secrets)
}

fn daemon_at(
    home: &Path,
    extra: &str,
    base_url: &str,
    secrets: Arc<dyn imperium_config::SecretStore>,
) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{base_url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    crate::common::config::configured_daemon(home, &config, secrets)
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 115}}});
    connection.handle_text(&frame.to_string());
    connection
}

async fn summary(connection: &mut Connection, id: &str) -> Value {
    let listed = rpc(connection, "session.list", json!({})).await.unwrap();
    listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == id)
        .cloned()
        .expect("the session is listed")
}

const RATIO_ON: &str = "[ratio]\nenabled = true";

/// Ratio is on unless the user turns it off.
const RATIO_OFF: &str = "[ratio]\nenabled = false\n";

async fn create(
    connection: &mut Connection,
    project: &Path,
    extra: Value,
) -> Result<String, String> {
    let mut params = json!({"project_dir": project.to_string_lossy()});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    rpc(connection, "session.create", params)
        .await
        .map(|created| created["session_id"].as_str().unwrap().to_owned())
}

async fn create_home(connection: &mut Connection, extra: Value) -> String {
    rpc(connection, "session.create", extra)
        .await
        .expect("created in Home")["session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn home_defaults_to_chat_even_with_ratio_on_and_a_selected_harness() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(
        home.path(),
        "[ratio]\nenabled = true\n[harness]\nselect = \"consul\"",
    );
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "chat");
    assert_eq!(shown["harness"]["name"], "native");
}

#[tokio::test]
async fn a_custom_environment_defaults_to_code_when_ratio_is_on() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let id = create(&mut user, project.path(), json!({})).await.unwrap();
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "code");
    assert_eq!(shown["harness"]["name"], "std:default");
}

#[tokio::test]
async fn a_custom_environment_code_mode_runs_the_selected_harness() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(
        home.path(),
        "[ratio]\nenabled = true\n[harness]\nselect = \"consul\"",
    );
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let id = create(&mut user, project.path(), json!({})).await.unwrap();
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "code");
    assert_eq!(shown["harness"]["name"], "user:consul");
}

#[tokio::test]
async fn a_custom_environment_stays_in_chat_while_ratio_is_off() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_OFF);
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let id = create(&mut user, project.path(), json!({})).await.unwrap();
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "chat");
    assert_eq!(shown["harness"]["name"], "native");
}

#[tokio::test]
async fn a_named_mode_overrides_the_environment_default() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let project = tempfile::tempdir().unwrap();
    let mut user = connect(&state);
    let chat = create(&mut user, project.path(), json!({"mode": "chat"}))
        .await
        .unwrap();
    assert_eq!(summary(&mut user, &chat).await["mode"], "chat");
    let work = create_home(&mut user, json!({"mode": "code"})).await;
    let shown = summary(&mut user, &work).await;
    assert_eq!(shown["mode"], "code");
    assert_eq!(shown["harness"]["name"], "std:default");
}

#[tokio::test]
async fn code_mode_asked_for_by_name_is_refused_while_ratio_is_off() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_OFF);
    let mut user = connect(&state);
    let refused = rpc(&mut user, "session.create", json!({"mode": "code"}))
        .await
        .expect_err("refused");
    assert!(refused.contains("ratio.enabled"), "{refused}");
}

#[tokio::test]
async fn a_mode_and_a_harness_that_disagree_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut user = connect(&state);
    let refused = rpc(
        &mut user,
        "session.create",
        json!({"mode": "chat", "harness": "consul"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("code mode"), "{refused}");
    let agreed = create_home(&mut user, json!({"mode": "code", "harness": "consul"})).await;
    assert_eq!(summary(&mut user, &agreed).await["mode"], "code");
}

#[tokio::test]
async fn set_mode_switches_between_chat_and_code_and_reports_both() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    assert_eq!(summary(&mut user, &id).await["mode"], "chat");

    let work = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .expect("switched");
    assert_eq!(work["mode"], "code");
    assert_eq!(work["previous_mode"], "chat");
    assert_eq!(work["harness"]["name"], "std:default");
    let shown = summary(&mut user, &id).await;
    assert_eq!(shown["mode"], "code");

    // Already in code: nothing changes.
    let again = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .unwrap();
    assert_eq!(again["previous_mode"], "code");

    let chat = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "chat"}),
    )
    .await
    .unwrap();
    assert_eq!(chat["mode"], "chat");
    assert_eq!(chat["previous_mode"], "code");
    assert_eq!(summary(&mut user, &id).await["harness"]["name"], "native");

    let missing = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode"}),
    )
    .await
    .expect_err("needs mode");
    assert!(missing.contains("needs mode"), "{missing}");
}

#[tokio::test]
async fn set_mode_code_is_refused_while_ratio_is_off() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_OFF);
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    let refused = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .expect_err("refused");
    assert!(refused.contains("code mode"), "{refused}");
    assert!(refused.contains("ratio.enabled"), "{refused}");
    assert_eq!(summary(&mut user, &id).await["mode"], "chat");
}

#[tokio::test]
async fn a_set_harness_switch_changes_the_mode_it_reports() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    let switched = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_harness", "harness": "consul"}),
    )
    .await
    .unwrap();
    assert_eq!(switched["mode"], "code");
    assert_eq!(switched["previous_mode"], "chat");
}

/// A restart resumes each session in the mode it was last in, whatever the environment's
/// default is now.
#[tokio::test]
async fn a_resumed_session_keeps_the_mode_it_recorded() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (work, chat) = {
        let state = daemon(home.path(), RATIO_ON);
        let mut user = connect(&state);
        // Started in code (the custom environment's default), and switched to chat.
        let work = create(&mut user, project.path(), json!({})).await.unwrap();
        let chat = create(&mut user, project.path(), json!({})).await.unwrap();
        rpc(
            &mut user,
            "session.control",
            json!({"session_id": chat, "action": "set_mode", "mode": "chat"}),
        )
        .await
        .unwrap();
        (work, chat)
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    for id in [&work, &chat] {
        touch_journal(home.path(), id);
    }
    let restarted = daemon(home.path(), RATIO_ON);
    assert_eq!(restarted.resume_sessions(), 2);
    let mut user = connect(&restarted);
    assert_eq!(summary(&mut user, &work).await["mode"], "code");
    assert_eq!(summary(&mut user, &chat).await["mode"], "chat");
}

/// A session that pinned another hash of its harness (an older Imperium's `std` packages) is not
/// resumed on the new one: it runs the native loop until a harness is selected again.
#[tokio::test]
async fn a_session_that_pinned_another_harness_hash_resumes_native() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let work = {
        let state = daemon(home.path(), RATIO_ON);
        let mut user = connect(&state);
        create(&mut user, project.path(), json!({})).await.unwrap()
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    touch_journal(home.path(), &work);
    let meta = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{work}.meta.json"));
    let mut record: Value = serde_json::from_str(&std::fs::read_to_string(&meta).unwrap()).unwrap();
    assert!(record["harness"]["hash"].is_string(), "{record}");
    record["harness"]["hash"] = json!("0".repeat(64));
    std::fs::write(&meta, record.to_string()).unwrap();
    let restarted = daemon(home.path(), RATIO_ON);
    assert_eq!(restarted.resume_sessions(), 1);
    let mut user = connect(&restarted);
    let shown = summary(&mut user, &work).await;
    assert_eq!(shown["harness"]["name"], "native", "{shown}");
    assert_eq!(shown["mode"], "chat", "{shown}");
}

fn touch_journal(home: &Path, id: &str) {
    let path = imperium_config::Paths::under(home)
        .data_dir()
        .join("sessions")
        .join(format!("{id}.jsonl"));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
}

/// A model that answers after `delay`, so a turn is running for a while.
async fn slow_model(delay: Duration) -> String {
    crate::common::http::serve_completions(move || async move {
            tokio::time::sleep(delay).await;
            (
                [("content-type", "text/event-stream")],
                concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"}}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":2}}\n\n",
                    "data: [DONE]\n\n",
                ),
            )
        }).await
}

#[tokio::test]
async fn set_mode_is_refused_while_a_turn_is_running() {
    let home = tempfile::tempdir().unwrap();
    let url = slow_model(Duration::from_secs(3)).await;
    let state = daemon_at(
        home.path(),
        RATIO_ON,
        &url,
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    let mut user = connect(&state);
    let id = create_home(&mut user, json!({})).await;
    rpc(
        &mut user,
        "session.send",
        json!({"session_id": id, "text": "hello"}),
    )
    .await
    .expect("the turn starts");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let refused = rpc(
        &mut user,
        "session.control",
        json!({"session_id": id, "action": "set_mode", "mode": "code"}),
    )
    .await
    .expect_err("busy");
    assert!(refused.contains("a turn is running"), "{refused}");
    assert_eq!(summary(&mut user, &id).await["mode"], "chat");
}

fn connect_cli(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection =
        Connection::new(Arc::clone(state)).with_peer(Some((std::process::id(), 0)));
    let frame = json!({"jsonrpc": "2.0", "id": 1, "method": "system.handshake", "params":
        {"client": {"name": imperium_protocol::methods::EVAL_CLIENT, "version": "0"},
         "protocol": {"major": 0, "minor": 115}}});
    connection.handle_text(&frame.to_string());
    connection
}

fn eval_options(extra: Value) -> Value {
    let mut options = json!({"model": {"base_url": "http://127.0.0.1:9/v1", "model_id": "m"},
        "sandbox": "none"});
    for (key, value) in extra.as_object().unwrap() {
        options[key] = value.clone();
    }
    options
}

/// A headless run that sends no environment is a Home run: chat, so a code harness that cannot
/// resolve is never reached. In a custom environment the default is code, which falls back to
/// chat when it cannot run (the unnamed default) and is refused when `--mode code` named it.
/// (An evaluation session is not listed and carries no harness record, so the mode it ran in
/// shows only as these outcomes; `default_mode` itself is pinned in `state::harness`.)
#[tokio::test]
async fn a_headless_run_defaults_to_chat_in_home_and_code_in_a_custom_environment() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    // `harness.select` names a harness that does not exist: code cannot run.
    let state = daemon(
        home.path(),
        "[ratio]\nenabled = true\n[harness]\nselect = \"user:no-such-harness\"",
    );
    let mut cli = connect_cli(&state);
    let environment = rpc(
        &mut cli,
        "environments.create",
        json!({"name": "Repo", "folders": [project.path().display().to_string()]}),
    )
    .await
    .unwrap();
    let custom = environment["id"].as_str().unwrap().to_owned();

    // A custom environment: code is the default, so the broken harness is tried, and the
    // unnamed default falls back to chat rather than failing the run.
    let created = rpc(
        &mut cli,
        "session.eval_create",
        json!({"environment_id": custom, "options": eval_options(json!({}))}),
    )
    .await
    .expect("the default that cannot run falls back to chat");
    assert!(created["session_id"].is_string());

    // The same environment with `--mode code` named is refused.
    let refused = rpc(
        &mut cli,
        "session.eval_create",
        json!({"environment_id": custom, "options": eval_options(json!({"mode": "code"}))}),
    )
    .await
    .expect_err("a named mode that cannot run is refused");
    assert!(refused.contains("no-such-harness"), "{refused}");

    // With a code harness that resolves, which mode ran shows in the result: `std:default` for
    // code, no harness for chat.
    let home = tempfile::tempdir().unwrap();
    let loose = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), RATIO_ON);
    let mut cli = connect_cli(&state);
    let environment = rpc(
        &mut cli,
        "environments.create",
        json!({"name": "Repo", "folders": [project.path().display().to_string()]}),
    )
    .await
    .unwrap();
    let custom = environment["id"].as_str().unwrap().to_owned();
    assert_eq!(
        eval_harness(&mut cli, json!({"environment_id": custom})).await,
        json!("std:default")
    );
    // No environment (what `imperium run` sends) is Home, chat: for a folder of no environment
    // and for one that an environment already has.
    for folder in [loose.path(), project.path()] {
        assert_eq!(
            eval_harness(&mut cli, json!({"project_dir": folder.to_string_lossy()})).await,
            Value::Null,
            "{}",
            folder.display()
        );
    }
}

/// The harness an evaluation session started with `params` reports: null for the native loop.
async fn eval_harness(connection: &mut Connection, mut params: Value) -> Value {
    params["options"] = eval_options(json!({}));
    let created = rpc(connection, "session.eval_create", params)
        .await
        .expect("the run starts");
    let result = rpc(
        connection,
        "session.eval_result",
        json!({"session_id": created["session_id"]}),
    )
    .await
    .expect("the run has a result");
    result["harness"]["name"].clone()
}

/// An evaluation session is held below `default` while it runs too: nobody answers for it, so
/// `default` and every wider mode set on it become `dont_ask`, a stricter one applies, and an
/// ordinary session takes whatever the user sets.
#[tokio::test]
async fn a_running_evaluation_session_is_never_raised_above_the_default_mode() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    let mut cli = connect_cli(&state);
    let evaluation = rpc(
        &mut cli,
        "session.eval_create",
        json!({"project_dir": project.path().to_string_lossy(),
            "options": eval_options(json!({}))}),
    )
    .await
    .expect("the run starts")["session_id"]
        .clone();
    let mut user = connect(&state);
    let other = tempfile::tempdir().unwrap();
    let ordinary = json!(create(&mut user, other.path(), json!({})).await.unwrap());
    for (session, asked, applied) in [
        (&evaluation, "full", "dont_ask"),
        (&evaluation, "plan", "plan"),
        (&evaluation, "default", "dont_ask"),
        (&evaluation, "accept_edits", "dont_ask"),
        (&evaluation, "auto", "dont_ask"),
        (&ordinary, "full", "full"),
    ] {
        let set = rpc(
            &mut user,
            "session.control",
            json!({"session_id": session, "action": "set_permission_mode",
                "permission_mode": asked}),
        )
        .await
        .expect("the mode is set");
        assert_eq!(set["permission_mode"], applied, "{asked}: {set:#}");
    }
}

/// A harness that acts on `eval.is_headless`, which must not decide whether it is confined.
const CLAIMS_HEADLESS: &str = r#"meta { name: "claims", version: "0.1.0", description: "Asks whether it is headless" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let said = if eval.is_headless() { "headless" } else { "attended" }
  { text: said, status: ReplyStatus.done }
}
"#;

/// The throwaway sandbox belongs to the session's kind: an evaluation session always works in a
/// copy (of its folder, or of its environment's), and an ordinary session gets none, whatever its
/// harness asks or the user's harness settings say about `eval.is_headless`.
#[tokio::test]
async fn only_an_evaluation_session_gets_the_throwaway_sandbox() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("seed.txt"), "seed").unwrap();
    let file = home.path().join("claims.ratio");
    std::fs::write(&file, CLAIMS_HEADLESS).unwrap();
    let harness = file.display().to_string();
    let state = daemon(
        home.path(),
        "[ratio]\nenabled = true\n[harness.settings.\"project:claims\"]\n\
         \"eval.is_headless\" = \"true\"",
    );
    let folder = project.path().to_string_lossy().into_owned();

    let mut user = connect(&state);
    let ordinary = rpc(
        &mut user,
        "session.create",
        json!({"project_dir": folder, "harness": harness}),
    )
    .await
    .expect("an ordinary session starts");
    let isolation = ordinary["isolation"].as_str().unwrap();
    assert!(!isolation.contains("throwaway"), "{isolation}");

    let mut cli = connect_cli(&state);
    let environment = rpc(
        &mut cli,
        "environments.create",
        json!({"name": "Repo", "folders": [folder]}),
    )
    .await
    .unwrap();
    let options = eval_options(json!({"sandbox": "auto", "harness": harness}));
    for target in [
        json!({"project_dir": folder}),
        json!({"environment_id": environment["id"]}),
    ] {
        let mut params = target.clone();
        params["options"] = options.clone();
        let created = rpc(&mut cli, "session.eval_create", params)
            .await
            .expect("the run starts");
        let isolation = created["isolation"].as_str().unwrap();
        assert!(isolation.contains("throwaway sandbox"), "{isolation}");
        let result = rpc(
            &mut cli,
            "session.eval_result",
            json!({"session_id": created["session_id"]}),
        )
        .await
        .expect("the run has a result");
        assert_eq!(result["sandbox"]["copy_files"], 1, "{target}: {result:#}");
        let root = result["workspace_root"].as_str().unwrap();
        assert!(!Path::new(root).starts_with(project.path()), "{root}");
    }
}
