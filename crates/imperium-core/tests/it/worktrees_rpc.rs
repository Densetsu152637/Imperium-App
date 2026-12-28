//! The Worktrees pane's methods (`worktrees.list`, `.remove`, `.merge`, `.sync`, `.location`): what the list
//! reports for a session's, a writer's and an external worktree, what removing refuses (a writer's
//! worktree while its delegator works, even with force), a writer's branch merged into its
//! delegator with a checkpoint first, syncing with the base line (conflicts write nothing, the
//! user's own edits stay), merging and syncing refused during a turn, `worktrees.cleanup =
//! "on-merge"` and the worktrees an archive's background cleanup keeps. Every call is the user's
//! own: a token holder gets `-32005`.

use crate::common::config::fake_daemon_with_settings as daemon;
use crate::common::git::unsigned as git;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState, GitWriterTrees};
use imperium_protocol::jsonrpc::{Outcome, Response, codes};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent, SessionStatus};
use imperium_tools::WriterTrees;
use serde_json::{Value, json};
use tokio::sync::watch;

/// A model that answers every turn with `done`; a conversation that holds `slow` is answered
/// only while nothing holds it back, so a turn can be caught running.
async fn serve(hold: watch::Receiver<bool>) -> String {
    crate::common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let mut hold = hold.clone();
        async move {
            let slow = body["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|m| m["role"] == "user" && m["content"].to_string().contains("slow"));
            if slow {
                hold.wait_for(|held| !*held).await.unwrap();
            }
            let chunk = json!({"choices": [{"delta": {"content": "done"}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await
}

/// One call, waiting for a deferred answer; the error carries its code.
async fn call_code(
    connection: &mut Connection,
    method: &str,
    params: Value,
) -> Result<Value, (i32, String)> {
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
        Outcome::Error(error) => Err((error.code, error.message)),
    }
}

async fn call(connection: &mut Connection, method: &str, params: Value) -> Result<Value, String> {
    call_code(connection, method, params)
        .await
        .map_err(|(_, message)| message)
}

async fn shake(mut connection: Connection) -> Connection {
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 13}}),
    )
    .await
    .unwrap();
    connection
}

struct World {
    state: Arc<DaemonState>,
    /// The user's own process (the desktop app).
    user: Connection,
    _home: tempfile::TempDir,
    repo: tempfile::TempDir,
    env: String,
    /// A plain session on the repository: the delegator of the writers.
    delegator: String,
    /// While `true`, the model does not answer a `slow` turn.
    hold: watch::Sender<bool>,
}

async fn world(extra: &str) -> World {
    let (hold, held) = watch::channel(false);
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git(dir, &["init", "-q", "-b", "main"]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), format!("{name} base\n")).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    let state = daemon(home.path(), &serve(held).await, extra);
    let mut user = shake(Connection::new(Arc::clone(&state)).as_desktop_app_for_tests()).await;
    let env = call(
        &mut user,
        "environments.create",
        json!({"name": "Repo", "folders": [dir]}),
    )
    .await
    .unwrap();
    let env = env["id"].as_str().unwrap().to_string();
    let delegator = call(&mut user, "session.create", json!({"environment_id": env}))
        .await
        .unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    World {
        state,
        user,
        _home: home,
        repo,
        env,
        delegator,
        hold,
    }
}

impl World {
    async fn on_worktree(&mut self) -> (String, PathBuf, String) {
        let created = call(
            &mut self.user,
            "session.create",
            json!({"environment_id": self.env, "worktree": true}),
        )
        .await
        .unwrap();
        (
            created["session_id"].as_str().unwrap().to_string(),
            PathBuf::from(created["worktrees"][0]["path"].as_str().unwrap()),
            created["worktrees"][0]["branch"]
                .as_str()
                .unwrap()
                .to_string(),
        )
    }

    /// Starts a writer for the delegator, applies `edits` in its worktree and finishes it (its
    /// work is committed on its branch). Returns the writer's worktree.
    fn writer(&self, task: &str, edits: &[(&str, &str)]) -> PathBuf {
        let journal = self
            .state
            .paths()
            .data_dir()
            .join("sessions")
            .join(format!("{}.jsonl", self.delegator));
        std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
        let writers = GitWriterTrees::new(&self.delegator, &journal, None);
        let folders = [self.repo.path().canonicalize().unwrap()];
        let started = writers.start(task, &folders).unwrap().unwrap();
        for (name, text) in edits {
            std::fs::write(started.folders[0].join(name), text).unwrap();
        }
        writers.finish(task, true);
        started.folders[0].clone()
    }

