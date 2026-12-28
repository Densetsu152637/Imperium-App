//! A command on the OS tier cannot read the browser profile. Its own test process, as the other
//! guard tests are. Skips where the sandbox cannot run, unless `IMPERIUM_REQUIRE_OS_SANDBOX` is
//! set (CI on Linux and macOS).

#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::process::Stdio;
use std::time::Duration;

use imperium_config::{Config, Layer, Paths};
use imperium_core::DaemonState;

#[tokio::test]
async fn an_os_tier_command_reads_nothing_of_the_browser_profile() {
    // Not under the temporary folder, which the sandbox replaces.
    let dir = tempfile::Builder::new()
        .prefix(".t")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let paths = Paths::under(dir.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let _state = DaemonState::new(paths.clone(), settings, None);
    let folder = paths.browser_profile_dir().join("shared").join("Default");
    std::fs::create_dir_all(&folder).unwrap();
    let cookies = folder.join("Cookies");
    std::fs::write(&cookies, "cookie-sentinel").unwrap();
    let workspace = dir.path().join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    let command = format!("echo ran; cat '{}'", cookies.display());
    let required = std::env::var("IMPERIUM_REQUIRE_OS_SANDBOX")
        .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
    let ran = match (imperium_tools::Sandbox::Os { network: false }).command(
        &[workspace.as_path()],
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
    imperium_tools::forget_daemon_paths([paths.browser_profile_dir()]);
    if !ran.contains("ran") {
        assert!(
            !required,
            "the OS sandbox is required here but did not run: {ran}"
        );
        eprintln!("skipping: the OS sandbox cannot run here ({ran})");
        return;
    }
    assert!(!ran.contains("cookie-sentinel"), "{ran}");
}
