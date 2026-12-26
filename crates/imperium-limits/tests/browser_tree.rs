//! Uncapped Unix browser units still own the helpers after the leader exits.
#![cfg(unix)]

use std::time::Duration;

use imperium_limits::{Ending, Unit};
use tokio::process::Command;

#[tokio::test]
async fn an_uncapped_browser_can_stop_a_helper_after_its_leader_exits() {
    let mut shell = Command::new("sh");
    shell.args(["-c", "sleep 8 & exit 0"]);
    let mut unit = Unit::start_browser_tree(shell).expect("start test tree");
    let ended = tokio::time::timeout(Duration::from_secs(3), unit.ended())
        .await
        .unwrap();
    assert!(matches!(ended, Ending::Exited(status) if status.success()));
    assert!(
        !unit.tree_exited(),
        "the helper keeps the browser tree alive"
    );
    unit.stop();
    tokio::time::timeout(Duration::from_secs(3), unit.finished())
        .await
        .unwrap();
    assert!(
        unit.tree_exited(),
        "the backend confirmed the helper exited"
    );
}
