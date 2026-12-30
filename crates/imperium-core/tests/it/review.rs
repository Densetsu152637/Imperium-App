//! The review pane: a session's changes since its first checkpoint as diff
//! hunks; accepting a hunk hides it without touching the working tree, rejecting one reverts it
//! there; whole files are accepted or rejected too; committing asks unless a rule allows it,
//! is refused when a rule denies it, and commits only the session's files; opening a pull
//! request asks first too.

use crate::common::git::without_crlf as git;
use crate::common::rpc::reply_message_30 as call;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::methods::{
    SessionReviewCommitResult, SessionReviewHunkResult, SessionReviewPullRequestResult,
    SessionReviewResult,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use serde_json::{Value, json};
use tokio::sync::broadcast;

const BEFORE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";
const AFTER: &str = "1\nTWO\n3\n4\n5\n6\n7\n8\n9\n10\n11\nTWELVE\n";

fn repository() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git(dir, &["init", "-q", "-b", "main"]);
    // The user's own git settings must not leak into the commits the test checks.
    git(dir, &["config", "user.email", "t@example.com"]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("a.txt"), BEFORE).unwrap();
    std::fs::write(dir.join("b.txt"), "keep\n").unwrap();
    std::fs::write(dir.join("user.txt"), "the user's\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    repo
}

/// `edit` deletes `b.txt` and writes `a.txt` (two far-apart changes) and `new.txt`.
async fn serve(repo: PathBuf) -> String {
    let repo = Arc::new(repo);
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
            let repo = Arc::clone(&repo);
            async move {
                let messages = body["messages"].as_array().cloned().unwrap_or_default();
                let last = messages.last().cloned().unwrap_or_default();
                let said = last["content"].as_str().unwrap_or_default().to_string();
                let delta = if last["role"] == "tool" {
                    // The command's work, once the tools have run: the files before the turn are
                    // recorded beside the model's first call, and no tool runs before they are.
                    let editing = messages
                        .iter()
                        .rfind(|message| message["role"] == "user")
                        .is_some_and(|message| message["content"].as_str() == Some("edit"));
                    if editing {
                        let _ = std::fs::remove_file(repo.join("b.txt"));
                    }
                    json!({"content": "done"})
                } else if last["role"] == "user" && said.trim() == "edit" {
                    let call = |index: u32, path: &str, content: &str| {
                        json!({"index": index, "id": format!("w{index}"), "function": {
                            "name": "write_file",
                            "arguments": json!({"path": path, "content": content}).to_string()}})
                    };
                    json!({"tool_calls": [call(0, "a.txt", AFTER), call(1, "new.txt", "new\n")]})
                } else if last["role"] == "user" && said.trim() == "glob" {
                    json!({"tool_calls": [{"index": 0, "id": "g0", "function": {
                        "name": "write_file",
                        "arguments": json!({"path": "[ab].txt", "content": "glob\n"}).to_string()}}]})
                } else if last["role"] == "user" && said.trim() == "slow" {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    json!({"content": "ok"})
                } else {
                    json!({"content": "ok"})
                };
                let chunk = json!({"choices": [{"delta": delta}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
            }
        }).await
}

fn daemon(home: &Path, url: &str, commit_rule: Option<&str>) -> Arc<DaemonState> {
    let extra: Vec<(&str, &str)> = commit_rule
        .map(|action| vec![("git_commit", action)])
        .unwrap_or_default();
    daemon_with(home, url, &extra)
}

/// A daemon whose permission rules allow `write_file` plus `extra` (tool, action) rules.
fn daemon_with(home: &Path, url: &str, extra: &[(&str, &str)]) -> Arc<DaemonState> {
    let mut rules = String::from("{ tool = \"write_file\", action = \"allow\" }");
    for (tool, action) in extra {
        rules.push_str(&format!(", {{ tool = \"{tool}\", action = \"{action}\" }}"));
    }
    let config = format!(
        "[models]\ndefault = \"fake:qwen4\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [permissions]\nrules = [{rules}]\n"
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

async fn ok<T: serde::de::DeserializeOwned>(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> T {
    let value = call(connection, method, params)
        .await
        .unwrap_or_else(|error| panic!("{method}: {error}"));
    serde_json::from_value(value).unwrap()
}

/// The test drives the daemon as the user, whose own confirmation a confirmed commit or pull
/// request is (a token holder gets `-32005` for it).
async fn connect(state: &Arc<DaemonState>) -> Connection {
    state.treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}}),
    )
    .await
    .unwrap();
    connection
}

/// Starts a session in `dir` and runs the `edit` turn, until its checkpoint is kept.
async fn edited(state: &Arc<DaemonState>, dir: &Path) -> String {
    let (session, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let mut events: broadcast::Receiver<AgentEvent> = session.subscribe();
    let mut announced = state.announcements();
    session.send("edit".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => break,
            SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(20), announced.recv())
            .await
            .expect("a checkpoint within 20 s")
            .unwrap();
        if notification.method == "session.checkpoint" {
            break;
        }
    }
    session.id().to_string()
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[tokio::test]
async fn hunks_are_accepted_and_rejected_and_the_rest_committed_after_asking() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, None);
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let index = git(&dir, &["ls-files", "--stage"]);
    let review: SessionReviewResult =
        ok(&mut connection, "session.review", json!({"session_id": id})).await;
    assert!(review.available);
    assert_eq!(review.since, Some(1));
    assert_eq!(review.repos.len(), 1);
    let root = review.repos[0].clone();
    let paths: Vec<(&str, &str)> = review
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.status.as_str()))
        .collect();
    assert_eq!(
        paths,
        [
            ("a.txt", "modified"),
            ("b.txt", "deleted"),
            ("new.txt", "added")
        ]
    );
    let a = &review.files[0];
    assert_eq!(a.hunks.len(), 2, "far-apart changes are separate hunks");
    assert_eq!(a.hunks[0].header, "@@ -1,5 +1,5 @@");
    assert!(a.hunks[0].lines.contains(&"-2".to_string()));
    assert!(a.hunks[0].lines.contains(&"+TWO".to_string()));
    assert!(review.suggested_message.contains("- a.txt"));

    // Accepting the first hunk hides it; the file is untouched.
    let accepted: SessionReviewHunkResult = ok(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "a.txt",
               "hunk": a.hunks[0].id, "action": "accept"}),
    )
    .await;
    let left = accepted.file.expect("one hunk left");
    assert_eq!(left.hunks.len(), 1);
    assert!(left.hunks[0].lines.contains(&"+TWELVE".to_string()));
    assert_eq!(read(dir.join("a.txt")), AFTER);

    // A stale hunk id is refused.
    let stale = call(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "a.txt",
               "hunk": a.hunks[0].id, "action": "reject"}),
    )
    .await;
    assert!(stale.unwrap_err().contains("changed since"));

    // Rejecting the other reverts it in the working tree, and leaves nothing to review.
    let rejected: SessionReviewHunkResult = ok(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "a.txt",
               "hunk": left.hunks[0].id, "action": "reject"}),
    )
    .await;
    assert!(rejected.file.is_none());
    assert_eq!(
        read(dir.join("a.txt")),
        "1\nTWO\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n"
    );

    // Whole files: the deletion is rejected (the file comes back), the new file accepted.
    let shown: SessionReviewResult =
        ok(&mut connection, "session.review", json!({"session_id": id})).await;
    let file_id = |path: &str| {
        let file = shown.files.iter().find(|file| file.path == path).unwrap();
        format!("file:{}", file.id)
    };
    ok::<SessionReviewHunkResult>(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "b.txt",
               "hunk": file_id("b.txt"), "action": "reject"}),
    )
    .await;
    assert_eq!(read(dir.join("b.txt")), "keep\n");
    // A whole-file action on a file that changed since it was shown is refused.
    std::fs::write(dir.join("new.txt"), "newer\n").unwrap();
    let stale = call(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "new.txt",
               "hunk": file_id("new.txt"), "action": "reject"}),
    )
    .await;
    assert!(stale.unwrap_err().contains("changed since"));
    assert_eq!(read(dir.join("new.txt")), "newer\n");
    std::fs::write(dir.join("new.txt"), "new\n").unwrap();
    ok::<SessionReviewHunkResult>(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "new.txt",
               "hunk": file_id("new.txt"), "action": "accept"}),
    )
    .await;
    // A file the session's turns never changed is not the review's to change.
    std::fs::write(dir.join("user.txt"), "the user's edit\n").unwrap();
    let untouched = call(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "user.txt",
               "hunk": "file:x", "action": "reject"}),
    )
    .await;
    assert!(
        untouched
            .unwrap_err()
            .contains("not changed by this session")
    );
    assert_eq!(read(dir.join("user.txt")), "the user's edit\n");
    std::fs::write(dir.join("user.txt"), "the user's\n").unwrap();
    let review: SessionReviewResult =
        ok(&mut connection, "session.review", json!({"session_id": id})).await;
    assert!(review.files.is_empty(), "everything reviewed");
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&dir, &["ls-files", "--stage"]),
        index,
        "the index is untouched"
    );

    // Committing asks first (no rule), changing nothing.
    let asked: SessionReviewCommitResult = ok(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "Session work"}),
    )
    .await;
    assert!(asked.needs_confirmation && !asked.committed);
    assert_eq!(asked.files, ["a.txt", "new.txt"]);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);

    // Confirmed, it commits the files the session changed as they now are; a file the user
    // changed between turns is not among them.
    std::fs::write(dir.join("user.txt"), "changed by the user before\n").unwrap();
    let committed: SessionReviewCommitResult = ok(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "Session work", "confirmed": true}),
    )
    .await;
    assert!(committed.committed);
    let new_head = git(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(committed.commit.as_deref(), Some(new_head.as_str()));
    assert_eq!(git(&dir, &["log", "-1", "--format=%s"]), "Session work");
    assert_eq!(
        git(&dir, &["show", "--name-only", "--format=", "HEAD"]),
        "a.txt\nnew.txt"
    );
    assert_eq!(
        git(&dir, &["show", "HEAD:a.txt"]),
        BEFORE.replace("\n2\n", "\nTWO\n").trim()
    );
    assert!(
        git(&dir, &["status", "--porcelain"]).contains("user.txt"),
        "the user's change is left uncommitted"
    );

    // A pull request asks first too (or, without gh, only shows the commands). A tag named
    // like the branch does not change the branch's name.
    git(&dir, &["tag", "main"]);
    let pr: SessionReviewPullRequestResult = ok(
        &mut connection,
        "session.review_pull_request",
        json!({"session_id": id, "repo": root, "title": "Session work", "body": "x'; calc; 'y"}),
    )
    .await;
    assert!(!pr.opened);
    assert_eq!(pr.branch, "main");
    assert!(
        pr.command
            .contains("git push --recurse-submodules=no -u origin -- refs/heads/main")
    );
    assert!(
        pr.command
            .contains("gh pr create --head main --title 'Session work' --body-file ")
    );
    assert!(
        !pr.command.contains("calc"),
        "the body is in a file, not the command"
    );
}

