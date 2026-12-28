//! An environment's sessions get its project's git worktrees without extra setup: a session in
//! an environment whose folder is a git repository can list and read inside the repository's
//! linked worktrees (also one added after the session started), and turning the environment's
//! `project_worktrees` off takes them away again. Everything runs on temporary repositories.

use crate::common::http::tool_script as fake_model;

use crate::common::config::fake_daemon as daemon;
use crate::common::rpc::immediate_value as call;

use std::sync::Arc;

use imperium_core::DaemonState;
use serde_json::json;

fn path_args(path: &str) -> String {
    json!({ "path": path }).to_string()
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Runs one turn and returns each tool call's (ok, output).
async fn turn(state: &Arc<DaemonState>, session_id: &str) -> Vec<(bool, String)> {
    let session = state.session(session_id).unwrap();
    crate::common::events::tool_results(&session, "look at the worktrees").await
}

#[tokio::test]
async fn an_environments_sessions_get_its_project_worktrees_unless_turned_off() {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("project");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("src").join("lib.rs"), "// in the project\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    // Worktrees outside the project folder, where only discovery can open them.
    let trees = base.path().join("trees");
    let feature = trees.join("feature");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            feature.to_str().unwrap(),
        ],
    );
    let later = trees.join("later");

    let feature_text = feature.display().to_string();
    let later_text = later.display().to_string();
    let calls: Vec<(&'static str, String)> = vec![
        ("list_dir", path_args(&feature_text)),
        (
            "read_file",
            path_args(&format!("{}/src/lib.rs", feature_text.replace('\\', "/"))),
        ),
        // Added after the session started, as an agent would with `git worktree add`.
        (
            "read_file",
            path_args(&format!("{}/src/lib.rs", later_text.replace('\\', "/"))),
        ),
    ];
    let url = fake_model(calls).await;

    let state = daemon(home.path(), &url);
    let mut connection = crate::common::rpc::user_connection(&state, 2);
    let env = call(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Project", "folders": [repo]}),
    );
    assert_eq!(env["project_worktrees"], true, "on by default");
    let created = call(
        &mut connection,
        3,
        "session.create",
        json!({"environment_id": env["id"]}),
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "later",
            later.to_str().unwrap(),
        ],
    );
    let results = turn(&state, created["session_id"].as_str().unwrap()).await;
    assert_eq!(results.len(), 3, "{results:?}");
    assert!(results[0].0, "list: {}", results[0].1);
    assert!(results[0].1.contains("src/"), "{}", results[0].1);
    for (ok, output) in &results[1..] {
        assert!(*ok, "read: {output}");
        assert!(output.contains("in the project"), "{output}");
    }

    // Turned off, a new session cannot reach them.
    let updated = call(
        &mut connection,
        4,
        "environments.update",
        json!({"id": env["id"], "project_worktrees": false}),
    );
    assert_eq!(updated["project_worktrees"], false);
    let created = call(
        &mut connection,
        5,
        "session.create",
        json!({"environment_id": env["id"]}),
    );
    let results = turn(&state, created["session_id"].as_str().unwrap()).await;
    assert_eq!(results.len(), 3, "{results:?}");
    for (ok, output) in &results {
        assert!(!*ok, "should be refused: {output}");
        assert!(!output.contains("in the project"), "{output}");
    }
}
