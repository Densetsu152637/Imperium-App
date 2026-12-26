//! The server's command sandbox applies the daemon's recovery directory mask.
#![cfg(target_os = "linux")]

use std::fs;

use imperium_config::{Config, Layer, Paths};
use imperium_core::DaemonState;
use imperium_local::supervisor::GPU_RECOVERY_DIR;
use imperium_tools::{GrantedPath, Sandbox, probe_landlock_tier};

#[tokio::test]
async fn landlock_keeps_the_gpu_recovery_folder_hidden_from_commands() {
    if let Err(error) = probe_landlock_tier(false) {
        let message = error.to_string();
        assert!(
            message.contains("Landlock did not enforce the ruleset on this kernel")
                && std::env::var_os("IMPERIUM_REQUIRE_LANDLOCK").is_none(),
            "{error}"
        );
        eprintln!("skipped: {error}");
        return;
    }

    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let endpoint = paths.daemon_endpoint_file();
    fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
    fs::write(&endpoint, "{}").unwrap();
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _daemon = DaemonState::new(paths.clone(), settings, None);
    let recovery = paths
        .data_dir()
        .join(GPU_RECOVERY_DIR)
        .canonicalize()
        .unwrap();
    let record = recovery.join("paused.json");
    fs::write(&record, "synthetic GPU recovery record").unwrap();

    let workspace = tempfile::tempdir().unwrap();
    let workspace = workspace.path().canonicalize().unwrap();
    fs::write(workspace.join("ordinary.txt"), "ordinary workspace file").unwrap();
    let sandbox = Sandbox::OsLandlock { network: false };
    let read = r#"cat ordinary.txt && cat -- "$IMPERIUM_TEST_GPU_RECOVERY_RECORD""#;
    let output = sandbox
        .command(&[&workspace], &[], read)
        .unwrap()
        .env("IMPERIUM_TEST_GPU_RECOVERY_RECORD", &record)
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.stdout, b"ordinary workspace file");

    let writable = GrantedPath {
        path: recovery.clone(),
        writable: true,
    };
    let refused = sandbox
        .command(&[&workspace], &[writable], read)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains(&recovery.display().to_string()),
        "{refused}"
    );
    assert!(
        refused.contains("which the daemon keeps from them"),
        "{refused}"
    );
}