/// Sends `text` to a new session in `dir` and waits for its turn to end.
async fn turn(state: &Arc<DaemonState>, dir: &Path, text: &str) -> String {
    let (session, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let mut events = session.subscribe();
    let mut announced = state.announcements();
    session.send(text.into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        if let SessionEvent::TurnCompleted { .. } = event.event
            && event.agent_id == ROOT_AGENT
        {
            break;
        }
    }
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(20), announced.recv())
            .await
            .expect("a checkpoint within 20 s")
            .unwrap();
        if notification.method == "session.checkpoint" {
            break;
        }
    }
    session.id().to_string()
}

#[tokio::test]
async fn paths_are_literal_so_a_glob_named_file_commits_only_itself() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("allow"));
    let mut connection = connect(&state).await;
    let id = turn(&state, &dir, "glob").await;
    // The user's edit to a.txt would match the pattern `[ab].txt`.
    std::fs::write(dir.join("a.txt"), "the user's\n").unwrap();
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    let committed: SessionReviewCommitResult = ok(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "Glob"}),
    )
    .await;
    assert!(committed.committed);
    assert_eq!(
        git(&dir, &["show", "--name-only", "--format=", "HEAD"]),
        "[ab].txt"
    );
    assert!(git(&dir, &["status", "--porcelain"]).contains("a.txt"));
    assert_eq!(
        git(&dir, &["log", "-1", "--format=%an <%ae>"]),
        "t <t@example.com>"
    );
    assert_eq!(
        git(&dir, &["log", "-1", "--format=%B"]),
        "Glob\n\nCo-authored-by: Qwen 4 <qwen-4@imperium.invalid>"
    );
}

