//! A test that installs a once-per-process switch runs in a process of its own: plain
//! `cargo test` runs every module of this program in one, where only the first install counts.

use std::process::Command;

const CHILD: &str = "IMPERIUM_TEST_OWN_PROCESS";

/// `true` in the process that runs the body of the test `name` (its full name). Otherwise runs
/// that test in such a process, asserts that it passed, and returns `false`.
pub fn in_own_process(name: &str) -> bool {
    if std::env::var(CHILD).is_ok_and(|child| child == name) {
        return true;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--test-threads=1", "--nocapture"])
        .env(CHILD, name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The count too: a name that matches no test also exits with success.
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{name}:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
