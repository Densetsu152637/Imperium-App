//! Deleting an environment removes the worktrees its sessions were given, keeps what holds work
//! unless the user says otherwise, and deletes merged branches only. Temporary repositories.

mod common;

use common::config::fake_daemon;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_core::{Connection, DaemonState, OwnedRecord};
use imperium_protocol::jsonrpc::Outcome;
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false"])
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

struct Fixture {
    _home: tempfile::TempDir,
    _base: tempfile::TempDir,
    repo: PathBuf,
    state: Arc<DaemonState>,
    connection: Connection,
    environment: String,
}

fn fixture(temporary: bool) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let repo = base.path().join("project");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let state = fake_daemon(home.path(), "http://127.0.0.1:9/v1");
    // Deleting a session is the user's own call, and a test has no local socket peer.
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = common::rpc::user_connection(&state, 2);
    let env = common::rpc::immediate_value(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Project", "folders": [&repo], "temporary": temporary}),
    );
    Fixture {
        environment: env["id"].as_str().unwrap().to_string(),
        _home: home,
        _base: base,
        repo,
        state,
        connection,
    }
}

impl Fixture {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let response = common::rpc::request(&mut self.connection, 9, method, params)
            .response
            .expect("an immediate reply");
        match response.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(error.message),
        }
    }

    /// A worktree made by a session that was then deleted, leaving the worktree.
    fn worktree(&mut self) -> (PathBuf, String) {
        let created = common::rpc::immediate_value(
            &mut self.connection,
            3,
            "session.create",
            json!({"environment_id": self.environment, "worktree": true}),
        );
        let tree = &created["worktrees"][0];
        let made = (
            PathBuf::from(tree["path"].as_str().unwrap()),
            tree["branch"].as_str().unwrap().to_string(),
        );
        self.call(
            "session.delete",
            json!({"session_id": created["session_id"], "remove_worktrees": false}),
        )
        .unwrap();
        made
    }

    fn delete(&mut self, extra: Value) -> Result<Value, String> {
        let mut params = json!({"id": self.environment});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        self.call("environments.delete", params)
    }

    fn exists(&self) -> bool {
        self.state.environments().find(&self.environment).is_ok()
    }

    fn has_branch(&self, branch: &str) -> bool {
        !git(&self.repo, &["branch", "--list", branch]).is_empty()
    }
}

#[tokio::test]
async fn a_clean_worktree_and_its_merged_branch_go_and_an_unmerged_one_stays() {
    let mut f = fixture(false);
    let (clean, merged) = f.worktree();
    let (ahead, unmerged) = f.worktree();
    std::fs::write(ahead.join("b.txt"), "b\n").unwrap();
    git(&ahead, &["add", "."]);
    git(&ahead, &["commit", "-q", "-m", "more"]);

    // Unpushed commits: refused without a choice, and everything survives.
    assert!(
        f.delete(json!({}))
            .unwrap_err()
            .contains("no remote branch")
    );
    assert!(f.exists() && clean.is_dir() && ahead.is_dir());

    f.delete(json!({"force": [ahead]})).unwrap();
    assert!(!f.exists() && !clean.exists() && !ahead.exists());
    assert!(!f.has_branch(&merged));
    assert!(f.has_branch(&unmerged), "an unmerged branch is kept");
}

#[tokio::test]
async fn a_dirty_worktree_is_refused_then_kept_by_choice() {
    let mut f = fixture(false);
    let (tree, branch) = f.worktree();
    std::fs::write(tree.join("new.txt"), "n\n").unwrap();
    let preview = f
        .call("environments.delete_preview", json!({"id": f.environment}))
        .unwrap();
    assert_eq!(preview["items"][0]["fate"], "kept");
    assert!(f.delete(json!({})).is_err());
    assert!(f.delete(json!({"preview": "stale"})).is_err());
    assert!(f.exists() && tree.join("new.txt").exists());

    f.delete(json!({"preview": preview["digest"], "keep": [tree]}))
        .unwrap();
    assert!(!f.exists() && tree.join("new.txt").exists());
    assert!(f.has_branch(&branch));
}

#[tokio::test]
async fn a_temporary_environment_keeps_a_dirty_worktree_and_asks_nothing() {
    let mut f = fixture(true);
    let created = common::rpc::immediate_value(
        &mut f.connection,
        3,
        "session.create",
        json!({"environment_id": f.environment, "worktree": true}),
    );
    let tree = PathBuf::from(created["worktrees"][0]["path"].as_str().unwrap());
    std::fs::write(tree.join("new.txt"), "n\n").unwrap();
    f.call(
        "session.delete",
        json!({"session_id": created["session_id"], "remove_worktrees": false}),
    )
    .unwrap();
    assert!(!f.exists(), "the temporary environment went");
    assert!(tree.join("new.txt").exists());
}

#[tokio::test]
async fn a_running_session_refuses_the_delete_and_temp_folders_go_only_when_empty() {
    let mut f = fixture(false);
    let created = common::rpc::immediate_value(
        &mut f.connection,
        3,
        "session.create",
        json!({"environment_id": f.environment, "worktree": true}),
    );
    assert!(f.delete(json!({})).unwrap_err().contains("is working in"));

    let mut other = fixture(false);
    let temp = tempfile::tempdir().unwrap();
    let empty = temp.path().join("empty");
    let full = temp.path().join("full");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&full).unwrap();
    std::fs::write(full.join("x"), "x").unwrap();
    for path in [&empty, &full] {
        other.state.record_owned(OwnedRecord {
            environment_id: other.environment.clone(),
            path: path.display().to_string(),
            temp_folder: true,
            repo: String::new(),
            branch: String::new(),
            base_branch: None,
            base: None,
        });
    }
    other.delete(json!({})).unwrap();
    assert!(!empty.exists() && full.join("x").exists());
    drop(created);
}
