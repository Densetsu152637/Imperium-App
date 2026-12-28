//! `[worktrees]`: where worktrees go, what their branches are called and made from, how many
//! may exist, and when sessions start on one.

use crate::common::git::with_identity as git;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use serde_json::{Value, json};

fn repository() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("README.md"), "hello\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    repo
}

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

fn try_call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let Some(Response { outcome, .. }) =
        crate::common::rpc::request(connection, 1, method, params).response
    else {
        panic!("no reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Value {
    try_call(connection, method, params).unwrap_or_else(|error| panic!("{method}: {error}"))
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state)).as_desktop_app_for_tests();
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    );
    connection
}

/// A connection that is not the user's own: it is on no local socket, as an agent's command or a
/// mod's page is not.
fn stranger(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 2}}),
    );
    connection
}

/// Waits (up to 20 s) until `path` is gone: archive cleanup runs on its own thread.
async fn gone(path: &Path) -> bool {
    for _ in 0..200 {
        if !path.exists() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

fn same(a: &str, b: &Path) -> bool {
    Path::new(a).canonicalize().unwrap() == b.canonicalize().unwrap()
}

/// An environment on `repo`, and a session in it with `extra` merged into `session.create`.
fn session(connection: &mut Connection, repo: &Path, extra: Value) -> Value {
    let env = call(
        connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo]}),
    );
    let mut params = json!({"environment_id": env["id"]});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    call(connection, "session.create", params)
}

fn no_trees(created: &Value) -> bool {
    created["worktrees"]
        .as_array()
        .is_none_or(|trees| trees.is_empty())
}

fn first_tree(created: &Value) -> PathBuf {
    PathBuf::from(created["worktrees"][0]["path"].as_str().unwrap())
}

fn name(repo: &Path) -> String {
    repo.file_name().unwrap().to_string_lossy().into_owned()
}

#[tokio::test]
async fn each_location_puts_the_worktree_where_the_table_says() {
    // data: <data>/worktrees/<repo>-<8 hex>/<branch>
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nlocation = \"data\"\n");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let tree = first_tree(&created);
    let branch = created["worktrees"][0]["branch"].as_str().unwrap();
    let parent = tree.parent().unwrap();
    assert_eq!(tree.file_name().unwrap(), branch.replace('/', "-").as_str());
    let folder = parent.file_name().unwrap().to_string_lossy().into_owned();
    let (prefix, hash) = folder.rsplit_once('-').unwrap();
    assert_eq!(prefix, name(repo.path()));
    assert!(
        hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()),
        "{folder}"
    );
    assert!(same(
        parent.parent().unwrap().to_str().unwrap(),
        &imperium_config::Paths::under(home.path())
            .data_dir()
            .join("worktrees")
    ));
    assert!(tree.join("README.md").is_file());
    drop(connection);

    // sibling: <repo>/../<repo>.worktrees/<branch>
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nlocation = \"sibling\"\n");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let tree = first_tree(&created);
    let beside = repo
        .path()
        .parent()
        .unwrap()
        .join(format!("{}.worktrees", name(repo.path())));
    assert!(same(tree.parent().unwrap().to_str().unwrap(), &beside));
    drop(connection);
    let _ = std::fs::remove_dir_all(&beside);

    // custom: the template with {repo}, {branch} and {session}
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let root = tempfile::tempdir().unwrap();
    let extra = format!(
        "[worktrees]\nlocation = \"custom\"\ncustom_path = \"{}/{{repo}}/{{session}}/{{branch}}\"\n",
        slashes(root.path())
    );
    let state = daemon(home.path(), &extra);
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let tree = first_tree(&created);
    let id = created["session_id"].as_str().unwrap();
    let expected = root.path().join(name(repo.path())).join(id);
    assert!(
        same(tree.parent().unwrap().to_str().unwrap(), &expected),
        "{tree:?}"
    );
}

#[tokio::test]
async fn the_branch_prefix_applies_and_the_start_commit_is_recorded() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(
        home.path(),
        "[worktrees]\nbranch_prefix = \"team/agents-\"\n",
    );
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let id = created["session_id"].as_str().unwrap();
    let record = &created["worktrees"][0];
    assert_eq!(
        record["branch"],
        format!("team/agents-{}", &id[..8]).as_str()
    );
    assert_eq!(
        record["base"].as_str().unwrap(),
        git(repo.path(), &["rev-parse", "HEAD"])
    );
}

#[tokio::test]
async fn base_default_starts_from_the_remotes_default_branch() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let first = git(repo.path(), &["rev-parse", "HEAD"]);
    git(
        repo.path(),
        &["update-ref", "refs/remotes/origin/main", &first],
    );
    git(
        repo.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    std::fs::write(repo.path().join("later.txt"), "later\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "later"]);
    assert_ne!(git(repo.path(), &["rev-parse", "HEAD"]), first);

    let state = daemon(home.path(), "[worktrees]\nbase = \"default\"\n");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let tree = first_tree(&created);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), first);
    assert!(!tree.join("later.txt").exists());
    assert_eq!(created["worktrees"][0]["base"].as_str().unwrap(), first);
}