    async fn list(&mut self) -> Value {
        call(&mut self.user, "worktrees.list", json!({}))
            .await
            .unwrap()
    }

    async fn rows(&mut self, method: &str, params: Value) -> Result<Value, String> {
        call(&mut self.user, method, params).await
    }
}

/// Sends `slow` to the session and waits until its turn runs.
async fn start_slow_turn(state: &Arc<DaemonState>, id: &str) {
    let session = state.session(id).unwrap();
    session.send("slow".into()).unwrap();
    for _ in 0..100 {
        if session.status().0 == SessionStatus::Working {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the turn in {id} did not start");
}

/// Waits until the session has finished `turns` root turns.
async fn after_turns(state: &Arc<DaemonState>, id: &str, turns: usize) {
    for _ in 0..600 {
        let session = state.session(id).unwrap();
        let (history, _) = session.subscribe_with_history();
        let done = history
            .iter()
            .filter(|event| {
                event.agent_id == ROOT_AGENT
                    && matches!(
                        event.event,
                        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                    )
            })
            .count();
        if done >= turns && session.status().0 != SessionStatus::Working {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("session {id} did not finish {turns} turns");
}

fn row<'a>(list: &'a Value, path: &Path) -> &'a Value {
    let wanted = path.canonicalize().unwrap();
    list["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            Path::new(row["path"].as_str().unwrap())
                .canonicalize()
                .ok()
                .as_ref()
                == Some(&wanted)
        })
        .unwrap_or_else(|| panic!("no row for {}: {list}", path.display()))
}

fn text(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name))
        .unwrap()
        .replace("\r\n", "\n")
}

fn external(repo: &Path, parent: &Path, branch: &str) -> PathBuf {
    let path = parent.join(branch);
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            &path.display().to_string(),
        ],
    );
    path
}

