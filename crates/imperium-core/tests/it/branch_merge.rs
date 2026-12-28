//! Merging a branch back (`session.merge`): a branch made with a worktree of its own is merged
//! three ways into the files of the session it was branched from. Nothing is written when any
//! file conflicts or a secret file would change, a checkpoint of the source comes first so a
//! rewind undoes the merge, and the source is told.

use crate::common::events::replies;

use crate::common::events::after_turns;

use crate::common::config::fake_daemon_with_settings as daemon;
use crate::common::git::unsigned as git;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_memory::overlay::{Overlay, Waiting};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::methods::{SessionBranchResult, SessionMergeResult};
use imperium_protocol::session::{SessionEvent, SessionStatus};
use serde_json::{Value, json};

/// A model that answers `seen:<user messages in the conversation>:<model>`; a message that
/// holds `slow` is answered after three seconds.
async fn serve() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        let users = messages.iter().filter(|m| m["role"] == "user").count();
        let slow = messages
            .iter()
            .any(|m| m["role"] == "user" && m["content"].to_string().contains("slow"));
        if slow {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        let model = body["model"].as_str().unwrap_or_default();
        let chunk = json!({"choices": [{"delta": {"content": format!("seen:{users}:{model}")}}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    let handled = crate::common::rpc::request(connection, 1, method, params);
    let response: Response = match (handled.response, handled.deferred) {
        (Some(response), _) => response,
        (None, Some(deferred)) => tokio::time::timeout(Duration::from_secs(60), deferred)
            .await
            .expect("a reply within 60 s"),
        (None, None) => panic!("no reply to {method}"),
    };
    match response.outcome {
        Outcome::Result(value) => Ok(value),
        Outcome::Error(error) => Err(error.message),
    }
}

async fn connect(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state)).as_desktop_app_for_tests();
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}}),
    )
    .await
    .unwrap();
    connection
}

