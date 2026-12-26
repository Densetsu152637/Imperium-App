//! Checkpoints and rewinding: a root turn that changes files in a git
//! repository leaves a checkpoint commit on a private ref without touching the repository's
//! index, HEAD, or branches; `session.rewind` puts the files back (changed, deleted, and
//! untracked ones; ignored ones are left alone), can be undone, and forks the conversation; a
//! turn that changes nothing leaves no checkpoint; deleting the session removes its refs.

mod common;

use common::git::without_crlf as git;
use common::rpc::reply_message_30 as call;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::methods::{SessionCheckpointsResult, SessionRewindResult};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// A repository with two committed files, an ignored file, and an untracked one.
fn repository() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.join("b.txt"), "keep\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    std::fs::write(dir.join("debug.log"), "ignored\n").unwrap();
    std::fs::create_dir_all(dir.join("notes")).unwrap();
    std::fs::write(dir.join("notes/u.txt"), "untracked\n").unwrap();
    repo
}

/// Root: `edit` writes `a.txt` and `new.txt`; the tool results make it delete `b.txt` and
/// `notes/u.txt` (as a command would) and end the turn; anything else is answered `ok`.
async fn serve(repo: PathBuf) -> String {
    serve_with(repo, None).await
}

/// Like [`serve`]; `edit` also replaces the folder `d` of `second` with an (ignored) file `d`.
async fn serve_with(repo: PathBuf, second: Option<PathBuf>) -> String {
    let repo = Arc::new(repo);
    let second = Arc::new(second);
    common::http::serve_completions(move |axum::Json(body): axum::Json<Value>| {
        let repo = Arc::clone(&repo);
        let second = Arc::clone(&second);
        async move {
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            let last = messages.last().cloned().unwrap_or_default();
            let said = last["content"].as_str().unwrap_or_default().to_string();
            let delta = if last["role"] == "tool" {
                // The command's work is done once the tools have run: the checkpoint of the
                // files before the turn is taken beside the model's first call, and no tool
                // runs before it is.
                let editing = messages
                    .iter()
                    .rfind(|message| message["role"] == "user")
                    .is_some_and(|message| message["content"].as_str() == Some("edit"));
                if editing {
                    let _ = std::fs::remove_file(repo.join("b.txt"));
                    let _ = std::fs::remove_file(repo.join("notes/u.txt"));
                    if let Some(second) = second.as_ref()
                        && second.join("d").is_dir()
                    {
                        let _ = std::fs::remove_dir_all(second.join("d"));
                        let _ = std::fs::write(second.join("d"), "in the way\n");
                    }
                }
                json!({"content": "done"})
            } else if last["role"] == "user" && said.trim() == "slow" {
                // A model that takes its time, so a turn is running while a test acts.
                tokio::time::sleep(Duration::from_secs(30)).await;
                json!({"content": "late"})
            } else if last["role"] == "user" && said.trim() == "approve" {
                json!({"tool_calls": [{"index": 0, "id": "e0", "function": {
                        "name": "edit_file",
                        "arguments": json!({"path": "b.txt", "old_string": "keep",
                                            "new_string": "kept"}).to_string()}}]})
            } else if last["role"] == "user" && said.trim() == "edit" {
                let call = |index: u32, path: &str, content: &str| {
                    json!({"index": index, "id": format!("w{index}"), "function": {
                            "name": "write_file",
                            "arguments": json!({"path": path, "content": content}).to_string()}})
                };
                json!({"tool_calls": [call(0, "a.txt", "two\n"), call(1, "new.txt", "new\n")]})
            } else {
                json!({"content": "ok"})
            };
            let chunk = json!({"choices": [{"delta": delta}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }
    })
    .await
}

fn daemon(home: &Path, url: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n\
         [permissions]\nrules = [{{ tool = \"write_file\", action = \"allow\" }}]\n"
    );
    let settings = common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

async fn connect(state: &Arc<DaemonState>) -> Connection {
    let mut connection = Connection::new(Arc::clone(state)).as_desktop_app_for_tests();
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 11}}),
    )
    .await
    .unwrap();
    connection
}

async fn turn(events: &mut broadcast::Receiver<AgentEvent>) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), events.recv())
            .await
            .expect("an event within 20 s")
            .unwrap();
        match event.event {
            SessionEvent::TurnCompleted { .. } if event.agent_id == ROOT_AGENT => return,
            SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// What git itself keeps for the repository: HEAD, branches, and the index.
fn repository_state(dir: &Path) -> (String, String, String) {
    (
        git(dir, &["rev-parse", "HEAD"]),
        git(dir, &["for-each-ref", "refs/heads"]),
        git(dir, &["ls-files", "--stage"]),
    )
}

#[tokio::test]
async fn turns_are_checkpointed_and_rewound_without_touching_the_repository() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let before = repository_state(&dir);
    let index = std::fs::read(dir.join(".git/index")).unwrap();

    let (session, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let mut events = session.subscribe();

    // A turn that changes nothing leaves no checkpoint.
    session.send("hello".into()).unwrap();
    turn(&mut events).await;
    let listed: SessionCheckpointsResult = serde_json::from_value(
        call(
            &mut connection,
            "session.checkpoints",
            json!({"session_id": id}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(listed.available);
    assert!(listed.checkpoints.is_empty());

    // A turn that changes files leaves one, of the files before it, announced once kept.
    let mut announced = state.announcements();
    session.send("edit".into()).unwrap();
    turn(&mut events).await;
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(20), announced.recv())
            .await
            .expect("a checkpoint within 20 s")
            .unwrap();
        if notification.method == "session.checkpoint" {
            assert_eq!(notification.params["session_id"], id.as_str());
            break;
        }
    }
    assert_eq!(read(dir.join("a.txt")), "two\n");
    assert!(!dir.join("b.txt").exists() && !dir.join("notes/u.txt").exists());
    let listed: SessionCheckpointsResult = serde_json::from_value(
        call(
            &mut connection,
            "session.checkpoints",
            json!({"session_id": id}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(listed.checkpoints.len(), 1);
    let checkpoint = &listed.checkpoints[0];
    assert_eq!((checkpoint.number, checkpoint.kind.as_str()), (1, "turn"));
    assert_eq!(checkpoint.prompt, "edit");
    assert!(checkpoint.conversation);
    let reference = format!("refs/imperium/checkpoints/{id}/1");
    assert_eq!(checkpoint.repos[0].reference, reference);
    assert_eq!(
        git(&dir, &["rev-parse", &reference]),
        checkpoint.repos[0].commit
    );
    assert_eq!(
        git(&dir, &["rev-parse", &format!("{reference}^")]),
        before.0,
        "its parent is HEAD"
    );
    let tree = git(&dir, &["ls-tree", "-r", "--name-only", &reference]);
    let tree: Vec<&str> = tree.lines().collect();
    assert_eq!(tree, [".gitignore", "a.txt", "b.txt", "notes/u.txt"]);
    assert_eq!(
        git(&dir, &["show", &format!("{reference}:a.txt")]),
        "one",
        "the files as they were before the turn"
    );
    assert_eq!(repository_state(&dir), before, "HEAD, branches, index");
    assert_eq!(std::fs::read(dir.join(".git/index")).unwrap(), index);

    // An ignored file changed since is left alone by a rewind.
    std::fs::write(dir.join("debug.log"), "changed\n").unwrap();

    let rewound: SessionRewindResult = serde_json::from_value(
        call(
            &mut connection,
            "session.rewind",
            json!({"session_id": id, "checkpoint": 1, "mode": "both"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(read(dir.join("a.txt")), "one\n");
    assert_eq!(read(dir.join("b.txt")), "keep\n", "a deleted tracked file");
    assert_eq!(
        read(dir.join("notes/u.txt")),
        "untracked\n",
        "a deleted untracked file"
    );
    assert!(
        !dir.join("new.txt").exists(),
        "a file added since is removed"
    );
    assert_eq!(read(dir.join("debug.log")), "changed\n");
    assert_eq!(rewound.restored.len(), 3);
    assert_eq!(rewound.removed.len(), 1);
    assert_eq!(rewound.undo_checkpoint, Some(2));
    assert_eq!(rewound.prompt.as_deref(), Some("edit"));
    assert_eq!(repository_state(&dir), before, "HEAD, branches, index");
    assert_eq!(std::fs::read(dir.join(".git/index")).unwrap(), index);

    // The conversation was forked just before the turn's message.
    let forked = rewound.session_id.expect("a forked session");
    assert_ne!(forked, id);
    let forked = state.session(&forked).expect("the fork runs");
    let (history, _) = forked.subscribe_with_history();
    let said: Vec<String> = history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::TurnStarted { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(said, ["hello"]);
    assert!(state.session(&id).is_some(), "the original is kept");

    // The rewind is undone by rewinding the files to the checkpoint it made.
    let undone: SessionRewindResult = serde_json::from_value(
        call(
            &mut connection,
            "session.rewind",
            json!({"session_id": id, "checkpoint": 2, "mode": "files"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(read(dir.join("a.txt")), "two\n");
    assert_eq!(read(dir.join("new.txt")), "new\n");
    assert!(!dir.join("b.txt").exists());
    assert!(undone.session_id.is_none());
    // A rewind checkpoint has no conversation to go back to.
    let refused = call(
        &mut connection,
        "session.rewind",
        json!({"session_id": id, "checkpoint": 2, "mode": "conversation"}),
    )
    .await;
    assert!(refused.unwrap_err().contains("no conversation"));

    // Deleting the session removes its refs.
    call(&mut connection, "session.delete", json!({"session_id": id}))
        .await
        .unwrap();
    assert_eq!(
        git(
            &dir,
            &["for-each-ref", &format!("refs/imperium/checkpoints/{id}/")]
        ),
        ""
    );
    assert_eq!(repository_state(&dir), before);
}

#[tokio::test]
async fn folders_outside_git_have_no_checkpoints() {
    let plain = tempfile::tempdir().unwrap();
    let url = serve(plain.path().to_path_buf()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&plain.path().display().to_string(), None)
        .unwrap();
    let mut events = session.subscribe();
    session.send("edit".into()).unwrap();
    turn(&mut events).await;
    let listed: SessionCheckpointsResult = serde_json::from_value(
        call(
            &mut connection,
            "session.checkpoints",
            json!({"session_id": session.id()}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(!listed.available);
    assert!(listed.reason.unwrap().contains("git"));
    assert!(listed.checkpoints.is_empty());
}

/// Runs the `edit` turn in a new session in `dir` and waits until its checkpoint is kept.
async fn edited(state: &Arc<DaemonState>, dir: &Path) -> String {
    let (session, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let mut events = session.subscribe();
    let mut announced = state.announcements();
    session.send("edit".into()).unwrap();
    turn(&mut events).await;
    checkpoint_kept(&mut announced).await;
    session.id().to_string()
}

async fn checkpoint_kept(
    announced: &mut broadcast::Receiver<imperium_protocol::jsonrpc::Notification>,
) {
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(20), announced.recv())
            .await
            .expect("a checkpoint within 20 s")
            .unwrap();
        if notification.method == "session.checkpoint" {
            return;
        }
    }
}

/// A partial clone fetches missing objects from its promisor remote, running the transport
/// the repository's config names; the daemon's git never does.
#[tokio::test]
async fn a_missing_object_is_never_fetched_through_the_repositorys_transport() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let id = edited(&state, &dir).await;
    let marker = home.path().join("MARKER");
    let fetch = format!(
        "ext::sh -c touch% {}",
        marker.display().to_string().replace('\\', "/")
    );
    git(&dir, &["config", "core.repositoryformatversion", "1"]);
    git(&dir, &["config", "extensions.partialClone", "origin"]);
    git(&dir, &["config", "remote.origin.url", &fetch]);
    git(&dir, &["config", "remote.origin.promisor", "true"]);
    git(&dir, &["config", "protocol.ext.allow", "always"]);
    // The checkpoint's a.txt ("one") is missing from the object store.
    let blob = git(
        &dir,
        &[
            "rev-parse",
            &format!("refs/imperium/checkpoints/{id}/1:a.txt"),
        ],
    );
    std::fs::remove_file(dir.join(".git/objects").join(&blob[..2]).join(&blob[2..])).unwrap();
    let rewound = call(
        &mut connection,
        "session.rewind",
        json!({"session_id": id, "checkpoint": 1, "mode": "files"}),
    )
    .await;
    assert!(rewound.is_err(), "the missing object cannot be read");
    assert!(!marker.exists(), "nothing the repository named ran");
}

/// A rewind across two repositories rewinds every one it can, and a failure says which
/// checkpoint undoes it.
#[tokio::test]
async fn a_partly_failed_rewind_names_its_undo_checkpoint() {
    let first = repository();
    let second = tempfile::tempdir().unwrap();
    let other = second.path();
    git(other, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(other.join("d")).unwrap();
    std::fs::write(other.join("d/x.txt"), "x\n").unwrap();
    std::fs::write(other.join(".gitignore"), "/d\n").unwrap();
    git(other, &["add", "-f", ".gitignore", "d/x.txt"]);
    git(other, &["commit", "-q", "-m", "init"]);
    let url = serve_with(first.path().to_path_buf(), Some(other.to_path_buf())).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let env = call(
        &mut connection,
        "environments.create",
        json!({"name": "Two", "folders": [first.path(), other]}),
    )
    .await
    .unwrap();
    let created = call(
        &mut connection,
        "session.create",
        json!({"environment_id": env["id"]}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_string();
    let session = state.session(&id).unwrap();
    let mut events = session.subscribe();
    let mut announced = state.announcements();
    session.send("edit".into()).unwrap();
    turn(&mut events).await;
    checkpoint_kept(&mut announced).await;
    assert!(other.join("d").is_file());
    let failed = call(
        &mut connection,
        "session.rewind",
        json!({"session_id": id, "checkpoint": 1, "mode": "files"}),
    )
    .await;
    let message = failed.unwrap_err();
    assert!(message.contains("checkpoint 2 undoes it"), "{message}");
    assert!(message.contains("a.txt"), "{message}");
    // The first repository was rewound all the same.
    assert_eq!(read(first.path().join("a.txt")), "one\n");
    assert!(!first.path().join("new.txt").exists());
}

// ---- Stage E1a: baselines and the shared file lock ----

/// `files.baseline` after a turn: the checkpoint's file (the file before the turn), `none` for a
/// file the turn made, `HEAD` for a repository the session has no checkpoint of, and whether an
/// agent changed the file. A rewind waits for a tool that holds one of its files, holding none.
#[tokio::test]
async fn the_baseline_follows_the_last_checkpoint_and_a_rewind_waits_for_a_held_file() {
    use imperium_protocol::methods::{BaselineSource, FilesBaselineParams};
    use imperium_tools::file_locks;
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let id = edited(&state, &dir).await;
    let baseline = |path: &'static str| {
        let state = Arc::clone(&state);
        let session_id = id.clone();
        async move {
            state
                .files_baseline(FilesBaselineParams {
                    session_id,
                    root: 0,
                    path: path.to_owned(),
                })
                .await
                .unwrap()
        }
    };
    // `a.txt` was "one" before the turn wrote "two".
    let changed = baseline("a.txt").await;
    assert_eq!(changed.source, BaselineSource::Checkpoint);
    assert_eq!(
        changed.text.as_deref(),
        Some(
            "one
"
        )
    );
    assert!(changed.agent_changed_this_session);
    // `new.txt` did not exist at the checkpoint.
    let made = baseline("new.txt").await;
    assert_eq!((made.source, made.text), (BaselineSource::None, None));
    assert!(made.agent_changed_this_session);
    // A file the turn left alone is the checkpoint's, and no agent changed it.
    let same = baseline(".gitignore").await;
    assert_eq!(same.source, BaselineSource::Checkpoint);
    assert_eq!(
        same.text.as_deref(),
        Some(
            "*.log
"
        )
    );
    assert!(!same.agent_changed_this_session);

    // A session with no checkpoint reads HEAD.
    let (fresh, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let head = state
        .files_baseline(FilesBaselineParams {
            session_id: fresh.id().to_string(),
            root: 0,
            path: "a.txt".into(),
        })
        .await
        .unwrap();
    assert_eq!(head.source, BaselineSource::Head);
    assert_eq!(
        head.text.as_deref(),
        Some(
            "one
"
        )
    );
    assert!(!head.agent_changed_this_session);

    // A tool holds `a.txt`: the rewind lets nothing go and takes nothing until it is let go.
    let held = file_locks::key_for(&dir.join("a.txt")).unwrap();
    let others = [
        file_locks::key_for(&dir.join("new.txt")).unwrap(),
        file_locks::key_for(&dir.join("b.txt")).unwrap(),
    ];
    let tool = file_locks::lock(&held).await;
    let rewind = tokio::spawn({
        let state = Arc::clone(&state);
        let id = id.clone();
        async move {
            let mut connection = connect(&state).await;
            call(
                &mut connection,
                "session.rewind",
                json!({"session_id": id, "checkpoint": 1, "mode": "files"}),
            )
            .await
        }
    });
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(
        !rewind.is_finished(),
        "the rewind went on while a tool held a file"
    );
    assert_eq!(
        read(dir.join("a.txt")),
        "two
",
        "nothing was written yet"
    );
    for key in &others {
        assert!(
            !file_locks::holds(key),
            "the rewind holds a lock while it waits"
        );
    }
    drop(tool);
    tokio::time::timeout(Duration::from_secs(30), rewind)
        .await
        .expect("the rewind finishes once the tool lets go")
        .unwrap()
        .unwrap();
    assert_eq!(
        read(dir.join("a.txt")),
        "one
"
    );
    for key in others.iter().chain([&held]) {
        assert!(!file_locks::holds(key), "the lock table still holds a key");
    }
}

/// A rewind requested while a turn runs is refused with the reason. (The plan words this as
/// "stops the turn"; `Session::stop` only pauses a turn, which then stays running, and the
/// engine has no call that ends one, so the refusal stands until that exists.)
#[tokio::test]
async fn a_rewind_during_a_turn_is_refused_while_the_engine_cannot_end_a_turn() {
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let id = edited(&state, &dir).await;
    let session = state.session(&id).unwrap();
    session.send("slow".into()).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let mut connection = connect(&state).await;
    let refused = call(
        &mut connection,
        "session.rewind",
        json!({"session_id": id, "checkpoint": 1, "mode": "files"}),
    )
    .await
    .expect_err("a rewind during a turn is refused");
    assert!(refused.contains("a turn is running"), "{refused}");
    assert_eq!(
        read(dir.join("a.txt")),
        "two
"
    );
    session.stop();
}

/// An `edit_file` that waits for approval holds no lock: a parallel `files.stat` answers and
/// the file's lock is free until the tool runs.
#[tokio::test]
async fn an_edit_waiting_for_approval_holds_no_lock() {
    use imperium_api::PermissionMode;
    use imperium_protocol::methods::{FileRef, FilesStatParams};
    use imperium_protocol::session::PermissionDecision;
    use imperium_tools::file_locks;
    let repo = repository();
    let dir = repo.path().to_path_buf();
    let url = serve(dir.clone()).await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let (session, mut events) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    session.set_permission_mode(PermissionMode::Ask);
    session.send("approve".into()).unwrap();
    let request = loop {
        let event = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .expect("an approval request")
            .unwrap();
        if let SessionEvent::PermissionRequested {
            request_id, tool, ..
        } = event.event
        {
            assert_eq!(tool, "edit_file");
            break request_id;
        }
    };
    let key = file_locks::key_for(&dir.join("b.txt")).unwrap();
    assert!(
        !file_locks::holds(&key),
        "a waiting approval holds the file's lock"
    );
    let stat = state
        .files_stat(FilesStatParams {
            session_id: session.id().to_string(),
            files: vec![FileRef {
                root: 0,
                path: "b.txt".into(),
            }],
            with_hash: true,
        })
        .await
        .unwrap();
    assert!(stat.files[0].exists);
    session.respond(request, PermissionDecision::Allow).unwrap();
    for _ in 0..100 {
        if read(dir.join("b.txt"))
            == "kept
"
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        read(dir.join("b.txt")),
        "kept
"
    );
    assert!(!file_locks::holds(&key));
}
