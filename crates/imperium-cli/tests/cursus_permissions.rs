//! `imperium runtime cursus`: an agent's process cannot approve a `cursus-server`, the safety
//! floor asks for every verb that changes something, and `status` stays open.

use std::process::Stdio;
use std::time::Duration;

use imperium_local::caller::SPAWNED_MARK;
use imperium_policy::permissions::{CallKind, Target, safety_floor};

#[tokio::test]
async fn an_agent_process_cannot_approve_a_cursus_server() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("cursus-server");
    std::fs::write(&source, b"test build").unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_imperium"));
    command
        .args(["runtime", "cursus", "use"])
        .arg(source)
        .env("IMPERIUM_HOME", home.path())
        .env(SPAWNED_MARK, "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), command.output())
        .await
        .expect("the CLI returned")
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("an agent is behind this command"),
        "{stderr}"
    );
    let paths = imperium_config::Paths::under(home.path());
    assert!(!paths.data_dir().join("runtimes").exists());
    assert!(!paths.user_config_file().exists());
}

#[test]
fn the_floor_asks_for_every_cursus_command_that_changes_something() {
    let floored = |line: &str| safety_floor(CallKind::Execute, &Target::Command(line.to_string()));
    for verb in ["use /opt/cursus-server", "install", "update", "remove"] {
        let line = format!("imperium runtime cursus {verb}");
        assert!(floored(&line), "{line}");
    }
    assert!(!floored("imperium runtime cursus status"));
}
