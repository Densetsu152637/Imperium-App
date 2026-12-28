//! The real `imperium-core` binary and its resource caps: the mechanism it chooses at start is
//! written to `limits-status.json` and the journal (once), `IMPERIUM_CGROUP_ROOT` is honoured
//! only by a daemon that was not started on demand, and the hidden `limit` subcommand runs a
//! command in a unit and passes its exit code through.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use imperium_config::{LimitsStatus, Paths, limits_status_file};

const CORE: &str = env!("CARGO_BIN_EXE_imperium-core");

/// The mechanism a daemon on this host reports when no cgroup is delegated to it.
fn native() -> &'static str {
    if cfg!(windows) {
        "job"
    } else if cfg!(target_os = "macos") {
        "poll"
    } else {
        "rlimit + poll"
    }
}

fn daemon(home: &Path, args: &[&str], envs: &[(&str, &str)]) -> Child {
    let mut command = Command::new(CORE);
    command
        .args(args)
        .env("IMPERIUM_HOME", home)
        .env_remove("IMPERIUM_CGROUP_ROOT")
        // No user bus: a runner with a systemd user manager would otherwise find a scope first
        // (the order is: its own cgroup, a scope, the configured root).
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in envs {
        command.env(name, value);
    }
    command.spawn().expect("start imperium-core")
}

fn wait_for_status(home: &Path) -> LimitsStatus {
    let file = limits_status_file(Paths::under(home).data_dir());
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(&file)
            && let Ok(status) = serde_json::from_str(&text)
        {
            return status;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no {} after 60 s", file.display());
}

fn starts_in_journal(home: &Path) -> usize {
    let file = Paths::under(home).data_dir().join("limits-journal.json");
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    entries.iter().filter(|e| e["kind"] == "start").count()
}

fn stop(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn a_daemon_records_its_mechanism_once_and_status_says_what_it_enforces() {
    let home = tempfile::tempdir().unwrap();
    let child = daemon(home.path(), &["--exit-when-idle=1"], &[]);
    let status = wait_for_status(home.path());
    // Without a user manager or a delegated cgroup (the case on a developer's Windows or macOS
    // machine, and CI's `rust` job), the mechanism is the host's own; where the runner does have
    // a delegated subtree the daemon may also use it, and says so.
    assert!(
        status.mechanism == native() || status.mechanism == "cgroup",
        "{status:?}"
    );
    if status.mechanism != "cgroup" {
        assert!(status.root.is_none());
    }
    assert_eq!(status.pid, child.id());
    assert_eq!(starts_in_journal(home.path()), 1);
    // The effective caps are resolved against this machine, and the report prints them.
    assert!(status.effective.commands.memory_bytes >= 2 << 30);
    let report = status.render(true);
    assert!(report.contains("mechanism:"), "{report}");
    assert!(report.contains("commands"), "{report}");
    stop(child);
}

#[cfg(target_os = "linux")]
#[test]
fn a_cgroup_root_is_honoured_only_by_a_daemon_that_was_not_started_on_demand() {
    let home = tempfile::tempdir().unwrap();
    // A root-owned path: refused either way, and named only where it was considered.
    let envs = [("IMPERIUM_CGROUP_ROOT", "/sys/fs/cgroup")];
    let on_demand = daemon(home.path(), &["--exit-when-idle=30"], &envs);
    let status = wait_for_status(home.path());
    assert!(
        !status
            .reasons
            .iter()
            .any(|reason| reason.contains("IMPERIUM_CGROUP_ROOT")),
        "{status:?}"
    );
    stop(on_demand);

    let home = tempfile::tempdir().unwrap();
    let by_hand = daemon(home.path(), &[], &envs);
    let status = wait_for_status(home.path());
    assert!(
        status
            .reasons
            .iter()
            .any(|reason| reason.contains("IMPERIUM_CGROUP_ROOT")),
        "a refused root is explained: {status:?}"
    );
    stop(by_hand);
}

#[test]
fn the_limit_subcommand_passes_a_command_s_exit_code_through() {
    let line = if cfg!(windows) {
        ["cmd", "/c", "exit 5"]
    } else {
        ["sh", "-c", "exit 5"]
    };
    let out = Command::new(CORE)
        .args(["limit", "--memory", "512M", "--"])
        .args(line)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("imperium limit:"));
}