#[tokio::test]
async fn a_base_that_is_not_a_commit_refuses_the_worktree() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nbase = \"no-such-ref\"\n");
    let mut connection = connect(&state);
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path()]}),
    );
    let error = try_call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": true}),
    )
    .unwrap_err();
    assert!(error.contains("worktrees.base"), "{error}");
    // Nothing was made or written before the refusal.
    assert!(!repo.path().join(".worktrees").exists());
    let exclude = repo.path().join(".git").join("info").join("exclude");
    assert!(
        !std::fs::read_to_string(exclude)
            .unwrap_or_default()
            .contains(".worktrees"),
        "the repository's exclude file is untouched"
    );
}

#[tokio::test]
async fn max_worktrees_refuses_one_more() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nmax_worktrees = 2\n");
    let mut connection = connect(&state);
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path()]}),
    );
    for _ in 0..2 {
        call(
            &mut connection,
            "session.create",
            json!({"environment_id": env["id"], "worktree": true}),
        );
    }
    let error = try_call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": true}),
    )
    .unwrap_err();
    assert!(error.contains("max_worktrees"), "{error}");
}

#[tokio::test]
async fn the_limit_counts_what_the_daemon_made_not_a_branch_prefix() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nmax_worktrees = 1\n");
    // A worktree the user made by hand, on a branch with the daemon's prefix, is not counted.
    let theirs = tempfile::tempdir().unwrap();
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "imperium/by-hand",
            "--",
            &slashes(&theirs.path().join("theirs")),
        ],
    );
    let mut connection = connect(&state);
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path()]}),
    );
    // One the daemon made is, on a branch named as the user chose.
    call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": true, "worktree_branch": "feature/a"}),
    );
    let error = try_call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": true, "worktree_branch": "feature/b"}),
    )
    .unwrap_err();
    assert!(error.contains("max_worktrees"), "{error}");
}

#[tokio::test]
async fn mode_off_shares_the_folders_and_per_session_starts_on_a_worktree() {
    // off: a request for a worktree shares the environment's folders.
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nmode = \"off\"\n");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    assert!(no_trees(&created));
    assert!(same(created["folders"][0].as_str().unwrap(), repo.path()));
    // The request is answered with a warning, not silently dropped.
    let warnings = created["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("worktrees.mode is off")),
        "{warnings:?}"
    );
    // Without the request there is nothing to warn about.
    let plain = call(
        &mut connection,
        "session.create",
        json!({"environment_id": created["environment_id"]}),
    );
    assert!(plain["warnings"].as_array().unwrap().is_empty());
    drop(connection);

    // on-request (the default): a plain session shares them too.
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({}));
    assert!(no_trees(&created));
    drop(connection);

    // per-session: a plain session starts on a worktree, unless it says it should not.
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\nmode = \"per-session\"\n");
    let mut connection = connect(&state);
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path()]}),
    );
    let created = call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"]}),
    );
    assert_eq!(created["worktrees"].as_array().unwrap().len(), 1);
    let plain = call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": false}),
    );
    assert!(no_trees(&plain));
}

#[tokio::test]
async fn on_archive_removes_a_clean_worktree_and_keeps_one_that_holds_work() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(
        home.path(),
        "[worktrees]\ncleanup = \"on-archive\"\nkeep_unmerged = true\n",
    );
    let mut connection = connect(&state);
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo.path()]}),
    );
    let start = || json!({"environment_id": env["id"], "worktree": true});
    let clean = call(&mut connection, "session.create", start());
    let dirty = call(&mut connection, "session.create", start());
    let clean_tree = first_tree(&clean);
    let dirty_tree = first_tree(&dirty);
    std::fs::write(dirty_tree.join("scratch.txt"), "uncommitted\n").unwrap();

    // Cleanup runs after the archive is recorded, on its own thread: the dirty one is archived
    // first, so its cleanup has been decided by the time the clean one's has finished.
    state
        .archive(dirty["session_id"].as_str().unwrap())
        .unwrap();
    state
        .archive(clean["session_id"].as_str().unwrap())
        .unwrap();
    assert!(gone(&clean_tree).await, "a clean worktree goes");
    let branch = clean["worktrees"][0]["branch"].as_str().unwrap();
    assert!(
        git(repo.path(), &["branch", "--list", branch]).contains(branch),
        "its branch stays"
    );
    assert!(
        dirty_tree.join("scratch.txt").is_file(),
        "a worktree with uncommitted changes stays"
    );
    // What went is no longer the archived session's: unarchiving starts on the folders.
    let mut recorded = usize::MAX;
    for _ in 0..200 {
        recorded = state
            .archived_sessions()
            .into_iter()
            .find(|summary| summary.session_id == clean["session_id"].as_str().unwrap())
            .unwrap()
            .worktrees
            .len();
        if recorded == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(recorded, 0, "the archived session no longer records it");
}

