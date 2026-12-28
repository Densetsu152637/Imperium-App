//! Branching and comparison: `session.branch` copies a session's journal and
//! conversation up to a message into a new session that carries on independently;
//! `session.compare` sends one message to branches on several models, tagged with a shared
//! comparison id; `session.compare_pick` keeps one and archives the rest.

use crate::common::events::replies;

use crate::common::events::after_turns;

use crate::common::config::fake_daemon as daemon;
use crate::common::git::unsigned as git;
use crate::common::rpc::reply_message_30 as call;

use std::path::Path;
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::methods::{
    SessionBranchResult, SessionComparePickResult, SessionCompareResult,
};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use serde_json::{Value, json};

/// A model that answers `seen:<user messages in the conversation>:<model>`.
async fn serve() -> String {
    crate::common::http::serve_completions(|axum::Json(body): axum::Json<Value>| async move {
        let users = body["messages"].as_array().map_or(0, |messages| {
            messages.iter().filter(|m| m["role"] == "user").count()
        });
        let model = body["model"].as_str().unwrap_or_default();
        let chunk = json!({"choices": [{"delta": {"content": format!("seen:{users}:{model}")}}]});
        (
            [("content-type", "text/event-stream")],
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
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

fn prompts(history: &[AgentEvent]) -> Vec<String> {
    history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::TurnStarted { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn index_of_turn(history: &[AgentEvent], text: &str) -> u32 {
    history
        .iter()
        .position(|event| {
            matches!(&event.event, SessionEvent::TurnStarted { text: said, .. } if said == text)
        })
        .unwrap()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn a_branch_has_the_messages_up_to_its_point_and_continues_on_its_own() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    for (turn, text) in ["one", "two", "three"].into_iter().enumerate() {
        session.send(text.into()).unwrap();
        after_turns(&state, &id, turn + 1).await;
    }
    let history = after_turns(&state, &id, 3).await;
    assert_eq!(replies(&history), ["seen:1:m", "seen:2:m", "seen:3:m"]);

    // Branch at the message "three": the turn is left out and its text comes back.
    let at = index_of_turn(&history, "three");
    let branched: SessionBranchResult = serde_json::from_value(
        call(
            &mut connection,
            "session.branch",
            json!({"session_id": id, "at": at}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(branched.prompt.as_deref(), Some("three"));
    assert!(!branched.worktree);
    let branch = state
        .session(&branched.session_id)
        .expect("the branch runs");
    let (copied, _) = branch.subscribe_with_history();
    assert_eq!(
        prompts(&copied),
        ["one", "two"],
        "exactly the messages before it"
    );
    assert_eq!(copied.len(), at as usize);
    let summary = state.summary(&branch);
    let origin = summary
        .branched_from
        .expect("it records where it came from");
    assert_eq!((origin.session_id.as_str(), origin.at), (id.as_str(), at));
    assert!(summary.title.ends_with("(branch)"));

    // Both go on from the same point without affecting each other.
    branch.send("four".into()).unwrap();
    session.send("five".into()).unwrap();
    let branch_history = after_turns(&state, &branched.session_id, 3).await;
    let source_history = after_turns(&state, &id, 4).await;
    assert_eq!(prompts(&branch_history), ["one", "two", "four"]);
    assert_eq!(
        replies(&branch_history),
        ["seen:1:m", "seen:2:m", "seen:3:m"]
    );
    assert_eq!(prompts(&source_history), ["one", "two", "three", "five"]);
    assert_eq!(
        replies(&source_history),
        ["seen:1:m", "seen:2:m", "seen:3:m", "seen:4:m"]
    );

    // On a reply, the whole turn is kept. The branch itself can be branched again.
    let on_reply = index_of_turn(&source_history, "two") + 1;
    let again: SessionBranchResult = serde_json::from_value(
        call(
            &mut connection,
            "session.branch",
            json!({"session_id": branched.session_id, "at": on_reply, "title": "second look"}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(again.prompt, None);
    let (second, _) = state
        .session(&again.session_id)
        .expect("the second branch runs")
        .subscribe_with_history();
    assert_eq!(prompts(&second), ["one", "two"]);
    assert_eq!(replies(&second), ["seen:1:m", "seen:2:m"]);

    // Unknown events are refused.
    let refused = call(
        &mut connection,
        "session.branch",
        json!({"session_id": id, "at": 99999}),
    )
    .await;
    assert!(refused.is_err());
}

#[tokio::test]
async fn a_comparison_runs_each_model_on_its_own_branch_and_a_pick_archives_the_rest() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    session.send("setup".into()).unwrap();
    after_turns(&state, &id, 1).await;

    // One model, or an empty message, is not a comparison.
    assert!(
        call(
            &mut connection,
            "session.compare",
            json!({"session_id": id, "message": "go", "models": ["fake:m"]}),
        )
        .await
        .is_err()
    );

    let compared: SessionCompareResult = serde_json::from_value(
        call(
            &mut connection,
            "session.compare",
            json!({"session_id": id, "message": "compare me", "models": ["fake:m", "fake:n"]}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(compared.branches.len(), 2);
    let mut said = Vec::new();
    for branch in &compared.branches {
        let history = after_turns(&state, &branch.session_id, 2).await;
        assert_eq!(prompts(&history), ["setup", "compare me"]);
        said.push(replies(&history)[1].clone());
        let summary = state.summary(&state.session(&branch.session_id).unwrap());
        assert_eq!(
            summary.comparison_id.as_deref(),
            Some(compared.comparison_id.as_str())
        );
        assert_eq!(summary.branched_from.unwrap().session_id, id);
    }
    said.sort();
    assert_eq!(
        said,
        ["seen:2:m", "seen:2:n"],
        "each branch ran on its model"
    );
    // The source was not touched.
    assert_eq!(
        prompts(&after_turns(&state, &id, 1).await),
        ["setup"],
        "the source did not get the message"
    );

    let keep = compared.branches[0].session_id.clone();
    let other = compared.branches[1].session_id.clone();
    let picked: SessionComparePickResult = serde_json::from_value(
        call(
            &mut connection,
            "session.compare_pick",
            json!({"comparison_id": compared.comparison_id, "session_id": keep}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(picked.kept, keep);
    assert_eq!(picked.archived, std::slice::from_ref(&other));
    assert!(state.session(&keep).is_some());
    assert!(state.session(&other).is_none());
    let archived = state.archived_sessions();
    let archived = archived
        .iter()
        .find(|summary| summary.session_id == other)
        .expect("the other branch is archived");
    assert_eq!(
        archived.comparison_id.as_deref(),
        Some(compared.comparison_id.as_str())
    );

    // A session outside the comparison cannot be picked.
    assert!(
        call(
            &mut connection,
            "session.compare_pick",
            json!({"comparison_id": compared.comparison_id, "session_id": id}),
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_branch_with_a_worktree_gets_the_files_of_its_point_and_leaves_the_source_alone() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "committed\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&dir.display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    session.send("hello".into()).unwrap();
    let history = after_turns(&state, &id, 1).await;
    // Work the session's files hold at this point, committed or not.
    std::fs::write(dir.join("a.txt"), "edited\n").unwrap();
    std::fs::write(dir.join("new.txt"), "untracked\n").unwrap();
    let before = git(dir, &["status", "--porcelain"]);

    let at = u32::try_from(history.len() - 1).unwrap();
    let branched: SessionBranchResult = serde_json::from_value(
        call(
            &mut connection,
            "session.branch",
            json!({"session_id": id, "at": at, "worktree": true}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(branched.worktree);
    let branch = state.summary(&state.session(&branched.session_id).unwrap());
    assert_eq!(branch.worktrees.len(), 1);
    let tree = Path::new(&branch.worktrees[0].path);
    assert_ne!(tree, dir, "the branch works in a worktree of its own");
    assert_eq!(
        std::fs::read_to_string(tree.join("a.txt")).unwrap(),
        "edited\n"
    );
    assert_eq!(
        std::fs::read_to_string(tree.join("new.txt")).unwrap(),
        "untracked\n"
    );
    assert_eq!(
        git(dir, &["status", "--porcelain"]),
        before,
        "the source's files"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "edited\n"
    );
}

async fn session_count(connection: &mut Connection) -> usize {
    call(connection, "session.list", json!({})).await.unwrap()["sessions"]
        .as_array()
        .unwrap()
        .len()
}

/// A repository, an environment on it, and a session on a worktree of its own with one finished
/// turn and a file it has not committed.
async fn session_on_a_worktree(
    state: &Arc<DaemonState>,
    connection: &mut Connection,
    repo: &Path,
) -> (String, std::path::PathBuf) {
    git(repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "committed\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "init"]);
    let env = call(
        connection,
        "environments.create",
        json!({"name": "Repo", "folders": [repo]}),
    )
    .await
    .unwrap();
    let created = call(
        connection,
        "session.create",
        json!({"environment_id": env["id"], "worktree": true}),
    )
    .await
    .unwrap();
    let id = created["session_id"].as_str().unwrap().to_string();
    let tree = std::path::PathBuf::from(created["worktrees"][0]["path"].as_str().unwrap());
    state.session(&id).unwrap().send("hello".into()).unwrap();
    after_turns(state, &id, 1).await;
    std::fs::write(tree.join("dirty.txt"), "uncommitted work\n").unwrap();
    (id, tree)
}

#[tokio::test]
async fn a_failed_comparison_leaves_no_branches_and_never_removes_the_sources_worktree() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (id, tree) = session_on_a_worktree(&state, &mut connection, repo.path()).await;
    let before = session_count(&mut connection).await;
    let worktrees = git(repo.path(), &["worktree", "list"]);

    // Branches sharing the source's worktree: the failure drops them, not the source's files.
    state.inject_compare_failure(2);
    let shared = call(
        &mut connection,
        "session.compare",
        json!({"session_id": id, "message": "go", "models": ["fake:m", "fake:n"], "worktree": false}),
    )
    .await;
    assert!(shared.is_err());
    assert_eq!(
        std::fs::read_to_string(tree.join("dirty.txt")).unwrap(),
        "uncommitted work\n",
        "the source's uncommitted work survives"
    );
    assert!(state.session(&id).is_some());
    assert_eq!(
        session_count(&mut connection).await,
        before,
        "no new sessions"
    );

    // Branches with worktrees of their own: theirs are removed again, the source's stays.
    let own = call(
        &mut connection,
        "session.compare",
        json!({"session_id": id, "message": "go", "models": ["fake:m", "fake:n"], "worktree": true}),
    )
    .await;
    assert!(own.is_err());
    assert_eq!(session_count(&mut connection).await, before);
    assert_eq!(
        git(repo.path(), &["worktree", "list"]),
        worktrees,
        "no leaked worktrees"
    );
    assert!(tree.join("dirty.txt").exists());
}

#[tokio::test]
async fn deleting_a_branch_that_shares_the_sources_worktree_leaves_it() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (id, tree) = session_on_a_worktree(&state, &mut connection, repo.path()).await;
    let history = after_turns(&state, &id, 1).await;
    let branched: SessionBranchResult = serde_json::from_value(
        call(
            &mut connection,
            "session.branch",
            json!({"session_id": id, "at": history.len() - 1}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    call(
        &mut connection,
        "session.delete",
        json!({"session_id": branched.session_id, "remove_worktrees": true}),
    )
    .await
    .unwrap();
    assert!(
        tree.join("dirty.txt").exists(),
        "the source still has its worktree"
    );
}

/// A session known only by a `.meta.json` on disk (not running, not archived: not resumed yet or
/// past `agents.resume_days`) still owns its worktree, so deleting the session that made it
/// leaves it.
#[tokio::test]
async fn deleting_a_session_leaves_a_worktree_only_a_meta_file_records() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (id, tree) = session_on_a_worktree(&state, &mut connection, repo.path()).await;
    let sessions = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let meta = json!({
        "project_dir": repo.path(),
        "worktrees": [{
            "folder": repo.path(),
            "path": tree,
            "branch": "imperium/ghost",
            "repo": repo.path(),
        }],
    });
    std::fs::write(sessions.join("ghost.meta.json"), meta.to_string()).unwrap();

    call(
        &mut connection,
        "session.delete",
        json!({"session_id": id, "remove_worktrees": true}),
    )
    .await
    .unwrap();
    assert!(
        tree.join("dirty.txt").exists(),
        "the worktree the other recorded session works in stays"
    );
}

#[tokio::test]
async fn only_known_sessions_can_be_branched() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    for id in ["../../x", "..", "nope", ""] {
        let refused = call(
            &mut connection,
            "session.branch",
            json!({"session_id": id, "at": 0}),
        )
        .await;
        assert!(refused.is_err(), "{id:?}");
    }
}

#[tokio::test]
async fn a_branch_with_a_worktree_runs_no_hook_from_the_repository() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (id, _tree) = session_on_a_worktree(&state, &mut connection, repo.path()).await;
    // Planted after the source's own worktree exists, so only the branch's could run it.
    let marker = home.path().join("hook-ran");
    let hooks = repo.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join("post-checkout"),
        format!(
            "#!/bin/sh\ntouch '{}'\n",
            marker.display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            hooks.join("post-checkout"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let history = after_turns(&state, &id, 1).await;
    let branched: SessionBranchResult = serde_json::from_value(
        call(
            &mut connection,
            "session.branch",
            json!({"session_id": id, "at": history.len() - 1, "worktree": true}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(branched.worktree);
    assert!(!marker.exists(), "the post-checkout hook did not run");
}

#[tokio::test]
async fn a_branch_keeps_its_own_copy_of_the_tool_results_its_conversation_points_at() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let sessions = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions");
    let parent_results = sessions.join(format!("{id}.results"));
    std::fs::create_dir_all(&parent_results).unwrap();
    std::fs::write(parent_results.join("1-grep.txt"), "the whole output").unwrap();
    // A result the conversation never names (saved after the branch point, say).
    std::fs::write(parent_results.join("2-grep.txt"), "not in the branch").unwrap();
    // A message that names the saved file, as a tool result's notice does.
    session
        .send(format!(
            "Full output saved to {}",
            parent_results.join("1-grep.txt").display()
        ))
        .unwrap();
    after_turns(&state, &id, 1).await;

    let branched: SessionBranchResult = serde_json::from_value(
        call(&mut connection, "session.branch", json!({"session_id": id}))
            .await
            .unwrap(),
    )
    .unwrap();
    let child = branched.session_id;
    let child_results = sessions.join(format!("{child}.results"));
    assert_eq!(
        std::fs::read_to_string(child_results.join("1-grep.txt")).unwrap(),
        "the whole output"
    );
    // Only the file the branch's conversation names is copied.
    assert!(!child_results.join("2-grep.txt").exists());
    let messages = std::fs::read_to_string(imperium_engine::messages_path(
        &sessions.join(format!("{child}.jsonl")),
    ))
    .unwrap();
    assert!(messages.contains(&format!("{child}.results")), "{messages}");
    assert!(!messages.contains(&format!("{id}.results")), "{messages}");

    // The parent can go: the branch's paths stay valid.
    state.delete_session(&id, false).unwrap();
    assert!(!parent_results.exists());
    assert!(child_results.join("1-grep.txt").is_file());
}

#[tokio::test]
async fn a_branch_keeps_its_own_copy_of_the_ejected_scopes_its_conversation_names() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let sessions = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions");
    let parent_scopes = sessions.join(format!("{id}.scopes"));
    // The scope store keeps one folder per agent; the root agent's is `root`.
    let parent_root = parent_scopes.join("root");
    std::fs::create_dir_all(&parent_root).unwrap();
    let file = |scope: u32, content: &str| {
        serde_json::json!({
            "v": 1, "id": scope, "kind": "explicit", "title": "t", "state": "ejected",
            "opened_at_message": 1, "closed_at_message": 2, "untrusted": false,
            "parts": [{"role": "tool", "tool_name": "grep", "arguments": null,
                "content": content, "category": "tool_results",
                "label": "workspace_file", "untrusted": false}],
            "written_at": 1,
        })
        .to_string()
    };
    // Scope 1 holds a spill notice into the parent's results folder; scope 2 is ejected later.
    let notice = format!("Full output saved to {id}.results/1-grep.txt");
    std::fs::write(parent_root.join("1.json"), file(1, &notice)).unwrap();
    std::fs::write(parent_root.join("2.json"), file(2, "after the branch")).unwrap();
    // A message that carries the stub of scope 1, as an ejected conversation does.
    session.send("[ejected: scope 1]".to_string()).unwrap();
    after_turns(&state, &id, 1).await;

    let branched: SessionBranchResult = serde_json::from_value(
        call(&mut connection, "session.branch", json!({"session_id": id}))
            .await
            .unwrap(),
    )
    .unwrap();
    let child = branched.session_id;
    let child_scopes = sessions.join(format!("{child}.scopes")).join("root");
    let copied = std::fs::read_to_string(child_scopes.join("1.json")).unwrap();
    assert!(
        copied.contains(&format!("{child}.results/1-grep.txt")),
        "{copied}"
    );
    assert!(!copied.contains(&format!("{id}.results")), "{copied}");
    assert!(!child_scopes.join("2.json").exists());

    // The parent can go: the branch's copy stays.
    state.delete_session(&id, false).unwrap();
    assert!(!parent_scopes.exists());
    assert!(child_scopes.join("1.json").is_file());
}

#[tokio::test]
async fn a_branch_owes_no_report_of_the_session_it_came_from() {
    let url = serve().await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), &url);
    let mut connection = connect(&state).await;
    let (session, _) = state
        .create_session(&folder.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    session.send("one".into()).unwrap();
    let history = after_turns(&state, &id, 1).await;

    let sessions = imperium_config::Paths::under(home.path())
        .data_dir()
        .join("sessions");
    let record = |id: &str| -> Value {
        let text = std::fs::read_to_string(sessions.join(format!("{id}.meta.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let mut owing = record(&id);
    owing["report_owed"] = json!({"parent": "s-parent"});
    std::fs::write(sessions.join(format!("{id}.meta.json")), owing.to_string()).unwrap();

    let at = index_of_turn(&history, "one");
    let branched = call(
        &mut connection,
        "session.branch",
        json!({"session_id": id, "at": at}),
    )
    .await
    .unwrap();
    let branch = branched["session_id"].as_str().unwrap();
    assert!(
        record(branch).get("report_owed").is_none(),
        "{}",
        record(branch)
    );
}
