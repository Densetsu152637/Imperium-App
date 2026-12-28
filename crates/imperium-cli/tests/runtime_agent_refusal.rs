//! An agent's `imperium runtime install|update|use|vllm setup|vllm remove|cursus use|install|update|remove` is refused by the
//! command itself, before it reads a release, asks the daemon or writes anything: the process
//! carries the daemon's spawned mark (`IMPERIUM_SPAWNED_BY_DAEMON`), as every command the
//! daemon runs for an agent does. Nothing appears under `<data>/runtimes`.

use std::process::Command;

#[test]
fn every_runtime_change_is_refused_for_an_agents_command() {
    for args in [
        &["runtime", "install", "--yes"][..],
        &["runtime", "install", "--pack", "linux-x64-cpu", "--yes"],
        &["runtime", "update", "--yes"],
        &["runtime", "use", "--build", "b1"],
        &["runtime", "use"],
        &["runtime", "vllm", "setup", "--yes"],
        &["runtime", "vllm", "remove", "--yes"],
        &["runtime", "cursus", "use", "/x/cursus-server"],
        &["runtime", "cursus", "install"],
        &["runtime", "cursus", "update"],
        &["runtime", "cursus", "remove"],
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_imperium"))
            .args(args)
            .env("IMPERIUM_HOME", home.path())
            .env("IMPERIUM_SPAWNED_BY_DAEMON", "1")
            .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("the imperium binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} succeeded");
        assert!(stderr.contains("the user's own call"), "{args:?}: {stderr}");
        let runtimes = imperium_config::Paths::under(home.path())
            .data_dir()
            .join("runtimes");
        assert!(!runtimes.exists(), "{args:?} wrote {}", runtimes.display());
    }
}