#[tokio::test]
async fn archiving_keeps_worktrees_under_the_default_cleanup() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let tree = first_tree(&created);
    state
        .archive(created["session_id"].as_str().unwrap())
        .unwrap();
    assert!(tree.join("README.md").is_file());
}

#[tokio::test]
async fn only_the_user_changes_the_worktree_settings() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "");
    let mut agent = stranger(&state);
    for (key, value) in [
        ("worktrees.location", json!("data")),
        ("worktrees.custom_path", json!("/anywhere/{branch}")),
        ("worktrees.cleanup", json!("on-archive")),
        // The deprecated folder is read as the same setting.
        ("sessions.worktree_dir", json!("/anywhere")),
    ] {
        let error = try_call(
            &mut agent,
            "config.set",
            json!({"key": key, "value": value}),
        )
        .unwrap_err();
        assert!(error.contains(key), "{key}: {error}");
    }
    assert!(
        !imperium_config::Paths::under(home.path())
            .user_config_file()
            .exists(),
        "nothing was written"
    );

    // An environment's own worktree folder takes the place of `worktrees.location`.
    let folder = tempfile::tempdir().unwrap();
    let error = try_call(
        &mut agent,
        "environments.create",
        json!({"name": "E", "folders": [repo.path()], "worktree_dir": folder.path()}),
    )
    .unwrap_err();
    assert!(error.contains("worktree folder"), "{error}");
    let mut user = connect(&state);
    let env = call(
        &mut user,
        "environments.create",
        json!({"name": "E", "folders": [repo.path()], "worktree_dir": folder.path()}),
    );
    let error = try_call(
        &mut agent,
        "environments.update",
        json!({"id": env["id"], "worktree_dir": ""}),
    )
    .unwrap_err();
    assert!(error.contains("worktree folder"), "{error}");
}

#[tokio::test]
async fn a_change_made_to_config_toml_after_start_applies_to_the_next_session() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "");
    let mut connection = connect(&state);
    let first = session(&mut connection, repo.path(), json!({"worktree": true}));
    assert!(
        first_tree(&first).to_string_lossy().contains(".worktrees"),
        "the default is inside the repository"
    );

    // The user edits the file while the daemon runs.
    let file = imperium_config::Paths::under(home.path()).user_config_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "[worktrees]\nlocation = \"sibling\"\nbranch_prefix = \"edit-\"\n",
    )
    .unwrap();

    let second = call(
        &mut connection,
        "session.create",
        json!({"environment_id": first["environment_id"], "worktree": true}),
    );
    let beside = repo
        .path()
        .parent()
        .unwrap()
        .join(format!("{}.worktrees", name(repo.path())));
    let tree = first_tree(&second);
    assert!(
        same(tree.parent().unwrap().to_str().unwrap(), &beside),
        "{tree:?}"
    );
    let branch = second["worktrees"][0]["branch"].as_str().unwrap();
    assert!(branch.starts_with("edit-"), "{branch}");
    drop(connection);
    let _ = std::fs::remove_dir_all(&beside);
}

#[tokio::test]
async fn unarchiving_right_after_archiving_waits_for_the_worktree_cleanup() {
    let home = tempfile::tempdir().unwrap();
    let repo = repository();
    let state = daemon(home.path(), "[worktrees]\ncleanup = \"on-archive\"\n");
    let mut connection = connect(&state);
    let created = session(&mut connection, repo.path(), json!({"worktree": true}));
    let id = created["session_id"].as_str().unwrap().to_string();
    let tree = first_tree(&created);

    state.archive(&id).unwrap();
    // While the worktree is being removed the session cannot be resumed onto it.
    let mut resumed = None;
    for _ in 0..200 {
        match state.unarchive(&id) {
            Ok(summary) => {
                resumed = Some(summary);
                break;
            }
            Err(error) => {
                assert!(
                    error.to_string().contains("worktrees are being removed"),
                    "{error}"
                );
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
    let resumed = resumed.expect("unarchived once the cleanup was done");
    assert!(!tree.exists(), "the worktree was cleaned first");
    assert!(resumed.worktrees.is_empty());
    // A late write of the cleanup must not archive it again.
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    assert!(state.session(&id).is_some(), "still running");
    assert!(
        !state
            .archived_sessions()
            .iter()
            .any(|summary| summary.session_id == id),
        "and not archived"
    );
}
