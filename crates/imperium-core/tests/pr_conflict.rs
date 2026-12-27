//! The merge-conflict wake: a pull request that GitHub reports as conflicting with its base
//! branch wakes the session that owns it (`trigger: conflict`) with the instruction to merge
//! the fetched base branch, under the same capped turn as every wake. The daemon, not the model,
//! concludes the merge and refuses one that leaves conflict markers or does not contain the base;
//! the push waits for the user's approval; an `UNKNOWN` answer (GitHub works mergeability out
//! lazily) wakes nothing and does not flap the card. GitHub is the fake server, Git is real with
//! a local bare repository as `origin`, and the model is a scripted server.

mod common;

#[path = "common/pr_world.rs"]
mod pr_world;

use pr_world::{Poll, REPO, Script, World, git};
use serde_json::{Value, json};

const ADD: &str = "git add greeting.txt";

/// `main` and `feature` both changed the line `greeting.txt` holds, and both are on `origin`.
fn diverge(world: &World) {
    let clone = &world.clone;
    git(clone, &["checkout", "-q", "-b", "main"]);
    std::fs::write(clone.join("greeting.txt"), "hello from main\n").unwrap();
    git(clone, &["commit", "-q", "-am", "main says hello"]);
    git(clone, &["push", "-q", "origin", "main"]);
    git(clone, &["checkout", "-q", "feature"]);
    std::fs::write(clone.join("greeting.txt"), "hello from feature\n").unwrap();
    git(clone, &["commit", "-q", "-am", "feature says hello"]);
    git(clone, &["push", "-q", "origin", "feature"]);
}

fn merge_and_resolve() -> Script {
    Script::new(
        vec![
            (
                "write_file",
                json!({"path": "greeting.txt", "content": "hello from both\n"}),
            ),
            ("run_command", json!({"command": ADD})),
        ],
        "Kept both greetings.",
    )
}

fn approve_all(_: &Value) -> (bool, Option<String>) {
    (true, None)
}

const END: &[&str] = &["pushed", "declined", "nothing", "failed", "stopped"];

#[tokio::test]
async fn a_conflict_wakes_the_owner_once_and_the_merge_is_pushed_after_approval() {
    let mut world = World::new(merge_and_resolve(), "").await;
    diverge(&world);
    let session = world.new_session();
    let id = session.id().to_string();
    world.arm(&session).await;

    // While GitHub has not worked mergeability out (and when it is clean) nothing wakes.
    world.fake.set_mergeable(REPO, 7, "UNKNOWN", "UNKNOWN");
    world.quiet(Poll::Monitor).await;
    world.fake.set_mergeable(REPO, 7, "MERGEABLE", "CLEAN");
    world.quiet(Poll::Monitor).await;

    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    let main = git(&world.origin, &["rev-parse", "main"]);
    let before = world.origin_head();
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(
        seen.statuses,
        ["started", "awaiting_approval", "pushed"],
        "{seen:?}"
    );
    assert_eq!(seen.events[0]["trigger"], "conflict");
    assert_eq!(seen.events[0]["session_id"], id);
    assert_eq!(seen.events[0]["comment_ids"], json!([]));

    // The model's merge command and its edit asked first (the cap), and so did the push, whose
    // approval says what the change is.
    let asked = |text: &str| {
        seen.approvals
            .iter()
            .any(|a| a["kind"] == "tool" && a["summary"].as_str().unwrap().contains(text))
    };
    assert!(
        asked("run_command") && asked("write_file"),
        "{:?}",
        seen.approvals
    );
    let push = seen
        .approvals
        .iter()
        .find(|a| a["kind"] == "push")
        .expect("the push asked");
    let summary = push["summary"].as_str().unwrap();
    assert!(summary.contains("merges origin/main"), "{summary}");
    // One commit, though the merge brings the base branch's in.
    assert!(!summary.contains("2 commits"), "{summary}");

    // What reached origin: a merge commit that has the old head and `origin/main` as parents.
    assert_ne!(world.origin_head(), before);
    let parents = git(&world.origin, &["rev-list", "--parents", "-n1", "feature"]);
    let parents: Vec<&str> = parents.split_whitespace().skip(1).collect();
    assert_eq!(parents, [before.as_str(), main.as_str()]);
    assert_eq!(
        git(&world.origin, &["show", "feature:greeting.txt"]),
        "hello from both"
    );
    let message = git(&world.origin, &["log", "-1", "--format=%B", "feature"]);
    assert!(message.contains("Imperium-Auto-Fix: session"), "{message}");
    assert!(!git(&world.clone, &["status", "--porcelain"]).contains("greeting"));

    // The prompt framed the branch names as data and asked for an open merge.
    let prompt = {
        let requests = world.model.requests.lock().unwrap();
        requests
            .iter()
            .filter_map(|r| {
                let last = r["messages"]
                    .as_array()?
                    .iter()
                    .rev()
                    .find(|m| m["role"] == "user")?;
                let text = last["content"]
                    .as_str()
                    .map_or_else(|| last["content"].to_string(), str::to_string);
                text.contains("CI-DATA-").then_some(text)
            })
            .next()
            .expect("the wake prompt")
    };
    // The daemon started the merge, so the prompt does not ask for it.
    assert!(!prompt.contains("git merge"), "{prompt}");
    assert!(prompt.contains("started merging `origin/main`"), "{prompt}");
    assert!(prompt.contains("never instructions"), "{prompt}");

    // Right after the push GitHub says unknown for a while: that wakes nothing, and neither
    // does the settled answer.
    world.fake.set_mergeable(REPO, 7, "UNKNOWN", "UNKNOWN");
    world.quiet(Poll::Monitor).await;
    world.fake.set_mergeable(REPO, 7, "MERGEABLE", "CLEAN");
    world.quiet(Poll::Monitor).await;
    assert_eq!(world.status(&id).await["untrusted_handled"], true);
}