/// Every file under `dir` but git's own, by path.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path.strip_prefix(root).unwrap();
                out.insert(
                    relative.to_string_lossy().replace('\\', "/"),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn text(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap()
}

/// Commits everything in the branch's worktree, bytes as they are: only a branch's committed
/// state is merged.
fn commit(dir: &Path) {
    git(dir, &["-c", "core.autocrlf=false", "add", "-A"]);
    git(
        dir,
        &[
            "-c",
            "core.autocrlf=false",
            "commit",
            "-q",
            "-m",
            "branch work",
        ],
    );
}

/// A repository with `a.txt`, `b.txt`, `c.txt` and a tracked `.env`, a session on it that has
/// finished one turn, and a branch of that session with a worktree of its own.
struct World {
    state: Arc<DaemonState>,
    connection: Connection,
    home: tempfile::TempDir,
    _repo: tempfile::TempDir,
    source_dir: PathBuf,
    source: String,
    branch: String,
    branch_dir: PathBuf,
}

async fn world() -> World {
    world_with("").await
}

/// [`world`], with `extra` added to the daemon's config.
async fn world_with(extra: &str) -> World {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path().to_path_buf();
    git(&dir, &["init", "-q", "-b", "main"]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), format!("{name} base\n")).unwrap();
    }
    std::fs::write(dir.join(".env"), "TOKEN=base\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "init"]);
    let state = daemon(home.path(), &url, extra);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let source = session.id().to_string();
    session.send("hello".into()).unwrap();
    after_turns(&state, &source, 1).await;
    let branched: SessionBranchResult = serde_json::from_value(
        call(
            &mut connection,
            "session.branch",
            json!({"session_id": source, "worktree": true, "title": "Try B"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(branched.worktree);
    let summary = state.summary(&state.session(&branched.session_id).unwrap());
    let branch_dir = PathBuf::from(&summary.worktrees[0].path);
    World {
        state,
        connection,
        home,
        _repo: repo,
        source_dir: dir,
        source,
        branch: branched.session_id,
        branch_dir,
    }
}

impl World {
    async fn merge(&mut self, params: Value) -> Result<SessionMergeResult, String> {
        call(&mut self.connection, "session.merge", params)
            .await
            .map(|value| serde_json::from_value(value).unwrap())
    }

    async fn merge_branch(&mut self, extra: Value) -> Result<SessionMergeResult, String> {
        let mut params = json!({"session_id": self.branch});
        for (key, value) in extra.as_object().cloned().unwrap_or_default() {
            params[key] = value;
        }
        self.merge(params).await
    }
}

#[tokio::test]
async fn a_clean_merge_writes_the_branchs_changes_keeps_the_sources_own_and_a_rewind_undoes_it() {
    let mut world = world().await;
    let (source_dir, branch_dir) = (world.source_dir.clone(), world.branch_dir.clone());
    // The source has uncommitted work of its own; the branch edits, adds and deletes.
    std::fs::write(source_dir.join("b.txt"), "b source\n").unwrap();
    std::fs::write(branch_dir.join("a.txt"), "a branch\n").unwrap();
    std::fs::write(branch_dir.join("new.txt"), "new in the branch\n").unwrap();
    std::fs::remove_file(branch_dir.join("c.txt")).unwrap();
    commit(&branch_dir);
    let before = files(&source_dir);

    // A dry run says what would happen and writes nothing.
    let dry = world.merge_branch(json!({"dry_run": true})).await.unwrap();
    assert!(!dry.merged && dry.checkpoint.is_none() && dry.nothing_to_merge.is_none());
    assert_eq!(dry.repos.len(), 1);
    assert_eq!(dry.repos[0].changed, ["a.txt", "c.txt", "new.txt"]);
    assert!(dry.repos[0].conflicts.is_empty() && dry.repos[0].skipped_secrets.is_empty());
    assert_eq!(files(&source_dir), before, "a dry run writes nothing");

    let merged = world.merge_branch(json!({})).await.unwrap();
    assert!(merged.merged, "{merged:?}");
    let checkpoint = merged.checkpoint.expect("a checkpoint was taken first");
    assert!(!merged.archived);
    assert_eq!(text(&source_dir, "a.txt"), "a branch\n");
    assert_eq!(text(&source_dir, "new.txt"), "new in the branch\n");
    assert!(!source_dir.join("c.txt").exists());
    assert_eq!(
        text(&source_dir, "b.txt"),
        "b source\n",
        "the source's own uncommitted edit stays"
    );
    assert_eq!(
        text(&branch_dir, "a.txt"),
        "a branch\n",
        "the branch is left as it was"
    );
    // HEAD, the index and the branches of the source are untouched.
    assert_eq!(
        git(&source_dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "main"
    );
    assert!(
        git(&source_dir, &["diff", "--cached", "--name-only"]).is_empty(),
        "nothing was staged"
    );

    // The source was told: a notice in its journal, and a report its next turn starts with.
    let session = world.state.session(&world.source).unwrap();
    let (history, _) = session.subscribe_with_history();
    let notice = history.iter().find_map(|event| match &event.event {
        SessionEvent::Notice { message } if message.starts_with("Merged branch") => {
            Some(message.clone())
        }
        _ => None,
    });
    assert_eq!(notice.as_deref(), Some("Merged branch Try B: 3 files"));
    session.send("what changed".into()).unwrap();
    let history = after_turns(&world.state, &world.source, 2).await;
    assert_eq!(
        replies(&history).last().map(String::as_str),
        Some("seen:3:m"),
        "the report is a third user message in the conversation"
    );

    // Rewinding the files to the merge's checkpoint puts the source back. The turn's end is
    // reported before its checkpoint bookkeeping is done, so a rewind straight after it can
    // still find the turn running.
    let rewind = json!({"session_id": world.source, "checkpoint": checkpoint, "mode": "files"});
    let mut tries = 0;
    loop {
        match call(&mut world.connection, "session.rewind", rewind.clone()).await {
            Ok(_) => break,
            Err(error) if error.contains("a turn is running") && tries < 100 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(error) => panic!("the rewind failed: {error}"),
        }
    }
    assert_eq!(files(&source_dir), before);
}

#[tokio::test]
async fn a_conflict_writes_nothing_and_leaves_every_source_file_as_it_was() {
    let mut world = world().await;
    let (source_dir, branch_dir) = (world.source_dir.clone(), world.branch_dir.clone());
    std::fs::write(source_dir.join("a.txt"), "a source\n").unwrap();
    std::fs::write(branch_dir.join("a.txt"), "a branch\n").unwrap();
    // A change that would merge cleanly, which must not be written either.
    std::fs::write(branch_dir.join("c.txt"), "c branch\n").unwrap();
    commit(&branch_dir);
    let before = files(&source_dir);
    let checkpoints_before = call(
        &mut world.connection,
        "session.checkpoints",
        json!({"session_id": world.source}),
    )
    .await
    .unwrap();

    let result = world.merge_branch(json!({})).await.unwrap();
    assert!(!result.merged && result.checkpoint.is_none());
    assert_eq!(result.repos[0].conflicts, ["a.txt"]);
    assert_eq!(files(&source_dir), before, "every file is byte-identical");
    assert_eq!(
        call(
            &mut world.connection,
            "session.checkpoints",
            json!({"session_id": world.source}),
        )
        .await
        .unwrap(),
        checkpoints_before,
        "no checkpoint was taken"
    );
}

#[tokio::test]
async fn a_changed_secret_file_stops_the_merge_and_is_listed() {
    let mut world = world().await;
    let (source_dir, branch_dir) = (world.source_dir.clone(), world.branch_dir.clone());
    std::fs::write(branch_dir.join(".env"), "TOKEN=changed\n").unwrap();
    std::fs::write(branch_dir.join("a.txt"), "a branch\n").unwrap();
    commit(&branch_dir);
    let before = files(&source_dir);

    let result = world.merge_branch(json!({})).await.unwrap();
    assert!(!result.merged);
    assert_eq!(result.repos[0].skipped_secrets, [".env"]);
    assert_eq!(result.repos[0].changed, ["a.txt"]);
    assert_eq!(files(&source_dir), before, "nothing was written");
}

#[tokio::test]
async fn a_branch_that_changed_nothing_has_nothing_to_merge() {
    let mut world = world().await;
    let before = files(&world.source_dir);
    let result = world.merge_branch(json!({})).await.unwrap();
    assert!(!result.merged && result.nothing_to_merge.is_some());
    assert!(result.checkpoint.is_none());
    assert_eq!(files(&world.source_dir), before);
}

#[tokio::test]
async fn a_branch_on_its_sources_folders_has_nothing_to_merge() {
    let mut world = world().await;
    let shared: SessionBranchResult = serde_json::from_value(
        call(
            &mut world.connection,
            "session.branch",
            json!({"session_id": world.source}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(!shared.worktree);
    let result = world
        .merge(json!({"session_id": shared.session_id}))
        .await
        .unwrap();
    assert!(!result.merged && result.repos.is_empty());
    let reason = result.nothing_to_merge.expect("it says why");
    assert!(reason.contains("same folders"), "{reason}");
}

#[tokio::test]
async fn a_merge_is_refused_while_a_turn_runs_in_either_session() {
    let mut world = world().await;
    std::fs::write(world.branch_dir.join("a.txt"), "a branch\n").unwrap();
    let before = files(&world.source_dir);
    for running in [world.branch.clone(), world.source.clone()] {
        let session = world.state.session(&running).unwrap();
        session.send("slow".into()).unwrap();
        for _ in 0..100 {
            if session.status().0 == SessionStatus::Working {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let refused = world.merge_branch(json!({})).await.unwrap_err();
        assert!(refused.contains("a turn is running"), "{refused}");
        assert_eq!(files(&world.source_dir), before);
        // Let it end before the next try.
        after_turns(&world.state, &running, 2).await;
    }
}

#[tokio::test]
async fn a_merge_is_refused_for_an_archived_source_and_for_a_session_that_is_no_branch() {
    let mut world = world().await;
    let plain = world
        .merge(json!({"session_id": world.source}))
        .await
        .unwrap_err();
    assert!(plain.contains("not branched"), "{plain}");
    let missing = world
        .merge(json!({"session_id": "nope"}))
        .await
        .unwrap_err();
    assert!(missing.contains("no running session"), "{missing}");

    world.state.archive(&world.source).unwrap();
    let refused = world.merge_branch(json!({})).await.unwrap_err();
    assert!(refused.contains("archived"), "{refused}");
}

#[tokio::test]
async fn the_branch_point_survives_an_archive_and_a_branch_without_one_is_refused() {
    let mut world = world().await;
    std::fs::write(world.branch_dir.join("a.txt"), "a branch\n").unwrap();
    commit(&world.branch_dir);
    world.state.archive(&world.branch).unwrap();
    world.state.unarchive(&world.branch).unwrap();
    let dry = world.merge_branch(json!({"dry_run": true})).await.unwrap();
    assert_eq!(dry.repos[0].changed, ["a.txt"], "the base was kept");

    // A branch recorded before merging was possible has no base.
    world.state.archive(&world.branch).unwrap();
    let meta = imperium_config::Paths::under(world.home.path())
        .data_dir()
        .join("sessions")
        .join(format!("{}.meta.json", world.branch));
    let mut record: Value = serde_json::from_str(&std::fs::read_to_string(&meta).unwrap()).unwrap();
    assert!(record["base"].is_array(), "the base is in the record");
    record.as_object_mut().unwrap().remove("base");
    std::fs::write(&meta, record.to_string()).unwrap();
    world.state.unarchive(&world.branch).unwrap();
    let refused = world.merge_branch(json!({})).await.unwrap_err();
    assert!(refused.contains("before merging was possible"), "{refused}");
}

#[tokio::test]
async fn archiving_the_branch_after_a_merge_and_deleting_it_removes_its_branch_point() {
    let mut world = world().await;
    std::fs::write(world.branch_dir.join("a.txt"), "a branch\n").unwrap();
    commit(&world.branch_dir);
    let refs = |dir: &Path| git(dir, &["for-each-ref", "refs/imperium/branches"]);
    assert!(
        refs(&world.source_dir).contains(&world.branch),
        "the base is kept on a ref"
    );

    let merged = world
        .merge_branch(json!({"archive_branch": true}))
        .await
        .unwrap();
    assert!(merged.merged && merged.archived, "{merged:?}");
    assert!(world.state.session(&world.branch).is_none());
    assert_eq!(text(&world.source_dir, "a.txt"), "a branch\n");

    world.state.delete_session(&world.branch, true).unwrap();
    assert!(
        refs(&world.source_dir).is_empty(),
        "the ref went with the branch"
    );
}

#[tokio::test]
async fn the_worktrees_pane_refuses_to_merge_a_branch_with_uncommitted_changes() {
    let mut world = world_with("[worktrees]\ncleanup = \"on-merge\"\n").await;
    std::fs::write(world.branch_dir.join("a.txt"), "a branch\n").unwrap();
    let before = files(&world.source_dir);

    // The pane's merge of the branch's worktree goes through `session.merge`: refused, naming
    // the file, dry run included, and nothing is written, archived or removed.
    for dry_run in [true, false] {
        let refused = call(
            &mut world.connection,
            "worktrees.merge",
            json!({"path": world.branch_dir, "dry_run": dry_run, "archive_branch": true}),
        )
        .await
        .unwrap_err();
        assert!(
            refused.contains("uncommitted") && refused.contains("a.txt"),
            "{refused}"
        );
    }
    assert_eq!(files(&world.source_dir), before);
    assert!(world.state.session(&world.branch).is_some(), "not archived");
    assert_eq!(text(&world.branch_dir, "a.txt"), "a branch\n");

    // Committed, it merges.
    git(&world.branch_dir, &["commit", "-q", "-am", "branch work"]);
    let merged = call(
        &mut world.connection,
        "worktrees.merge",
        json!({"path": world.branch_dir}),
    )
    .await
    .unwrap();
    assert_eq!(merged["merge"]["merged"], true, "{merged}");
    assert_eq!(text(&world.source_dir, "a.txt"), "a branch\n");
}

#[tokio::test]
async fn a_rename_a_binary_file_and_a_crlf_file_merge_byte_for_byte() {
    let mut world = world().await;
    let (source_dir, branch_dir) = (world.source_dir.clone(), world.branch_dir.clone());
    let moved = std::fs::read(branch_dir.join("b.txt")).unwrap();
    std::fs::rename(branch_dir.join("b.txt"), branch_dir.join("renamed.txt")).unwrap();
    let binary: Vec<u8> = vec![0, 159, 146, 150, 0xff, 0xfe, b'\r', b'\n', 0, 7];
    std::fs::write(branch_dir.join("image.bin"), &binary).unwrap();
    std::fs::write(branch_dir.join("crlf.txt"), "one\r\ntwo\r\n").unwrap();
    commit(&branch_dir);
    // The source's own edit elsewhere stays.
    std::fs::write(source_dir.join("a.txt"), "a source\n").unwrap();

    let merged = world.merge_branch(json!({})).await.unwrap();
    assert!(merged.merged, "{merged:?}");
    assert_eq!(
        merged.repos[0].changed,
        ["b.txt", "crlf.txt", "image.bin", "renamed.txt"]
    );
    assert!(!source_dir.join("b.txt").exists());
    assert_eq!(
        std::fs::read(source_dir.join("renamed.txt")).unwrap(),
        moved
    );
    assert_eq!(std::fs::read(source_dir.join("image.bin")).unwrap(), binary);
    assert_eq!(
        std::fs::read(source_dir.join("crlf.txt")).unwrap(),
        b"one\r\ntwo\r\n"
    );
    assert_eq!(text(&source_dir, "a.txt"), "a source\n");
}

#[tokio::test]
async fn an_ignored_file_where_the_branch_adds_one_is_a_conflict_and_is_kept() {
    let mut world = world().await;
    let (source_dir, branch_dir) = (world.source_dir.clone(), world.branch_dir.clone());
    // The source ignores `out/` and has a file there no snapshot sees; the branch adds one.
    std::fs::write(source_dir.join(".gitignore"), "out/\n").unwrap();
    std::fs::create_dir_all(source_dir.join("out")).unwrap();
    std::fs::write(source_dir.join("out/log.txt"), "the source's own\n").unwrap();
    std::fs::create_dir_all(branch_dir.join("out")).unwrap();
    std::fs::write(branch_dir.join("out/log.txt"), "the branch's\n").unwrap();
    std::fs::write(branch_dir.join("a.txt"), "a branch\n").unwrap();
    commit(&branch_dir);
    let before = files(&source_dir);

    let dry = world.merge_branch(json!({"dry_run": true})).await.unwrap();
    assert_eq!(dry.repos[0].conflicts, ["out/log.txt"], "{dry:?}");
    let result = world.merge_branch(json!({})).await.unwrap();
    assert!(!result.merged && result.checkpoint.is_none(), "{result:?}");
    assert_eq!(result.repos[0].conflicts, ["out/log.txt"]);
    assert_eq!(files(&source_dir), before, "nothing was written");
    assert_eq!(text(&source_dir, "out/log.txt"), "the source's own\n");
}

#[tokio::test]
async fn a_source_without_checkpoints_is_refused_even_in_a_dry_run() {
    let mut world = world_with("[sessions]\ncheckpoints = false\n").await;
    std::fs::write(world.branch_dir.join("a.txt"), "a branch\n").unwrap();
    let before = files(&world.source_dir);
    for dry_run in [true, false] {
        let refused = world
            .merge_branch(json!({"dry_run": dry_run}))
            .await
            .unwrap_err();
        assert!(refused.contains("keeps no checkpoints"), "{refused}");
    }
    assert_eq!(files(&world.source_dir), before);
}

#[tokio::test]
async fn a_branch_with_uncommitted_changes_is_refused_until_they_are_committed() {
    let mut world = world().await;
    let (source_dir, branch_dir) = (world.source_dir.clone(), world.branch_dir.clone());
    let listed = json!({"session_id": world.source});
    let checkpoints_before = call(&mut world.connection, "session.checkpoints", listed.clone())
        .await
        .unwrap();
    // A tracked edit, a staged change and an untracked file, each enough on its own.
    std::fs::write(branch_dir.join("a.txt"), "a branch\n").unwrap();
    std::fs::write(branch_dir.join("b.txt"), "b staged\n").unwrap();
    git(&branch_dir, &["add", "b.txt"]);
    std::fs::write(branch_dir.join("new.txt"), "untracked\n").unwrap();
    // After the branch's edits: its worktree is inside the source's folder.
    let before = files(&source_dir);
    for dry_run in [true, false] {
        let refused = world
            .merge_branch(json!({"dry_run": dry_run}))
            .await
            .unwrap_err();
        assert!(refused.contains("uncommitted changes"), "{refused}");
        assert!(refused.contains("commit them"), "{refused}");
        for name in ["a.txt", "b.txt", "new.txt"] {
            assert!(refused.contains(name), "{name} is named: {refused}");
        }
    }
    assert_eq!(files(&source_dir), before, "nothing was written");
    assert_eq!(
        call(&mut world.connection, "session.checkpoints", listed)
            .await
            .unwrap(),
        checkpoints_before,
        "no checkpoint was taken"
    );

    // Committed, the branch's committed state is merged.
    commit(&branch_dir);
    let merged = world.merge_branch(json!({})).await.unwrap();
    assert!(merged.merged, "{merged:?}");
    assert_eq!(merged.repos[0].changed, ["a.txt", "b.txt", "new.txt"]);
    assert_eq!(text(&source_dir, "b.txt"), "b staged\n");
    assert_eq!(text(&source_dir, "new.txt"), "untracked\n");
}

/// The shared text of the global memory `name`, if there is one.
fn shared(world: &World, name: &str) -> Option<String> {
    std::fs::read_to_string(shared_path(world, name)).ok()
}

fn shared_path(world: &World, name: &str) -> PathBuf {
    let data = world.home.path().join("data");
    data.join("memory")
        .join("global")
        .join(format!("{name}.md"))
}

fn overlay(world: &World, session: &str) -> Overlay {
    Overlay::new(&world.home.path().join("data"), session)
}

/// Leaves a new global memory waiting with `session`.
fn wait(world: &World, session: &str) {
    overlay(world, session)
        .put(Waiting {
            section: false,
            name: "shell".into(),
            base: None,
            text: Some("the branch's\n".into()),
        })
        .unwrap();
}

#[tokio::test]
async fn a_merge_applies_waiting_memory_with_the_files_and_a_dry_run_does_not() {
    let mut world = world().await;
    std::fs::write(world.branch_dir.join("a.txt"), "a branch\n").unwrap();
    commit(&world.branch_dir);
    wait(&world, &world.branch);

    let dry = world.merge_branch(json!({"dry_run": true})).await.unwrap();
    assert!(!dry.merged, "{dry:?}");
    assert_eq!(shared(&world, "shell"), None);
    assert_eq!(overlay(&world, &world.branch).list().len(), 1);

    assert!(world.merge_branch(json!({})).await.unwrap().merged);
    assert_eq!(shared(&world, "shell").as_deref(), Some("the branch's\n"));
    assert!(overlay(&world, &world.branch).list().is_empty());
}

#[tokio::test]
async fn a_conflicting_blocked_or_uncommitted_merge_leaves_memory_waiting() {
    for (name, source, branch, committed) in [
        ("a.txt", Some("source\n"), "branch\n", true),
        (".env", None, "TOKEN=branch\n", true),
        ("a.txt", None, "branch\n", false),
    ] {
        let mut world = world().await;
        if let Some(source) = source {
            std::fs::write(world.source_dir.join(name), source).unwrap();
        }
        std::fs::write(world.branch_dir.join(name), branch).unwrap();
        if committed {
            commit(&world.branch_dir);
        }
        wait(&world, &world.branch);

        let result = world.merge_branch(json!({})).await;
        assert!(!result.is_ok_and(|result| result.merged), "{name}");
        assert_eq!(shared(&world, "shell"), None, "{name}");
        assert_eq!(overlay(&world, &world.branch).list().len(), 1, "{name}");
    }
}

#[tokio::test]
async fn memory_alone_is_merged_with_no_changed_file_or_no_folder_of_its_own() {
    // A worktree of its own with no changed file.
    let mut world = world().await;
    wait(&world, &world.branch);
    assert!(world.merge_branch(json!({})).await.unwrap().merged);
    assert_eq!(shared(&world, "shell").as_deref(), Some("the branch's\n"));

    // The source's folders.
    std::fs::remove_file(shared_path(&world, "shell")).unwrap();
    let branched: SessionBranchResult = serde_json::from_value(
        call(
            &mut world.connection,
            "session.branch",
            json!({"session_id": world.source}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    wait(&world, &branched.session_id);
    let result = world
        .merge(json!({"session_id": branched.session_id}))
        .await
        .unwrap();
    assert!(result.merged, "{result:?}");
    assert_eq!(shared(&world, "shell").as_deref(), Some("the branch's\n"));
}

#[tokio::test]
async fn memory_changed_since_the_branch_read_it_is_left_as_it_is() {
    let mut world = world().await;
    wait(&world, &world.branch);
    let path = shared_path(&world, "shell");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "someone else's\n").unwrap();

    assert!(!world.merge_branch(json!({})).await.unwrap().merged);
    assert_eq!(shared(&world, "shell").as_deref(), Some("someone else's\n"));
    assert_eq!(overlay(&world, &world.branch).list().len(), 1);
}

#[tokio::test]
async fn archiving_a_branch_keeps_its_waiting_memory_and_deleting_it_drops_it() {
    let world = world().await;
    wait(&world, &world.branch);
    world.state.archive(&world.branch).unwrap();
    assert_eq!(overlay(&world, &world.branch).list().len(), 1);
    world.state.delete_session(&world.branch, true).unwrap();
    assert!(overlay(&world, &world.branch).list().is_empty());
    assert_eq!(shared(&world, "shell"), None);
}

#[tokio::test]
async fn waiting_changes_are_listed_then_applied_or_dropped_by_the_user() {
    let mut world = world().await;
    let branch = world.branch.clone();
    wait(&world, &branch);
    let listed = call(
        &mut world.connection,
        "memory.overlay_list",
        json!({"session_id": branch}),
    )
    .await
    .unwrap();
    assert_eq!(listed["changes"][0]["id"], "entry:shell");

    let missing = json!({"session_id": branch, "id": "entry:other"});
    for method in ["memory.overlay_apply", "memory.overlay_drop"] {
        assert!(
            call(&mut world.connection, method, missing.clone())
                .await
                .is_err()
        );
    }
    let escaping = json!({"session_id": "../x"});
    assert!(
        call(&mut world.connection, "memory.overlay_list", escaping)
            .await
            .is_err()
    );

    let one = json!({"session_id": branch, "id": "entry:shell"});
    let done = call(&mut world.connection, "memory.overlay_apply", one)
        .await
        .unwrap();
    assert_eq!(done["applied"], json!(["shell"]));
    assert_eq!(shared(&world, "shell").as_deref(), Some("the branch's\n"));

    wait(&world, "consolidation");
    let all = json!({"session_id": "consolidation"});
    call(&mut world.connection, "memory.overlay_drop", all)
        .await
        .unwrap();
    assert!(overlay(&world, "consolidation").list().is_empty());
}

#[tokio::test]
async fn an_entrys_history_is_shown_and_an_earlier_text_restored() {
    let mut world = world().await;
    let path = shared_path(&world, "shell");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = json!({"name": "shell"});
    let mut revisions = Vec::new();
    for text in ["first\n", "second\n"] {
        std::fs::write(&path, text).unwrap();
        let history = call(&mut world.connection, "memory.history", target.clone())
            .await
            .unwrap();
        // Newest first.
        revisions.push(history["changes"][0]["rev"].as_str().unwrap().to_string());
    }

    let old = json!({"target": target, "rev": revisions[0]});
    let shown = call(&mut world.connection, "memory.show", old.clone())
        .await
        .unwrap();
    assert_eq!(shown["text"], "first\n");
    call(&mut world.connection, "memory.restore", old)
        .await
        .unwrap();
    assert_eq!(shared(&world, "shell").as_deref(), Some("first\n"));
}
