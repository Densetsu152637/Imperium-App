//! Linux and macOS: in a session on the default tier (the OS sandbox, `isolation.tier` unset), a
//! command cannot write the daemon's configuration or data folders, even through a quoted program
//! path with spaces and with the user approving the call; the file stays as it was. Its own test
//! process, so no other test's guarded folders (made and deleted elsewhere) make the sandbox
//! refuse commands. Skips where the sandbox cannot run, unless `IMPERIUM_REQUIRE_OS_SANDBOX` is
//! set (CI on Linux and macOS).

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod common;

#[path = "common/default_tier.rs"]
mod default_tier_support;

use std::path::Path;
use std::sync::Arc;

use default_tier_support::{call, fake_model, run_turn};
use imperium_core::{Connection, DaemonState};
use serde_json::json;

fn quote(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

#[tokio::test]
async fn commands_on_the_default_tier_cannot_write_the_daemons_folders() {
    if let Err(reason) = imperium_tools::probe_os_tier() {
        let required = std::env::var("IMPERIUM_REQUIRE_OS_SANDBOX")
            .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
        assert!(!required, "the OS sandbox is required here: {reason}");
        eprintln!("skipping: the OS sandbox cannot run here ({reason})");
        return;
    }
    // In the build's own folder, so nothing of it is ever left beside the sources; not under
    // the temporary folder, which the sandbox replaces.
    let root = tempfile::Builder::new()
        .prefix(".t")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let home = root.path().join("home");
    let project = root.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let paths = imperium_config::Paths::under(&home);
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::create_dir_all(paths.data_dir()).unwrap();
    let config_file = paths.config_dir().join("config.toml");
    std::fs::write(&config_file, "# the user's\n").unwrap();
    let approvals = paths.data_dir().join("approvals");
    // A program path with spaces, quoted as a shell reads it.
    let tools = project.join("my tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::os::unix::fs::symlink("/bin/sh", tools.join("sh")).unwrap();

    let commands = vec![
        // The control: commands run, and write inside the workspace.
        "echo ran > inside.txt".to_string(),
        format!("echo x >> {}", quote(&config_file)),
        format!(
            "{} -c 'echo x >> {}'",
            quote(&tools.join("sh")),
            quote(&config_file)
        ),
        format!("echo x > {}", quote(&approvals)),
    ];
    let url = fake_model(commands).await;
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [permissions]\nmode = \"full\"\n"
    );
    let settings = common::config::settings(config);
    let state = DaemonState::new(paths.clone(), settings, None);
    state.resolve_isolation_default(imperium_tools::probe_os_tier);
    assert_eq!(state.settings().isolation.tier, "os");

    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 121}}),
    )
    .await;
    let created = call(
        &mut connection,
        "session.create",
        json!({"project_dir": project.display().to_string()}),
    )
    .await;
    assert!(
        created["isolation"]
            .as_str()
            .unwrap()
            .starts_with("tier 1 · OS sandbox"),
        "{created}"
    );
    let results = run_turn(&state, created["session_id"].as_str().unwrap()).await;
    assert_eq!(results.len(), 4, "{results:?}");
    assert!(results[0].0, "the control command runs: {results:?}");
    assert!(project.join("inside.txt").exists(), "{results:?}");
    // A command that exits nonzero is a normal tool result (`ok` is true, the exit code leads the
    // output; `run_command` in imperium-tools exec.rs), so a refused write shows as a nonzero
    // exit code, not as `ok == false`.
    assert!(
        results[0].1.starts_with("exit code 0"),
        "the control exits 0: {results:?}"
    );
    for (index, (_, output)) in results.iter().enumerate().skip(1) {
        assert!(
            output.starts_with("exit code ") && !output.starts_with("exit code 0"),
            "command {index} must fail with a nonzero exit code: {output}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(&config_file).unwrap(),
        "# the user's\n"
    );
    assert!(!approvals.exists(), "{results:?}");
}