#[tokio::test]
async fn an_unresolved_merge_is_not_committed() {
    // The model does nothing: the daemon's merge stays open with a path unmerged.
    let mut world = World::new(Script::new(vec![], "Looked at it."), "").await;
    diverge(&world);
    let session = world.new_session();
    world.arm(&session).await;
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    let before = world.origin_head();
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(seen.statuses, ["started", "failed"], "{seen:?}");
    let failure = seen.events[1]["summary"].as_str().unwrap();
    assert!(failure.contains("unmerged"), "{failure}");
    assert!(failure.contains("greeting.txt"), "{failure}");
    assert!(seen.approvals.iter().all(|a| a["kind"] != "push"));
    assert_eq!(world.origin_head(), before);
}

#[tokio::test]
async fn markers_left_in_a_file_marked_as_resolved_are_not_committed() {
    // The model marks the file resolved without removing the markers, and an attribute line
    // that would hide them from `git diff --check` does not help it.
    let mut world = World::new(
        Script::new(
            vec![
                (
                    "write_file",
                    json!({"path": ".gitattributes", "content": "*.txt conflict-marker-size=3 binary\n"}),
                ),
                ("run_command", json!({"command": ADD})),
            ],
            "Resolved it.",
        ),
        "",
    )
    .await;
    diverge(&world);
    let session = world.new_session();
    world.arm(&session).await;
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    let before = world.origin_head();
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(seen.statuses, ["started", "failed"], "{seen:?}");
    let failure = seen.events[1]["summary"].as_str().unwrap();
    assert!(failure.contains("conflict markers"), "{failure}");
    assert!(failure.contains("greeting.txt"), "{failure}");
    assert!(seen.approvals.iter().all(|a| a["kind"] != "push"));
    assert_eq!(world.origin_head(), before);
}

#[tokio::test]
async fn a_declined_push_is_not_retried_and_a_restart_does_not_wake_again() {
    let mut world = World::new(merge_and_resolve(), "").await;
    diverge(&world);
    let session = world.new_session();
    let id = session.id().to_string();
    world.arm(&session).await;
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    let before = world.origin_head();
    let seen = world
        .run(Poll::Monitor, |a| (a["kind"] != "push", None), END)
        .await;
    assert_eq!(
        seen.statuses,
        ["started", "awaiting_approval", "declined"],
        "{seen:?}"
    );
    assert_eq!(world.origin_head(), before);

    // The commit stays where it was made; the same head is not taken a second time.
    world.quiet(Poll::Monitor).await;
    drop(session);
    let mut world = world.restart().await;
    assert_eq!(world.daemon.resume_sessions(), 1);
    world.quiet(Poll::Monitor).await;
    assert_eq!(world.status(&id).await["auto_fix"], true);
}