#[tokio::test]
async fn the_list_reports_owner_distance_and_dirtiness_for_each_kind_of_worktree() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (session, session_tree, branch) = world.on_worktree().await;
    let writer_tree = world.writer("t1", &[("a.txt", "a from the writer\n")]);
    let outside = tempfile::tempdir().unwrap();
    let external_tree = external(&repo, outside.path(), "by-hand");
    // The base line moves on; the session's worktree gets an uncommitted file.
    std::fs::write(repo.join("c.txt"), "c moved\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "moved on"]);
    std::fs::write(session_tree.join("scratch.txt"), "uncommitted\n").unwrap();

    let list = world.list().await;
    let main = row(&list, &repo);
    assert_eq!(main["main"], true);
    assert_eq!(main["owner"]["kind"], "external");
    assert_eq!(main["bytes"], 0);
    assert_eq!(main["branch"], "main");

    let made = row(&list, &session_tree);
    assert_eq!(made["owner"]["kind"], "session");
    assert_eq!(made["owner"]["session_id"], session);
    assert_eq!(made["branch"], branch);
    assert_eq!(
        (made["ahead"].clone(), made["behind"].clone()),
        (json!(0), json!(1))
    );
    assert_eq!(made["dirty"], true);
    assert_eq!(made["main"], false);
    assert!(made["base"].is_string(), "{made}");
    assert!(made["bytes"].as_u64().unwrap() > 0 && made["bytes_capped"] == false);
    assert_eq!(made["environment_id"], world.env);

    let writer = row(&list, &writer_tree);
    assert_eq!(writer["owner"]["kind"], "writer");
    assert_eq!(writer["owner"]["task_id"], "t1");
    assert_eq!(writer["owner"]["session_id"], world.delegator);
    assert_eq!(
        (writer["ahead"].clone(), writer["behind"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(writer["dirty"], false);

    let outsider = row(&list, &external_tree);
    assert_eq!(outsider["owner"]["kind"], "external");
    assert_eq!(outsider["branch"], "by-hand");
    assert_eq!(
        (outsider["ahead"].clone(), outsider["behind"].clone()),
        (json!(0), json!(1))
    );
    assert_eq!(outsider["main"], false);

    // Scoped to an environment that is not this one, nothing is listed.
    let other = call(
        &mut world.user,
        "worktrees.list",
        json!({"environment_id": "no-such-environment"}),
    )
    .await
    .unwrap();
    assert_eq!(other["worktrees"], json!([]));
}

#[tokio::test]
async fn remove_refuses_the_main_checkout_a_working_session_and_a_dirty_worktree_without_force() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (_, session_tree, _) = world.on_worktree().await;
    let outside = tempfile::tempdir().unwrap();
    let dirty = external(&repo, outside.path(), "dirty-one");
    let clean = external(&repo, outside.path(), "clean-one");
    std::fs::write(dirty.join("wip.txt"), "wip\n").unwrap();

    let refused = world
        .rows("worktrees.remove", json!({"path": repo, "force": true}))
        .await
        .unwrap_err();
    assert!(refused.contains("main checkout"), "{refused}");
    assert!(repo.join("a.txt").is_file());

    let busy = world
        .rows(
            "worktrees.remove",
            json!({"path": session_tree, "force": true}),
        )
        .await
        .unwrap_err();
    assert!(busy.contains("is working in this worktree"), "{busy}");
    assert!(session_tree.is_dir());

    let uncommitted = world
        .rows("worktrees.remove", json!({"path": dirty}))
        .await
        .unwrap_err();
    assert!(uncommitted.contains("uncommitted changes"), "{uncommitted}");
    assert!(dirty.join("wip.txt").is_file());

    // A clean one goes without force, and its branch stays.
    let removed = world
        .rows("worktrees.remove", json!({"path": clean}))
        .await
        .unwrap();
    assert_eq!(removed["branch"], "clean-one");
    assert!(!clean.exists());
    assert!(git(&repo, &["branch", "--list", "clean-one"]).contains("clean-one"));

    // Forced, a dirty one goes too.
    world
        .rows("worktrees.remove", json!({"path": dirty, "force": true}))
        .await
        .unwrap();
    assert!(!dirty.exists());
    assert!(git(&repo, &["branch", "--list", "dirty-one"]).contains("dirty-one"));
    let list = world.list().await;
    assert!(
        list["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["branch"] != "dirty-one" && row["branch"] != "clean-one"),
        "{list}"
    );
}

#[tokio::test]
async fn merging_a_writers_branch_writes_into_the_delegator_after_a_checkpoint() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer(
        "t1",
        &[("a.txt", "a from the writer\n"), ("w.txt", "new\n")],
    );
    // The delegator has uncommitted work of its own.
    std::fs::write(repo.join("b.txt"), "b mine\n").unwrap();

    let dry = world
        .rows(
            "worktrees.merge",
            json!({"path": writer_tree, "dry_run": true}),
        )
        .await
        .unwrap();
    assert_eq!(dry["merge"]["merged"], false);
    assert_eq!(
        dry["merge"]["repos"][0]["changed"],
        json!(["a.txt", "w.txt"])
    );
    assert!(dry["merge"]["checkpoint"].is_null() && !dry["removed"].as_bool().unwrap());
    assert_eq!(
        text(&repo, "a.txt"),
        "a.txt base\n",
        "a dry run writes nothing"
    );

    let merged = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(merged["merge"]["merged"], true, "{merged}");
    assert!(
        merged["merge"]["checkpoint"].is_number(),
        "a checkpoint came first"
    );
    assert_eq!(merged["into_session"], world.delegator);
    assert_eq!(text(&repo, "a.txt"), "a from the writer\n");
    assert_eq!(text(&repo, "w.txt"), "new\n");
    assert_eq!(
        text(&repo, "b.txt"),
        "b mine\n",
        "the delegator's own edit stays"
    );
    assert!(
        writer_tree.is_dir(),
        "the default cleanup keeps the worktree"
    );

    // Rewinding the files to the checkpoint undoes the merge.
    let checkpoint = merged["merge"]["checkpoint"].clone();
    world
        .rows(
            "session.rewind",
            json!({"session_id": world.delegator, "checkpoint": checkpoint, "mode": "files"}),
        )
        .await
        .unwrap();
    assert_eq!(text(&repo, "a.txt"), "a.txt base\n");
    assert!(!repo.join("w.txt").exists());
}

#[tokio::test]
async fn a_writers_conflicting_or_unfinished_work_is_not_merged() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer("t1", &[("a.txt", "a from the writer\n")]);
    std::fs::write(repo.join("a.txt"), "a from the delegator\n").unwrap();

    let conflict = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(conflict["merge"]["merged"], false);
    assert_eq!(conflict["merge"]["repos"][0]["conflicts"], json!(["a.txt"]));
    assert_eq!(text(&repo, "a.txt"), "a from the delegator\n");

    // Uncommitted changes in the writer's worktree would be left out: refused.
    std::fs::write(writer_tree.join("late.txt"), "late\n").unwrap();
    let refused = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap_err();
    assert!(refused.contains("uncommitted changes"), "{refused}");

    // A worktree nothing recorded cannot be merged, nor can the main checkout.
    let outside = tempfile::tempdir().unwrap();
    let by_hand = external(&repo, outside.path(), "by-hand");
    let external_refused = world
        .rows("worktrees.merge", json!({"path": by_hand}))
        .await
        .unwrap_err();
    assert!(
        external_refused.contains("not made by Imperium"),
        "{external_refused}"
    );
    let main_refused = world
        .rows("worktrees.merge", json!({"path": repo}))
        .await
        .unwrap_err();
    assert!(main_refused.contains("main checkout"), "{main_refused}");
}

#[tokio::test]
async fn a_writers_worktree_with_a_checked_out_submodule_is_not_merged() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer("t1", &[("w.txt", "new\n")]);
    // A gitlink is all `git ls-files` needs to list a submodule; a folder with files in it is a
    // checked-out one, whose changes merging the branch would leave out.
    let head = git(&writer_tree, &["rev-parse", "HEAD"]);
    git(
        &writer_tree,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},sub"),
        ],
    );
    git(&writer_tree, &["commit", "-q", "-m", "sub"]);
    std::fs::create_dir_all(writer_tree.join("sub")).unwrap();
    std::fs::write(writer_tree.join("sub").join("x.txt"), "x\n").unwrap();

    for dry_run in [true, false] {
        let refused = world
            .rows(
                "worktrees.merge",
                json!({"path": writer_tree, "dry_run": dry_run}),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("submodule"), "{refused}");
    }
    assert!(!repo.join("w.txt").exists(), "nothing was merged");
}

