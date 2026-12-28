//! `environments.create_worktree`: a worktree of a held repository, in the folder the user's
//! settings give, owned by the environment. Temporary repositories.

use crate::common::config::fake_daemon;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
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

fn repository(at: &Path) -> PathBuf {
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "-q"]);
    std::fs::write(at.join("a.txt"), "a\n").unwrap();
    git(at, &["add", "."]);
    git(at, &["commit", "-q", "-m", "first"]);
    at.to_path_buf()
}

struct Fixture {
    _home: tempfile::TempDir,
    base: tempfile::TempDir,
    repo: PathBuf,
    state: Arc<DaemonState>,
    connection: Connection,
    environment: String,
}

/// An environment holding one repository; `config` is the user's config file.
fn fixture(config: &str) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let repo = repository(&base.path().join("project"));
    let file = imperium_config::Paths::under(home.path()).user_config_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, config).unwrap();
    let state = fake_daemon(home.path(), "http://127.0.0.1:9/v1");
    let mut connection = crate::common::rpc::user_connection(&state, 2);
    let env = crate::common::rpc::immediate_value(
        &mut connection,
        2,
        "environments.create",
        json!({"name": "Project", "folders": [&repo]}),
    );
    Fixture {
        environment: env["id"].as_str().unwrap().to_string(),
        _home: home,
        base,
        repo,
        state,
        connection,
    }
}

const IN_REPO: &str = "[worktrees]\nlocation = \"in-repo\"\n";

impl Fixture {
    async fn call(&mut self, params: Value) -> Result<Value, String> {
        let response = crate::common::rpc::response_20(
            &mut self.connection,
            7,
            "environments.create_worktree",
            params,
        )
        .await;
        match response.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(error.message),
        }
    }

    async fn make(&mut self, branch: &str) -> Result<Value, String> {
        let params = json!({"id": self.environment, "repository": self.repo, "branch": branch});
        self.call(params).await
    }

    async fn update(&mut self, mut change: Value) {
        change["id"] = json!(self.environment);
        let response =
            crate::common::rpc::response_20(&mut self.connection, 8, "environments.update", change)
                .await;
        assert!(
            matches!(response.outcome, Outcome::Result(_)),
            "{:?}",
            response.outcome
        );
    }

    fn folders(&self) -> usize {
        self.state
            .environments()
            .get(&self.environment)
            .unwrap()
            .folders
            .len()
    }
}

#[tokio::test]
async fn the_worktree_is_an_owned_folder_of_the_same_environment() {
    let mut f = fixture(IN_REPO);
    let environments = f.state.environments().list().len();
    let made = f.make("feature").await.unwrap();
    let path = PathBuf::from(made["path"].as_str().unwrap());
    assert!(path.join("a.txt").is_file());
    assert!(
        path.ends_with(Path::new(".worktrees").join("feature")),
        "{path:?}"
    );
    assert_eq!(made["new_branch"], true);
    assert_eq!(f.folders(), 2);
    assert_eq!(f.state.environments().list().len(), environments);
    assert_eq!(f.state.owned_records(&f.environment).len(), 1);
}

#[tokio::test]
async fn an_existing_branch_is_checked_out_and_a_held_one_is_refused() {
    let mut f = fixture(IN_REPO);
    git(&f.repo, &["branch", "old"]);
    let made = f.make("old").await.unwrap();
    assert_eq!(made["new_branch"], false);
    // It was the user's branch: the record does not claim it.
    assert!(f.state.owned_records(&f.environment)[0].branch.is_empty());
    let held = f.make("old").await.unwrap_err();
    assert!(held.contains("already checked out"), "{held}");
    let current = git(&f.repo, &["symbolic-ref", "--short", "HEAD"]);
    assert!(f.make(&current).await.is_err());
}

#[tokio::test]
async fn outside_repositories_paths_and_bad_branches_are_refused() {
    let mut f = fixture(IN_REPO);
    let other = repository(&f.base.path().join("other"));
    let params = json!({"id": f.environment, "repository": other, "branch": "x"});
    assert!(f.call(params).await.unwrap_err().contains("does not hold"));
    let params = json!({"id": f.environment, "repository": "project", "branch": "x"});
    assert!(f.call(params).await.is_err());
    let params = json!({
        "id": f.environment, "repository": f.repo, "branch": "x", "path": f.base.path()
    });
    assert!(f.call(params).await.is_err());
    for branch in ["..", "a/../../x", "C:x", "-b", "@{-1}"] {
        assert!(f.make(branch).await.is_err(), "{branch}");
    }
    assert_eq!(f.folders(), 1);
}

#[tokio::test]
async fn a_link_in_the_worktree_folder_is_refused() {
    let mut f = fixture(IN_REPO);
    let elsewhere = f.base.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let link = f.repo.join(".worktrees");
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&elsewhere)
        .status()
        .is_ok_and(|status| status.success());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&elsewhere, &link).is_ok();
    assert!(linked);
    let refused = f.make("feature").await.unwrap_err();
    assert!(refused.contains("link or junction"), "{refused}");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[tokio::test]
async fn off_and_unset_are_refused_and_the_environment_folder_wins() {
    let mut unset = fixture("");
    let refused = unset.make("feature").await.unwrap_err();
    assert!(refused.contains("worktrees.location"), "{refused}");

    let mut off = fixture("[worktrees]\nmode = \"off\"\nlocation = \"in-repo\"\n");
    assert!(off.make("feature").await.unwrap_err().contains("off"));

    // The environment's own folder is a choice of its own, and wins over the user's.
    let dir = unset.base.path().join("trees");
    unset.update(json!({"worktree_dir": dir})).await;
    let made = unset.make("feature").await.unwrap();
    let path = PathBuf::from(made["path"].as_str().unwrap());
    assert!(
        path.ends_with(Path::new("trees").join("project").join("feature")),
        "{path:?}"
    );
}

#[tokio::test]
async fn a_deny_rule_and_a_protected_override_refuse_and_nothing_is_made() {
    let mut f = fixture(IN_REPO);
    f.update(json!({"permissions": {"rules": [
        {"tool": "environment_add_folder", "pattern": "", "action": "deny"}
    ]}}))
    .await;
    assert!(f.make("feature").await.is_err());
    assert!(!f.repo.join(".worktrees").join("feature").exists());

    // An override inside the daemon's own data folder, outside its `worktrees` folder.
    let mut f = fixture(IN_REPO);
    let inside = f.state.data_dir().join("elsewhere");
    f.update(json!({"worktree_dir": inside})).await;
    assert!(f.make("feature").await.is_err());
    assert!(!inside.join("project").join("feature").exists());
    assert_eq!(f.folders(), 1);
}
