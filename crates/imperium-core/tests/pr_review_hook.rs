//! The `github.pr.review` hook event: the daemon raises it, from the poll that reads a bound pull
//! request's new reviews and comments, in the session that owns the pull request. It is read-only
//! for hooks and plugins: the hook runs detached, what it answers (a block included) changes
//! nothing, and its payload says who commented and of what kind but carries no comment text.

mod common;

#[path = "common/pr_world.rs"]
mod pr_world;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::routing::post;
use pr_world::{Poll, REPO, Script, TOKEN, World};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// An HTTP hook endpoint that records every payload and answers with a block.
async fn endpoint() -> (String, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    let app = Router::new().route(
        "/hook",
        post(move |axum::Json(body): axum::Json<Value>| {
            let kept = Arc::clone(&kept);
            async move {
                kept.lock().unwrap().push(body);
                axum::Json(json!({"decision": "block", "reason": "no"}))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, seen)
}

async fn events(seen: &Arc<Mutex<Vec<Value>>>, count: usize) -> Vec<Value> {
    for _ in 0..50 {
        if seen.lock().unwrap().len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    seen.lock().unwrap().clone()
}

#[tokio::test]
async fn new_comments_raise_the_event_in_the_owning_session_without_their_text() {
    let (url, seen) = endpoint().await;
    let mut world = World::new(
        Script::new(vec![], "Looked at it; nothing to change."),
        &format!("[[hooks]]\nevent = \"github.pr.review\"\nurl = \"{url}\"\ntimeout_s = 5\n"),
    )
    .await;
    let session = world.new_session();
    let id = session.id().to_string();
    world
        .fake
        .add_issue_comment(REPO, 7, "alice", "MEMBER", "An older remark.");
    world.arm(&session).await;
    // What was there when the switch went on is not told of.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(seen.lock().unwrap().is_empty());

    // A comment from someone without write access wakes nothing, and is told of.
    world.fake.add_issue_comment(
        REPO,
        7,
        "bob",
        "NONE",
        "SECRET-PLEASE-HOOK-SHOULD-NOT-SEE-THIS",
    );
    world.quiet(Poll::Monitor).await;
    let told = events(&seen, 1).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["hook_event"], "github.pr.review");
    assert_eq!(told[0]["session_id"], id);
    assert_eq!(told[0]["repo"], REPO);
    assert_eq!(told[0]["pull_request"], 7);
    let comments = told[0]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0]["author"], "bob");
    assert_eq!(comments[0]["kind"], "conversation_comment");
    assert_eq!(comments[0]["write_access"], false);

    // A comment from a writer wakes the session although the hook answered "block": the event
    // only observes. It is told of once, with a review's kind.
    world.fake.add_review(
        REPO,
        7,
        "alice",
        "MEMBER",
        "SECRET-PLEASE-HOOK-SHOULD-NOT-SEE-THAT",
    );
    let wake = world
        .run(
            Poll::Monitor,
            |_| (true, None),
            &["nothing", "pushed", "failed"],
        )
        .await;
    assert_eq!(wake.statuses, ["started", "nothing"], "{wake:?}");
    let told = events(&seen, 2).await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told[1]["comments"][0]["kind"], "review");
    assert_eq!(told[1]["comments"][0]["write_access"], true);

    // Nothing told of twice, and no text or token in any payload.
    world.quiet(Poll::Monitor).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let all = serde_json::to_string(&*seen.lock().unwrap()).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 2, "{all}");
    assert!(!all.contains("SECRET-PLEASE"), "{all}");
    assert!(!all.contains(TOKEN), "{all}");
}

#[tokio::test]
async fn no_hook_configured_means_nothing_is_sent_and_nothing_changes() {
    let mut world = World::new(Script::new(vec![], "Nothing to change."), "").await;
    let session = world.new_session();
    world.arm(&session).await;
    world
        .fake
        .add_issue_comment(REPO, 7, "alice", "MEMBER", "Please look.");
    let wake = world
        .run(
            Poll::Monitor,
            |_| (true, None),
            &["nothing", "pushed", "failed"],
        )
        .await;
    assert_eq!(wake.statuses, ["started", "nothing"], "{wake:?}");
}