#[tokio::test]
async fn on_merge_removes_a_merged_writers_worktree_and_keeps_its_branch() {
    let mut world = world("[worktrees]\ncleanup = \"on-merge\"\n").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer("t1", &[("w.txt", "new\n")]);
    let branch = git(&writer_tree, &["rev-parse", "--abbrev-ref", "HEAD"]);

    let dry = world
        .rows(
            "worktrees.merge",
            json!({"path": writer_tree, "dry_run": true}),
        )
        .await
        .unwrap();
    assert_eq!(dry["removed"], false);
    assert!(writer_tree.is_dir(), "a dry run removes nothing");

    let merged = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(merged["merge"]["merged"], true, "{merged}");
    assert_eq!(merged["removed"], true);
    assert!(!writer_tree.exists());
    assert!(git(&repo, &["branch", "--list", &branch]).contains(&branch));
    assert_eq!(text(&repo, "w.txt"), "new\n");
    let list = world.list().await;
    assert!(
        list["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["owner"]["kind"] != "writer"),
        "the record went with the worktree: {list}"
    );
}

#[tokio::test]
async fn sync_reports_conflicts_and_writes_nothing_then_brings_in_a_clean_change() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (_, tree, _) = world.on_worktree().await;
    // Nothing new on the base line yet.
    let level = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(level["synced"], false);
    assert!(level["nothing_to_sync"].is_string(), "{level}");

    // The base line changes a.txt; the worktree commits a different change to it.
    std::fs::write(repo.join("a.txt"), "a moved on\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "moved on"]);
    std::fs::write(tree.join("a.txt"), "a in the worktree\n").unwrap();
    git(&tree, &["commit", "-q", "-am", "mine"]);

    let conflict = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(conflict["synced"], false);
    assert_eq!(conflict["repos"][0]["conflicts"], json!(["a.txt"]));
    assert_eq!(
        text(&tree, "a.txt"),
        "a in the worktree\n",
        "nothing was written"
    );

    // Without its own commit the change comes in clean; a dry run only says so.
    git(&tree, &["reset", "-q", "--hard", "HEAD~1"]);
    let dry = world
        .rows("worktrees.sync", json!({"path": tree, "dry_run": true}))
        .await
        .unwrap();
    assert_eq!(dry["synced"], false);
    assert_eq!(dry["repos"][0]["changed"], json!(["a.txt"]));
    assert_eq!(text(&tree, "a.txt"), "a.txt base\n");

    let synced = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(synced["synced"], true, "{synced}");
    assert_eq!(text(&tree, "a.txt"), "a moved on\n");

    // A worktree nothing recorded and the main checkout are not synced.
    let outside = tempfile::tempdir().unwrap();
    let by_hand = external(&repo, outside.path(), "by-hand");
    let refused = world
        .rows("worktrees.sync", json!({"path": by_hand}))
        .await
        .unwrap_err();
    assert!(refused.contains("not made by Imperium"), "{refused}");
    let main_refused = world
        .rows("worktrees.sync", json!({"path": repo}))
        .await
        .unwrap_err();
    assert!(main_refused.contains("main checkout"), "{main_refused}");
}

#[tokio::test]
async fn every_action_is_the_users_own_and_a_token_holder_gets_forbidden() {
    let world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let outside = tempfile::tempdir().unwrap();
    let by_hand = external(&repo, outside.path(), "by-hand");
    // Plain loopback TCP: no process of the user's own on the local socket.
    let mut holder = shake(Connection::new(Arc::clone(&world.state))).await;
    for (method, params) in [
        ("worktrees.list", json!({})),
        ("worktrees.remove", json!({"path": by_hand, "force": true})),
        ("worktrees.merge", json!({"path": by_hand})),
        ("worktrees.sync", json!({"path": by_hand})),
        ("worktrees.location", json!({})),
    ] {
        let (code, message) = call_code(&mut holder, method, params).await.unwrap_err();
        assert_eq!(code, codes::FORBIDDEN, "{method}: {message}");
    }
    assert!(by_hand.is_dir(), "nothing was removed");
}

#[tokio::test]
async fn archiving_cleans_up_in_the_background_and_keeps_a_worktree_that_holds_work() {
    let mut world = world("[worktrees]\ncleanup = \"on-archive\"\n").await;
    let (clean_id, clean_tree, _) = world.on_worktree().await;
    let (dirty_id, dirty_tree, _) = world.on_worktree().await;
    std::fs::write(dirty_tree.join("scratch.txt"), "uncommitted\n").unwrap();

    // Archiving answers at once; one worker cleans the archived sessions in turn, so the dirty
    // one, archived first, is done once the clean one's worktree is gone.
    for id in [&dirty_id, &clean_id] {
        let archived = call(
            &mut world.user,
            "session.control",
            json!({"session_id": id, "action": "archive"}),
        )
        .await
        .unwrap();
        assert!(archived.get("kept_worktrees").is_none(), "{archived}");
    }
    for _ in 0..600 {
        if !clean_tree.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!clean_tree.exists(), "the clean worktree was removed");
    assert!(dirty_tree.join("scratch.txt").is_file(), "work is kept");
    // The kept one is still the archived session's, and the pane lists it as such.
    let list = world.list().await;
    assert_eq!(row(&list, &dirty_tree)["owner"]["session_id"], dirty_id);
}

#[tokio::test]
async fn sync_refuses_a_worktree_with_uncommitted_changes_and_leaves_head_where_it_was() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let (_, tree, _) = world.on_worktree().await;
    std::fs::write(tree.join("b.txt"), "b, the user's own\n").unwrap();
    std::fs::write(repo.join("a.txt"), "a moved on\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "moved on"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    assert_eq!(row(&world.list().await, &tree)["behind"], 1);

    // Only committed work is merged: an uncommitted edit stops the sync, dry run included.
    for params in [
        json!({"path": tree}),
        json!({"path": tree, "dry_run": true}),
    ] {
        let refused = world.rows("worktrees.sync", params).await.unwrap_err();
        assert!(
            refused.contains("uncommitted changes") && refused.contains("b.txt"),
            "{refused}"
        );
    }
    assert_eq!(text(&tree, "a.txt"), "a.txt base\n", "nothing was written");
    assert_eq!(text(&tree, "b.txt"), "b, the user's own\n");

    // Committed, it goes through; written uncommitted, HEAD stays, and so does `behind`.
    git(&tree, &["commit", "-q", "-am", "mine"]);
    assert_ne!(git(&tree, &["rev-parse", "HEAD"]), head);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    let synced = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(synced["synced"], true, "{synced}");
    assert_eq!(synced["repos"][0]["changed"], json!(["a.txt"]));
    assert_eq!(text(&tree, "a.txt"), "a moved on\n");
    assert_eq!(text(&tree, "b.txt"), "b, the user's own\n");
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(row(&world.list().await, &tree)["behind"], 1);
    // The synced files are uncommitted now: a second sync waits for them to be committed.
    let again = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap_err();
    assert!(again.contains("a.txt"), "{again}");
}

#[tokio::test]
async fn a_worktree_ahead_of_its_base_line_is_removed_only_with_force() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let outside = tempfile::tempdir().unwrap();
    let ahead = external(&repo, outside.path(), "ahead-one");
    std::fs::write(ahead.join("a.txt"), "a, committed here\n").unwrap();
    git(&ahead, &["commit", "-q", "-am", "work"]);
    assert_eq!(row(&world.list().await, &ahead)["ahead"], 1);

    let refused = world
        .rows("worktrees.remove", json!({"path": ahead}))
        .await
        .unwrap_err();
    assert!(
        refused.contains("1 commit its base line lacks"),
        "{refused}"
    );
    assert!(ahead.is_dir());

    world
        .rows("worktrees.remove", json!({"path": ahead, "force": true}))
        .await
        .unwrap();
    assert!(!ahead.exists());
    assert!(git(&repo, &["branch", "--list", "ahead-one"]).contains("ahead-one"));
}

