//! A session whose folder is a parent of many repositories: auto-fix works for the repository of
//! the pull request that session follows, without each repository being registered, and no
//! other session of the environment (or repository under the folder) is bound by it.

mod common;

use common::rpc::response_id_5 as call;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use imperium_core::{Connection, DaemonState};
use imperium_github::{HttpGitHub, StaticToken};
use imperium_github_fake::FakeGithub;
use imperium_protocol::jsonrpc::{Outcome, codes};
use serde_json::json;

const TOKEN: &str = "ghp_PARENTFOLDERSENTINEL0123456789abc";
const REPOS: usize = 6;
const K: usize = 3;

fn settings() -> imperium_config::Settings {
    imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn repo(parent: &Path, name: &str) {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    let url = format!("https://github.com/owner/{name}.git");
    git(&dir, &["remote", "add", "origin", &url]);
}

/// The repository of the pull request the session follows, if any.
async fn followed(connection: &mut Connection, session: &str) -> Option<String> {
    let status = call(
        connection,
        "pull_requests.status",
        json!({"session_id": session}),
    )
    .await;
    match status.outcome {
        Outcome::Result(status) => status["repo"].as_str().map(str::to_string),
        Outcome::Error(_) => None,
    }
}

fn pr_url(index: usize) -> String {
    format!("https://github.com/owner/r{index}/pull/7")
}

#[tokio::test]
async fn only_the_session_that_follows_a_pull_request_has_it_whatever_repositories_lie_under_its_folder()
 {
    let fake = FakeGithub::start(TOKEN).await;
    let parent = tempfile::tempdir().unwrap();
    for n in 0..REPOS {
        fake.add_repo(&format!("owner/r{n}"));
        fake.add_pr(&format!("owner/r{n}"), 7, "A change", "feature", "abc123");
        repo(parent.path(), &format!("r{n}"));
    }
    let home = tempfile::tempdir().unwrap();
    let daemon = DaemonState::new(imperium_config::Paths::under(home.path()), settings(), None);
    let github = HttpGitHub::new(&fake.url(), Arc::new(StaticToken::new(TOKEN))).unwrap();
    daemon.pr_monitor().attach(Arc::new(github));
    let folder = parent.path().display().to_string();
    let (made, _) = daemon.create_session(&folder, None).unwrap();
    let (other, _) = daemon.create_session(&folder, None).unwrap();
    let mut connection = Connection::new(Arc::clone(&daemon));
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": {"major": 0, "minor": 58}});
    call(&mut connection, "system.handshake", handshake).await;

    // The session that made the pull request in repository K follows it, and turns auto-fix on,
    // with no repository registered.
    let bound = call(
        &mut connection,
        "pull_requests.bind",
        json!({"session_id": made.id(), "url": pr_url(K)}),
    )
    .await;
    assert!(matches!(bound.outcome, Outcome::Result(_)), "{bound:?}");
    let monitored = call(
        &mut connection,
        "pull_requests.set_monitor",
        json!({"session_id": made.id(), "url": pr_url(K), "auto_fix": true}),
    )
    .await;
    match monitored.outcome {
        Outcome::Result(status) => assert_eq!(status["auto_fix"], true),
        Outcome::Error(error) => panic!("{error:?}"),
    }
    assert_eq!(
        followed(&mut connection, made.id()).await,
        Some(format!("owner/r{K}"))
    );

    // Nothing else is bound: not the other session of the environment.
    assert_eq!(followed(&mut connection, other.id()).await, None);
    // A repository that is not under the session's folder is still refused.
    let outside = call(
        &mut connection,
        "pull_requests.bind",
        json!({"session_id": other.id(), "url": "https://github.com/someone/else/pull/1"}),
    )
    .await;
    match outside.outcome {
        Outcome::Error(error) => assert_eq!(error.code, codes::INVALID_PARAMS),
        Outcome::Result(value) => panic!("bound {value}"),
    }
    // The other session may attach a pull request of a repository under its folder itself.
    let attached = call(
        &mut connection,
        "pull_requests.bind",
        json!({"session_id": other.id(), "url": pr_url(1)}),
    )
    .await;
    assert!(matches!(attached.outcome, Outcome::Result(_)));
    assert_eq!(
        followed(&mut connection, other.id()).await,
        Some("owner/r1".into())
    );
    assert_eq!(
        followed(&mut connection, made.id()).await,
        Some(format!("owner/r{K}")),
        "the first session still follows its own"
    );
}