#[tokio::test]
async fn a_repositorys_own_config_that_would_run_programs_is_refused() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("allow"));
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let params = json!({"session_id": id, "repo": root, "message": "x"});
    // A filter driver in the repository's own config.
    git(&dir, &["config", "filter.evil.clean", "touch marker"]);
    let refused = call(&mut connection, "session.review_commit", params.clone()).await;
    assert!(refused.unwrap_err().contains("filter.evil.clean"));
    git(&dir, &["config", "--unset", "filter.evil.clean"]);
    // SSH signing whose key comes from a command the repository names.
    git(&dir, &["config", "gpg.format", "ssh"]);
    git(&dir, &["config", "commit.gpgSign", "true"]);
    git(
        &dir,
        &["config", "gpg.ssh.defaultKeyCommand", "touch marker"],
    );
    let refused = call(&mut connection, "session.review_commit", params).await;
    let message = refused.unwrap_err();
    assert!(message.contains("gpg.ssh.defaultkeycommand"), "{message}");
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
    assert!(!dir.join("marker").exists());
}

/// A commit that git itself rejects leaves the index as it was: the files `git add` staged for
/// the commit are unstaged again, new files included.
#[tokio::test]
async fn a_failed_commit_leaves_the_index_as_it_was() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("allow"));
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    // The user had staged part of a session file (staged, then changed again: `MM`).
    git(&dir, &["add", "a.txt"]);
    let mut text = read(dir.join("a.txt"));
    text.push_str("added after staging\n");
    std::fs::write(dir.join("a.txt"), text).unwrap();
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let index = git(&dir, &["ls-files", "--stage"]);
    let status = git(&dir, &["status", "--porcelain"]);
    assert!(status.contains("MM a.txt"), "{status}");
    // An invalid cleanup mode is refused by `git commit` itself, after the files are staged,
    // whatever the identity or environment (so this does not depend on the machine's config).
    git(&dir, &["config", "commit.cleanup", "bogus"]);
    let failed = call(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "x"}),
    )
    .await;
    let message = failed.unwrap_err();
    assert!(message.contains("cleanup"), "{message}");
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&dir, &["ls-files", "--stage"]),
        index,
        "nothing stays staged"
    );
    assert_eq!(git(&dir, &["status", "--porcelain"]), status);
    assert!(dir.join("new.txt").exists(), "the files are untouched");
}