#[tokio::test]
async fn merging_and_syncing_are_refused_while_a_turn_runs() {
    let mut world = world("").await;
    let repo = world.repo.path().to_path_buf();
    let writer_tree = world.writer("t1", &[("w.txt", "new\n")]);
    let (worker, tree, _) = world.on_worktree().await;
    std::fs::write(repo.join("a.txt"), "a moved on\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "moved on"]);

    for (running, method, path) in [
        (
            world.delegator.clone(),
            "worktrees.merge",
            writer_tree.clone(),
        ),
        (worker.clone(), "worktrees.sync", tree.clone()),
    ] {
        world.hold.send_replace(true);
        start_slow_turn(&world.state, &running).await;
        let refused = world.rows(method, json!({"path": path})).await.unwrap_err();
        assert!(refused.contains("a turn is running"), "{method}: {refused}");
        world.hold.send_replace(false);
        after_turns(&world.state, &running, 1).await;
    }
    assert!(!repo.join("w.txt").exists(), "nothing was merged");
    assert_eq!(text(&tree, "a.txt"), "a.txt base\n", "nothing was synced");

    // Once the turns are over, both go through.
    let merged = world
        .rows("worktrees.merge", json!({"path": writer_tree}))
        .await
        .unwrap();
    assert_eq!(merged["merge"]["merged"], true, "{merged}");
    let synced = world
        .rows("worktrees.sync", json!({"path": tree}))
        .await
        .unwrap();
    assert_eq!(synced["synced"], true, "{synced}");
}

#[tokio::test]
async fn a_writers_worktree_is_not_removed_while_its_delegator_works_even_with_force() {
    let mut world = world("").await;
    let writer_tree = world.writer("t1", &[("w.txt", "new\n")]);

    let kept = world
        .rows("worktrees.remove", json!({"path": writer_tree}))
        .await
        .unwrap_err();
    assert!(kept.contains("with force"), "{kept}");

    world.hold.send_replace(true);
    start_slow_turn(&world.state, &world.delegator).await;
    let refused = world
        .rows(
            "worktrees.remove",
            json!({"path": writer_tree, "force": true}),
        )
        .await
        .unwrap_err();
    assert!(refused.contains("force does not remove"), "{refused}");
    assert!(writer_tree.is_dir());
    world.hold.send_replace(false);
    let delegator = world.delegator.clone();
    after_turns(&world.state, &delegator, 1).await;

    // Its turn over, force removes it and every record of it.
    world
        .rows(
            "worktrees.remove",
            json!({"path": writer_tree, "force": true}),
        )
        .await
        .unwrap();
    assert!(!writer_tree.exists());
    let list = world.list().await;
    assert!(
        list["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["owner"]["kind"] != "writer"),
        "{list}"
    );
}

/// Settings → Worktrees' "Move to Worktrees settings": the old `sessions.worktree_dir` in the
/// user file is reported, then rewritten as `[worktrees]`, and new worktrees keep going to the
/// same folder before and after.
#[tokio::test]
async fn moving_the_legacy_worktree_dir_keeps_new_worktrees_in_the_same_folder() {
    let mut world = world("").await;
    let trees = tempfile::tempdir().unwrap();
    let trees_dir = trees.path().canonicalize().unwrap();
    let file = world.state.paths().user_config_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        format!(
            "[sessions]
worktree_dir = {:?}
",
            trees.path().display().to_string()
        ),
    )
    .unwrap();
    let repo_name = world.repo.path().file_name().unwrap().to_owned();
    let under_trees = |tree: &Path| {
        let tree = tree.canonicalize().unwrap();
        tree.starts_with(trees_dir.join(&repo_name))
    };
    let (_, before, _) = world.on_worktree().await;
    assert!(under_trees(&before), "{}", before.display());

    let report = call(&mut world.user, "worktrees.location", json!({}))
        .await
        .unwrap();
    assert_eq!(report["location"], "custom", "{report}");
    assert_eq!(report["legacy"]["source"], "user", "{report}");
    assert_eq!(report["legacy"]["in_effect"], true, "{report}");
    assert_eq!(report["moved"], false, "{report}");
    assert!(report["legacy"]["refused"].is_null(), "{report}");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("worktree_dir")
    );

    let moved = call(
        &mut world.user,
        "worktrees.location",
        json!({"move_legacy": true}),
    )
    .await
    .unwrap();
    assert_eq!(moved["moved"], true, "{moved}");
    assert!(moved["legacy"].is_null(), "{moved}");
    assert_eq!(moved["path"], report["path"], "the same folders");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("worktree_dir"), "{text}");
    assert!(text.contains("location = \"custom\""), "{text}");

    let (_, after, _) = world.on_worktree().await;
    assert!(under_trees(&after), "{}", after.display());
}

