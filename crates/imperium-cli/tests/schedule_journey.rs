//! `docs/journeys/schedules/SCHD-08-cli-parity.md`: `imperium schedule` does what the Schedules
//! panel does, through a running daemon.

use std::process::{Command, Stdio};

use axum::Router;
use axum::routing::post;
use imperium_config::{Config, Layer, Paths, Source};
use imperium_core::{AccessToken, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::EnvironmentCreateParams;
use serde_json::Value;
use tokio::net::TcpListener;

/// A model that says it is done.
async fn fake_model() -> String {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                [("content-type", "text/event-stream")],
                "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"}}]}\n\ndata: [DONE]\n\n",
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// Runs `imperium schedule <args>` against the daemon of `home`. What it printed.
fn schedule(home: &std::path::Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_imperium"))
        .arg("schedule")
        .args(args)
        .env("IMPERIUM_HOME", home)
        .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
        .env_remove("IMPERIUM_SPAWNED_BY_DAEMON")
        .stdin(Stdio::null())
        .output()
        .expect("the imperium binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {stderr}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_line_creates_runs_pauses_and_deletes_a_schedule() {
    // The child process would otherwise count as one the daemon started.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{}\"\n\
         [memory]\nenabled = false\n[scheduler]\nhardware_lock = \"off\"\n",
        fake_model().await
    );
    let settings = Config::from_layers([
        Layer::defaults(),
        Layer::new(Source::User("test".into()), config.parse().unwrap()),
    ])
    .settings()
    .unwrap();
    let daemon = DaemonState::new(Paths::under(home.path()), settings, None);
    daemon.start_scheduler();
    let environment = daemon
        .environments()
        .create(EnvironmentCreateParams {
            name: "app".into(),
            folders: vec![project.display().to_string()],
            ..EnvironmentCreateParams::default()
        })
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token = AccessToken::generate().unwrap();
    let endpoint = DaemonEndpoint {
        url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
        token: token.as_str().to_string(),
        pid: std::process::id(),
        socket: None,
        protocol: PROTOCOL_VERSION,
    };
    tokio::spawn(imperium_core::serve(
        listener,
        token,
        daemon,
        std::future::pending(),
    ));
    let file = Paths::under(home.path()).daemon_endpoint_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, serde_json::to_vec(&endpoint).unwrap()).unwrap();

    let task = home.path().join("task.toml");
    std::fs::write(&task, "permission = \"dont_ask\"\n").unwrap();
    let task = task.display().to_string();
    let added = schedule(
        home.path(),
        &[
            "add",
            "--file",
            &task,
            "--name",
            "Nightly",
            "--prompt",
            "Look at the build.",
            "--cron",
            "0 2 * * *",
            "--env",
            &environment.id,
        ],
    );
    let id = added
        .lines()
        .find_map(|line| line.strip_prefix("added "))
        .expect("the id")
        .to_string();
    assert!(schedule(home.path(), &["list"]).contains(&id));
    let shown: Value = serde_json::from_str(&schedule(home.path(), &["show", &id, "--json"]))
        .expect("a row as JSON");
    assert_eq!(shown["task"]["permission"], "dont_ask");

    schedule(home.path(), &["disable", &id]);
    assert!(schedule(home.path(), &["list"]).contains("disabled"));
    schedule(home.path(), &["enable", &id]);

    schedule(home.path(), &["run", &id]);
    let session = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            let printed = schedule(home.path(), &["runs", &id, "--json"]);
            let history: Value = serde_json::from_str(&printed).expect("history as JSON");
            if history["runs"][0]["status"] == "completed" {
                return history["runs"][0]["session_id"].clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("the run completes within 30 s");
    assert!(session.is_string());

    assert!(schedule(home.path(), &["pause-all"]).contains("Schedules paused"));
    assert!(schedule(home.path(), &["resume"]).contains("Schedules resumed"));
    schedule(home.path(), &["delete", &id]);
    assert!(!schedule(home.path(), &["list"]).contains(&id));
}