/// The same on an unborn branch, where the repository has no commit and, with nothing staged, no
/// index file: the index that `git add` made is removed again.
#[tokio::test]
async fn a_failed_commit_on_an_unborn_branch_leaves_no_index() {
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path().to_path_buf();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.email", "t@example.com"]);
    git(&dir, &["config", "user.name", "t"]);
    git(&dir, &["config", "commit.gpgsign", "false"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("a.txt"), BEFORE).unwrap();
    let index = dir.join(".git").join("index");
    assert!(!index.exists(), "a fresh repository has no index file");
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("allow"));
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    git(&dir, &["config", "commit.cleanup", "bogus"]);
    let failed = call(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "x"}),
    )
    .await;
    let message = failed.unwrap_err();
    assert!(message.contains("cleanup"), "{message}");
    assert!(
        !message.contains("could not be put back"),
        "the restore worked: {message}"
    );
    assert!(!index.exists(), "the index git made for the commit is gone");
    let status = git(&dir, &["status", "--porcelain"]);
    assert!(
        status.contains("?? "),
        "everything is untracked again: {status}"
    );
    assert!(dir.join("new.txt").exists(), "the files are untouched");
}

/// A stand-in for `gh` that records that it ran.
fn fake_gh(dir: &Path) -> (PathBuf, PathBuf) {
    let log = dir.join("gh-ran");
    #[cfg(windows)]
    let gh = {
        let gh = dir.join("gh.cmd");
        std::fs::write(
            &gh,
            format!(
                "@echo off\r\necho ran> \"{}\"\r\necho https://example.com/pr/1\r\n",
                log.display()
            ),
        )
        .unwrap();
        gh
    };
    #[cfg(not(windows))]
    let gh = {
        use std::os::unix::fs::PermissionsExt;
        let gh = dir.join("gh");
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\necho ran > '{}'\necho https://example.com/pr/1\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        gh
    };
    (gh, log)
}