/// How many sessions and environments the daemon has, and how many worktrees the repository.
async fn counts(world: &mut World) -> (usize, usize, usize) {
    let sessions = world.rows("session.list", json!({})).await.unwrap();
    let environments = world.rows("environments.list", json!({})).await.unwrap();
    (
        sessions["sessions"].as_array().unwrap().len(),
        environments["environments"].as_array().unwrap().len(),
        git(world.repo.path(), &["worktree", "list"])
            .lines()
            .count(),
    )
}

#[tokio::test]
async fn a_strict_worktree_request_with_worktrees_off_creates_nothing() {
    let mut world = world("[worktrees]\nmode = \"off\"\n").await;
    let before = counts(&mut world).await;

    let fresh = tempfile::tempdir().unwrap();
    for target in [
        json!({"environment_id": world.env}),
        json!({"project_dir": fresh.path()}),
    ] {
        let mut params = target;
        params["worktree"] = json!(true);
        params["worktree_strict"] = json!(true);
        let error = world.rows("session.create", params).await.unwrap_err();
        assert!(error.contains("worktrees.mode is off"), "{error}");
    }
    assert_eq!(counts(&mut world).await, before);

    // A client that does not send the flag still gets a session on the shared folders.
    let created = world
        .rows(
            "session.create",
            json!({"environment_id": world.env, "worktree": true}),
        )
        .await
        .unwrap();
    assert!(
        created["warnings"]
            .to_string()
            .contains("worktrees.mode is off"),
        "{created}"
    );
    assert_eq!(counts(&mut world).await.0, before.0 + 1);
}

#[tokio::test]
async fn a_strict_worktree_request_outside_git_creates_nothing() {
    let mut world = world("").await;
    let plain = tempfile::tempdir().unwrap();
    let before = counts(&mut world).await;

    let error = world
        .rows(
            "session.create",
            json!({"project_dir": plain.path(), "worktree": true, "worktree_strict": true}),
        )
        .await
        .unwrap_err();
    assert!(error.contains("not in a git repository"), "{error}");
    assert_eq!(counts(&mut world).await, before);

    // Where a worktree can be made, the flag changes nothing.
    let created = world
        .rows(
            "session.create",
            json!({"environment_id": world.env, "worktree": true, "worktree_strict": true}),
        )
        .await
        .unwrap();
    assert!(created["worktrees"][0]["path"].is_string(), "{created}");
}
