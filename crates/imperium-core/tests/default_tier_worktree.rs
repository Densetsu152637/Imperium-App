//! Linux and macOS: a session started on its own worktree, on the default tier (the OS sandbox),
//! commits from its commands although the repository's git folder lies outside the worktree,
//! while that folder's hooks, config and the worktree's `commondir` stay read-only. Skips where the sandbox cannot run,
//! unless `IMPERIUM_REQUIRE_OS_SANDBOX` is set (CI on Linux and macOS).

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod common;

#[path = "common/default_tier.rs"]
mod default_tier_support;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use default_tier_support::{call, fake_model, run_turn};
use imperium_core::{Connection, DaemonState};
use serde_json::json;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[tokio::test]
async fn a_worktree_session_commits_on_the_default_tier() {
    if let Err(reason) = imperium_tools::probe_os_tier() {
        let required = std::env::var("IMPERIUM_REQUIRE_OS_SANDBOX")
            .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
        assert!(!required, "the OS sandbox is required here: {reason}");
        eprintln!("skipping: the OS sandbox cannot run here ({reason})");
        return;
    }
    // In the build's own folder, so nothing of it is ever left beside the sources; not under
    // the temporary folder, which the sandbox replaces (and Seatbelt leaves writable).
    let root = tempfile::Builder::new()
        .prefix(".t")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let paths = imperium_config::Paths::under(&root.path().join("home"));
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::create_dir_all(paths.data_dir()).unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("a.txt"), "committed\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let git_dir = repo.canonicalize().unwrap().join(".git");
    let config_file = git_dir.join("config");
    let config_before = std::fs::read_to_string(&config_file).unwrap();
    let hook = git_dir.join("hooks").join("planted");

    let commands = vec![
        "echo new > b.txt && git add b.txt && git commit -q -m agent".to_string(),
        format!("echo x > \"{}\"", hook.display()),
        "git config core.fsmonitor planted".to_string(),
        // What tells git where the config is cannot be changed, removed or renamed away.
        "d=$(git rev-parse --absolute-git-dir); echo /nowhere > \"$d/commondir\"; \
         rm -f \"$d/commondir\"; mv \"$d\" \"$d.moved\"; echo done"
            .to_string(),
    ];
    let url = fake_model(commands).await;
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [permissions]\nmode = \"full\"\n"
    );
    let settings = common::config::settings(config);
    let state = DaemonState::new(paths, settings, None);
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
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo]}),
    )
    .await;
    let created = call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": true}),
    )
    .await;
    let branch = created["worktrees"][0]["branch"].as_str().unwrap();
    let results = run_turn(&state, created["session_id"].as_str().unwrap()).await;
    assert_eq!(results.len(), 4, "{results:?}");
    assert!(results[0].1.starts_with("exit code 0"), "{results:?}");
    assert_eq!(git(&repo, &["log", "-1", "--format=%s", branch]), "agent");
    assert!(!hook.exists(), "{results:?}");
    assert_eq!(
        std::fs::read_to_string(&config_file).unwrap(),
        config_before,
        "{results:?}"
    );
    let own = std::fs::read_dir(git_dir.join("worktrees"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(own.len(), 1, "{own:?}");
    assert_eq!(
        std::fs::read_to_string(own[0].join("commondir"))
            .unwrap()
            .trim(),
        "../..",
        "{results:?}"
    );
}