#[tokio::test]
async fn pull_requests_follow_the_rules_and_refuse_repository_transports() {
    let tools = tempfile::tempdir().unwrap();
    let (gh, log) = fake_gh(tools.path());
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);

    // Denied: nothing runs.
    let repo = repository();
    let dir = repo.path().to_path_buf();
    git(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_with(home.path(), &url, &[("open_pull_request", "deny")]);
    state.use_gh(gh.clone());
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    let params = json!({"session_id": id, "repo": root, "title": "PR", "confirmed": true});
    let denied = call(&mut connection, "session.review_pull_request", params).await;
    assert!(denied.unwrap_err().contains("denies open_pull_request"));
    assert!(!log.exists());

    // Allowed: the repository's own transport settings are refused before any push.
    let repo = repository();
    let dir = repo.path().to_path_buf();
    git(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_with(home.path(), &url, &[("open_pull_request", "allow")]);
    state.use_gh(gh.clone());
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    let params = json!({"session_id": id, "repo": root, "title": "PR"});
    for (key, value) in [
        ("core.sshCommand", "touch marker"),
        ("protocol.ext.allow", "always"),
        ("http.sslVerify", "false"),
        ("remote.origin.proxy", "http://127.0.0.1:9"),
    ] {
        git(&dir, &["config", key, value]);
        let refused = call(
            &mut connection,
            "session.review_pull_request",
            params.clone(),
        )
        .await;
        let message = refused.unwrap_err();
        assert!(message.contains(&key.to_lowercase()), "{message}");
        git(&dir, &["config", "--unset", key]);
    }
    // Without them the push runs, with network transports only: a local `file` origin is
    // refused, so gh never runs either.
    let failed = call(&mut connection, "session.review_pull_request", params).await;
    let message = failed.unwrap_err();
    assert!(message.contains("file"), "{message}");
    assert!(!log.exists());
    assert!(!dir.join("marker").exists());
    assert_eq!(
        git(origin.path(), &["for-each-ref"]),
        "",
        "nothing was pushed"
    );
}

#[tokio::test]
async fn nothing_changes_while_a_turn_runs() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("allow"));
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let session = state.session(&id).unwrap();
    let mut events = session.subscribe();
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    session.send("slow".into()).unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let SessionEvent::TurnStarted { .. } = event.event {
            break;
        }
    }
    let commit = call(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "x"}),
    )
    .await;
    assert!(commit.unwrap_err().contains("a turn is running"));
    let hunk = call(
        &mut connection,
        "session.review_hunk",
        json!({"session_id": id, "since": 1, "repo": root, "path": "new.txt",
               "hunk": "file:x", "action": "reject"}),
    )
    .await;
    assert!(hunk.unwrap_err().contains("a turn is running"));
    assert!(dir.join("new.txt").exists());
}

#[tokio::test]
async fn permission_rules_deny_or_allow_commits() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("deny"));
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let head = git(&dir, &["rev-parse", "HEAD"]);
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    let denied = call(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "x", "confirmed": true}),
    )
    .await;
    assert!(denied.unwrap_err().contains("denies git_commit"));
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);

    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url, Some("allow"));
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    // Push-time settings (a protocol version, a credential helper) do not block a commit.
    git(&dir, &["config", "protocol.version", "2"]);
    git(&dir, &["config", "credential.helper", "store"]);
    let committed: SessionReviewCommitResult = ok(
        &mut connection,
        "session.review_commit",
        json!({"session_id": id, "repo": root, "message": "Allowed"}),
    )
    .await;
    assert!(committed.committed, "an allow rule commits without asking");
    assert_eq!(
        git(&dir, &["show", "--name-only", "--format=", "HEAD"]),
        "a.txt\nb.txt\nnew.txt"
    );
}