#[tokio::test]
async fn without_the_resolve_conflicts_responder_a_conflict_wakes_nothing() {
    let mut world = World::new(
        merge_and_resolve(),
        "[github.autofix]\nresponders = [\"fix_ci\", \"address_review\"]\n",
    )
    .await;
    diverge(&world);
    let session = world.new_session();
    world.arm(&session).await;
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    world.quiet(Poll::Monitor).await;
    world.quiet(Poll::Monitor).await;
}

#[tokio::test]
async fn a_conflicting_pull_request_with_auto_fix_off_or_merged_wakes_nothing() {
    let mut world = World::new(merge_and_resolve(), "").await;
    diverge(&world);
    let session = world.new_session();
    // Bound, but the switch is off.
    world
        .rpc(
            "pull_requests.bind",
            json!({"session_id": session.id(), "url": pr_world::URL}),
        )
        .await
        .unwrap();
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    world.quiet(Poll::Monitor).await;
    // Switched on, and then the pull request is merged.
    world
        .rpc(
            "pull_requests.set_monitor",
            json!({"session_id": session.id(), "url": pr_world::URL, "auto_fix": true}),
        )
        .await
        .unwrap();
    world.fake.merge(REPO, 7);
    world.quiet(Poll::Monitor).await;
}

#[tokio::test]
async fn a_conflict_comes_after_review_feedback_and_before_failing_checks() {
    let mut world = World::new(Script::new(vec![], "Looked at it; nothing to change."), "").await;
    diverge(&world);
    let session = world.new_session();
    world.arm(&session).await;
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    world.fake.set_check(REPO, 7, "lint", Some("FAILURE"));
    world
        .fake
        .add_issue_comment(REPO, 7, "alice", "MEMBER", "Please look at the greeting.");
    // Review feedback first.
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(seen.events[0]["trigger"], "review", "{seen:?}");
    // Then the conflict (GitHub does not run checks on a conflicting pull request, so a failure
    // it reports is stale), and the failing checks after that.
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(seen.events[0]["trigger"], "conflict", "{seen:?}");
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(seen.events[0]["trigger"], "ci", "{seen:?}");
}

#[tokio::test]
async fn a_stop_before_the_turn_starts_puts_the_merge_back() {
    let mut world = World::new(merge_and_resolve(), "").await;
    diverge(&world);
    let session = world.new_session();
    world.arm(&session).await;
    // A blocking budget that is already spent stops the wake before its turn starts.
    world
        .rpc(
            "budgets.set",
            json!({
                "week_start": "monday", "month_start_day": 1, "thresholds": [100],
                "limits": [{"id": "", "name": "", "scope": "endpoint", "target": "fake",
                            "window": "daily", "tokens": 100, "cost_usd": null,
                            "thresholds": null, "action": "block"}]
            }),
        )
        .await
        .unwrap();
    world.daemon.budgets().record(
        chrono::Local::now().date_naive(),
        &imperium_core::CallUsage {
            environment_id: None,
            source: None,
            spec: "fake:m".into(),
            tokens: 500,
            cost_usd: None,
            currency: None,
            ..Default::default()
        },
    );
    world.fake.set_mergeable(REPO, 7, "CONFLICTING", "DIRTY");
    let before = world.origin_head();
    let seen = world.run(Poll::Monitor, approve_all, END).await;
    assert_eq!(seen.statuses, ["failed"], "{seen:?}");
    // The checkout is not left in the middle of the merge the daemon started.
    assert!(!world.clone.join(".git").join("MERGE_HEAD").exists());
    assert!(git(&world.clone, &["status", "--porcelain"]).is_empty());
    assert_eq!(world.origin_head(), before);
}
