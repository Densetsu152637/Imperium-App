//! A llama.cpp build `runtime.update` installed beside the user's own folders is guarded as
//! `<data>/runtimes` is: the OS tier mounts it read-only for every command, even inside a
//! workspace that contains it. Its own test process, so no other test's guarded folders (made
//! and deleted elsewhere) make the sandbox refuse commands. Skips where the sandbox cannot run,
//! unless `IMPERIUM_REQUIRE_OS_SANDBOX` is set (CI on Linux and macOS).

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

/// Forgets the guarded folder when the test ends, before its folder is deleted.
struct Forget(PathBuf);

impl Drop for Forget {
    fn drop(&mut self) {
        imperium_tools::forget_daemon_paths([self.0.clone()]);
    }
}

#[tokio::test]
async fn a_guarded_build_beside_the_users_folders_is_read_only_to_os_tier_commands() {
    // Not under the temporary folder, which the sandbox replaces.
    let dir = tempfile::Builder::new()
        .prefix(".t")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let root = dir.path().to_path_buf();
    let build = root.join("llama.cpp").join("b9");
    std::fs::create_dir_all(build.join("bin")).unwrap();
    let server = build.join("bin").join("llama-server");
    std::fs::write(&server, "verified").unwrap();
    imperium_core::guard_beside_build(&server);
    let _forget = Forget(build.clone());
    let command = format!(
        "echo x > '{b}/planted.txt'; echo x > '{s}'; echo y > '{r}/ok.txt' && echo wrote",
        b = build.display(),
        s = server.display(),
        r = root.display(),
    );
    let required = std::env::var("IMPERIUM_REQUIRE_OS_SANDBOX")
        .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
    let ran = match (imperium_tools::Sandbox::Os { network: false }).command(
        &[root.as_path()],
        &[],
        &command,
    ) {
        Ok(mut process) => {
            process.stdin(Stdio::null()).kill_on_drop(true);
            match tokio::time::timeout(Duration::from_secs(60), process.output()).await {
                Ok(Ok(output)) => format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ),
                other => format!("{other:?}"),
            }
        }
        Err(error) => format!("not started: {error}"),
    };
    if !root.join("ok.txt").exists() {
        assert!(
            !required,
            "the OS sandbox is required here but did not run: {ran}"
        );
        eprintln!("skipping: the OS sandbox cannot run here ({ran})");
        return;
    }
    assert!(!build.join("planted.txt").exists(), "{ran}");
    assert_eq!(std::fs::read_to_string(&server).unwrap(), "verified");
}