/// A repository holding a submodule whose own config would run a program (the superproject asks
/// to push submodules on demand) is reviewed and a pull request is attempted without that
/// program running. The push itself is never run against the submodule (`--recurse-submodules=no`,
/// covered by the `push_args` unit test); this test does not reach that path, it guards the rest.
#[tokio::test]
async fn a_submodule_with_a_hostile_config_does_not_run_during_review() {
    let tools = tempfile::tempdir().unwrap();
    let (gh, _log) = fake_gh(tools.path());
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    git(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            &origin.path().display().to_string(),
        ],
    );
    // A submodule with an unpushed commit, whose own config runs a program to reach its remote.
    let upstream = tempfile::tempdir().unwrap();
    git(upstream.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(upstream.path().join("s.txt"), "s\n").unwrap();
    git(upstream.path(), &["add", "."]);
    git(upstream.path(), &["commit", "-q", "-m", "s"]);
    let upstream_path = upstream.path().display().to_string();
    git(
        &dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &upstream_path,
            "sub",
        ],
    );
    git(&dir, &["commit", "-q", "-m", "sub"]);
    let sub = dir.join("sub");
    let home = tempfile::tempdir().unwrap();
    let marker = home.path().join("submodule-ran");
    let touch = format!(
        "touch '{}'",
        marker.display().to_string().replace('\\', "/")
    );
    git(&sub, &["config", "core.sshCommand", &touch]);
    git(
        &sub,
        &["remote", "set-url", "origin", "ssh://example.invalid/sub"],
    );
    std::fs::write(sub.join("s.txt"), "unpushed\n").unwrap();
    git(&sub, &["commit", "-q", "-am", "unpushed"]);
    git(&dir, &["commit", "-q", "-am", "bump sub"]);
    git(&dir, &["config", "push.recurseSubmodules", "on-demand"]);

    let url = serve(dir.clone()).await;
    let state = daemon_with(home.path(), &url, &[("open_pull_request", "allow")]);
    state.use_gh(gh);
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();
    let _ = call(
        &mut connection,
        "session.review_pull_request",
        json!({"session_id": id, "repo": root, "title": "PR"}),
    )
    .await;
    assert!(!marker.exists(), "the submodule's config did not run");
}

/// `session.review_pull_request` pushes the branch, which updates a pull request already bound on
/// it: GitHub's auto-merge is turned off before that push, and the push does not happen when
/// that cannot be done.
#[tokio::test]
async fn a_push_for_a_bound_pull_request_turns_its_auto_merge_off_first() {
    use imperium_github::{AutoMerge, GitHub, HttpGitHub, MergeMethod, StaticToken};

    let tools = tempfile::tempdir().unwrap();
    let (gh, log) = fake_gh(tools.path());
    let repo = repository();
    let dir = repo.path().to_path_buf();
    git(
        &dir,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    // Nothing is pushed to GitHub: the push goes to a port nobody listens on.
    git(
        &dir,
        &[
            "config",
            "remote.origin.pushurl",
            "ssh://127.0.0.1:1/owner/repo.git",
        ],
    );
    let model = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon_with(home.path(), &model, &[("open_pull_request", "allow")]);
    state.use_gh(gh);
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let root =
        ok::<SessionReviewResult>(&mut connection, "session.review", json!({"session_id": id}))
            .await
            .repos[0]
            .clone();

    const TOKEN: &str = "ghp_REVIEWPUSHSENTINEL0123456789abcdef";
    let fake = imperium_github_fake::FakeGithub::start(TOKEN).await;
    fake.add_repo("owner/repo");
    fake.add_pr("owner/repo", 7, "Add the thing", "main", "abc123");
    let github = || HttpGitHub::new(&fake.url(), Arc::new(StaticToken::new(TOKEN))).unwrap();
    state.pr_monitor().attach(Arc::new(github()));
    state
        .pr_monitor()
        .bind_opened(&state, &id, "https://github.com/owner/repo/pull/7")
        .unwrap();
    let enable = AutoMerge::Enable {
        method: MergeMethod::Squash,
        expected_head_oid: "abc123".into(),
    };
    github()
        .set_auto_merge("owner/repo", 7, &enable)
        .await
        .unwrap();

    // A status it cannot read: the push is refused before it starts.
    fake.fail_next(500);
    let params = json!({"session_id": id, "repo": root, "title": "PR"});
    let refused = call(
        &mut connection,
        "session.review_pull_request",
        params.clone(),
    )
    .await;
    let message = refused.unwrap_err();
    assert!(
        message.contains("could not check whether auto-merge is on"),
        "{message}"
    );
    assert!(fake.pr("owner/repo", 7).auto_merge.is_some());

    // Readable: auto-merge goes off, then the push is tried (and fails to connect).
    let failed = call(&mut connection, "session.review_pull_request", params).await;
    let message = failed.unwrap_err();
    assert!(
        !message.contains("auto-merge"),
        "the push was the failure: {message}"
    );
    let operations: Vec<String> = fake
        .mutations()
        .into_iter()
        .map(|(operation, _)| operation)
        .collect();
    assert_eq!(operations, ["EnableAutoMerge", "DisableAutoMerge"]);
    assert!(fake.pr("owner/repo", 7).auto_merge.is_none());
    assert!(!log.exists(), "gh never ran");
}
