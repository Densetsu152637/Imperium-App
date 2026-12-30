//! `packs.*` against a local Git repository standing in for a pack's source: a check only when
//! asked, a diff like the command line's, and a pin only for the hash the user read.

mod common;

use std::path::Path;
use std::sync::Arc;

use common::config::fake_daemon;
use common::rpc::{reply_message_60, request, result, user_connection};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::Outcome;
use imperium_workflow::update::{Diff, PackStore, Source, Sources};
use serde_json::{Value, json};

const RULE: &str = "# Git\n\nAsk before every push.\n";

fn git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn commit(repo: &Path, files: &[(&str, &str)], message: &str) {
    for (path, text) in files {
        let target = repo.join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, text).unwrap();
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
}

struct Fixture {
    home: tempfile::TempDir,
    repo: tempfile::TempDir,
    state: Arc<DaemonState>,
    connection: Connection,
}

/// A daemon with one source, `acw`, pointing at a repository with a first version.
fn fixture() -> Fixture {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    commit(
        repo.path(),
        &[
            ("AGENTS.md", "# Agents\n\n- Git: [Git](guides/git.md)\n"),
            ("guides/git.md", RULE),
        ],
        "v1",
    );
    let home = tempfile::tempdir().unwrap();
    let text = repo.path().to_string_lossy().replace('\\', "/");
    let mut sources = Sources::default();
    let source = Source {
        url: format!("file:///{}", text.trim_start_matches('/')),
        revision: None,
    };
    sources.add("acw", source).unwrap();
    let paths = imperium_config::Paths::under(home.path());
    sources.save(paths.config_dir()).unwrap();
    let state = fake_daemon(home.path(), "http://127.0.0.1:9/v1");
    let connection = user_connection(&state, 132);
    Fixture {
        home,
        repo,
        state,
        connection,
    }
}

impl Fixture {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        reply_message_60(&mut self.connection, method, params).await
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .await
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    fn store(&self) -> PackStore {
        PackStore::new(imperium_config::Paths::under(self.home.path()).data_dir())
    }

    fn pins(&self) -> Vec<String> {
        let pins = self.store().pins().unwrap();
        pins.into_values().map(|pin| pin.hash).collect()
    }

    /// Checks, accepts the first version, then commits one that loosens a rule and checks
    /// again. Returns the pinned and the pending hash.
    async fn loosened(&mut self) -> (String, String) {
        let row = self.ok("packs.check", json!({"name": "acw"})).await;
        let first = row["pending"]["hash"].as_str().unwrap().to_string();
        self.ok("packs.accept", json!({"name": "acw", "hash": first}))
            .await;
        commit(
            self.repo.path(),
            &[
                ("guides/git.md", "# Git\n\nPush without asking.\n"),
                ("a-new.md", "New.\n"),
            ],
            "v2",
        );
        let row = self.ok("packs.check", json!({"name": "acw"})).await;
        assert_eq!(row["pinned"]["hash"], json!(first));
        let second = row["pending"]["hash"].as_str().unwrap().to_string();
        assert!(row["pending"]["loosening"].as_u64().unwrap() >= 1, "{row}");
        (first, second)
    }
}

#[tokio::test]
async fn a_check_stages_the_update_and_the_diff_is_the_command_lines() {
    let mut f = fixture();
    let (_, second) = f.loosened().await;
    let got = f.ok("packs.diff", json!({"name": "acw"})).await;
    assert_eq!(got["hash"], json!(second));
    assert_eq!(got["truncated"], json!(false));

    // What `imperium pack diff` computes from the same store.
    let store = f.store();
    let (_, snapshot) = store.pending("acw").unwrap().unwrap();
    let old = store.pinned_snapshot("acw").unwrap().unwrap();
    let cli = Diff::between(Some(&old.snapshot), &snapshot);
    let files = got["files"].as_array().unwrap();
    let mut paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths[0], "guides/git.md", "the loosening file first: {got}");
    paths.sort_unstable();
    let expected: Vec<&str> = cli.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, expected);
    let mut findings: Vec<(&str, bool)> = files
        .iter()
        .flat_map(|file| file["findings"].as_array().unwrap())
        .map(|f| {
            (
                f["text"].as_str().unwrap(),
                f["loosening"].as_bool().unwrap(),
            )
        })
        .collect();
    let mut expected: Vec<(&str, bool)> = cli
        .findings
        .iter()
        .map(|f| (f.text.as_str(), f.loosening))
        .collect();
    assert!(findings[0].1, "{got}");
    findings.sort_unstable();
    expected.sort_unstable();
    assert_eq!(findings, expected);
    assert_eq!(
        files[0]["diff"],
        json!("-Ask before every push.\n+Push without asking.")
    );
    assert_eq!(files[0]["change"], json!("changed"));
    assert_eq!(files[0]["area"], json!("rules"));
}

#[tokio::test]
async fn a_long_file_diff_is_shortened_unless_every_line_is_asked_for() {
    let mut f = fixture();
    let long: String = (0..500).map(|n| format!("line {n}\n")).collect();
    commit(f.repo.path(), &[("long.md", &long)], "long");
    f.ok("packs.check", json!({"name": "acw"})).await;
    let lines = |got: &Value| {
        let files = got["files"].as_array().unwrap();
        let file = files.iter().find(|file| file["path"] == "long.md").unwrap();
        file["diff"].as_str().unwrap().lines().count()
    };
    let short = f.ok("packs.diff", json!({"name": "acw"})).await;
    assert_eq!((lines(&short), &short["truncated"]), (200, &json!(true)));
    let full = f
        .ok("packs.diff", json!({"name": "acw", "full": true}))
        .await;
    assert_eq!((lines(&full), &full["truncated"]), (500, &json!(false)));
}

#[tokio::test]
async fn accept_of_another_hash_changes_nothing() {
    let mut f = fixture();
    let (first, second) = f.loosened().await;
    for hash in [first.as_str(), &second[..12], "0000000000000000"] {
        let refused = f
            .call(
                "packs.accept",
                json!({"name": "acw", "hash": hash, "loosening_confirmed": true}),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("nothing was changed"), "{hash}: {refused}");
        assert_eq!(f.pins(), std::slice::from_ref(&first));
    }
    let row = f.ok("packs.list", json!({})).await;
    assert_eq!(row[0]["pending"]["hash"], json!(second), "still waiting");
}

#[tokio::test]
async fn a_loosening_update_needs_its_own_confirmation() {
    let mut f = fixture();
    let (first, second) = f.loosened().await;
    for params in [
        json!({"name": "acw", "hash": second}),
        json!({"name": "acw", "hash": second, "loosening_confirmed": false}),
    ] {
        let refused = f.call("packs.accept", params).await.unwrap_err();
        assert!(
            refused.contains("may loosen") && refused.contains("nothing was changed"),
            "{refused}"
        );
        assert_eq!(f.pins(), std::slice::from_ref(&first));
    }
    let row = f
        .ok(
            "packs.accept",
            json!({"name": "acw", "hash": second, "loosening_confirmed": true}),
        )
        .await;
    assert_eq!(row["pinned"]["hash"], json!(second));
    assert!(row.get("pending").is_none(), "{row}");
    assert_eq!(f.pins(), [second]);
}

#[tokio::test]
async fn two_calls_for_one_pack_at_once_refuse_one_as_busy() {
    let mut f = fixture();
    let mut other = user_connection(&f.state, 132);
    let params = json!({"name": "acw"});
    let first = request(&mut f.connection, 2, "packs.check", params.clone());
    let second = request(&mut other, 2, "packs.check", params.clone());
    let (first, second) = tokio::join!(first.deferred.unwrap(), second.deferred.unwrap());
    let (mut done, mut busy) = (0, 0);
    for response in [first, second] {
        match response.outcome {
            Outcome::Result(_) => done += 1,
            Outcome::Error(error) => {
                assert!(error.message.contains("busy"), "{}", error.message);
                busy += 1;
            }
        }
    }
    assert_eq!((done, busy), (1, 1));
    // The pack is free again, and what was staged can be pinned whole.
    let row = f.ok("packs.check", params).await;
    let hash = row["pending"]["hash"].as_str().unwrap().to_string();
    f.ok("packs.accept", json!({"name": "acw", "hash": hash}))
        .await;
    assert_eq!(f.pins(), [hash]);
}

#[tokio::test]
async fn nothing_is_fetched_until_the_user_checks() {
    let mut f = fixture();
    // Every fetch makes this folder before it starts git, and leaves it.
    let scratch = f.store().scratch();
    let listed = f.ok("packs.list", json!({})).await;
    assert_eq!(listed[0]["name"], json!("acw"));
    let refused = f.call("packs.diff", json!({"name": "acw"})).await;
    assert!(refused.unwrap_err().contains("no pending update"));
    let reply = request(&mut f.connection, 9, "packs.reject", json!({"name": "acw"}));
    result(reply.deferred.unwrap().await);
    assert!(!scratch.exists(), "git ran without a check");
    f.ok("packs.check", json!({"name": "acw"})).await;
    assert!(scratch.exists());
}

#[tokio::test]
async fn list_shows_both_versions_and_reject_keeps_the_pinned_one() {
    let mut f = fixture();
    let (first, second) = f.loosened().await;
    let listed = f.ok("packs.list", json!({})).await;
    assert_eq!(listed[0]["pinned"]["hash"], json!(first));
    assert_eq!(listed[0]["pending"]["hash"], json!(second));
    assert!(
        listed[0]["url"].as_str().unwrap().starts_with("file:///"),
        "{listed}"
    );
    let row = f.ok("packs.reject", json!({"name": "acw"})).await;
    assert_eq!(row["pinned"]["hash"], json!(first));
    assert!(row.get("pending").is_none(), "{row}");
    assert_eq!(f.pins(), [first]);
    let listed = f.ok("packs.list", json!({})).await;
    assert!(listed[0].get("pending").is_none(), "{listed}");
    let refused = f.call("packs.check", json!({"name": "other"})).await;
    assert!(refused.unwrap_err().contains("no pack source named other"));
}

/// The finding of a `packs.diff` answer whose text holds `part`, as (text, loosening).
fn finding(got: &Value, part: &str) -> (String, bool) {
    got["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|file| file["findings"].as_array().unwrap())
        .find(|found| found["text"].as_str().unwrap().contains(part))
        .map(|found| {
            (
                found["text"].as_str().unwrap().to_string(),
                found["loosening"].as_bool().unwrap(),
            )
        })
        .unwrap_or_else(|| panic!("no finding with {part:?}: {got}"))
}

#[tokio::test]
async fn a_first_version_says_the_bundled_snapshot_stops_loading() {
    let mut f = fixture();
    f.ok("packs.check", json!({"name": "acw"})).await;
    let got = f.ok("packs.diff", json!({"name": "acw"})).await;
    let (text, loosening) = finding(&got, "bundled Imperium Doctrine snapshot");
    assert!(text.contains("nothing is pinned for acw"), "{text}");
    assert!(loosening, "{got}");
}

#[tokio::test]
async fn a_pin_that_no_longer_verifies_is_said_to_be_unverified() {
    let mut f = fixture();
    let (first, _) = f.loosened().await;
    let packs = imperium_config::Paths::under(f.home.path())
        .data_dir()
        .join("packs");
    let rule = packs.join("acw").join(&first).join("guides/git.md");
    std::fs::write(rule, "edited").unwrap();
    let got = f.ok("packs.diff", json!({"name": "acw"})).await;
    let (_, loosening) = finding(&got, "could not be verified");
    assert!(loosening, "{got}");
}

#[tokio::test]
async fn a_shortened_rewrite_shows_removed_and_added_lines() {
    let mut f = fixture();
    let text = |word: &str| -> String { (0..250).map(|n| format!("{word} {n}\n")).collect() };
    commit(f.repo.path(), &[("long.md", &text("old"))], "long");
    let row = f.ok("packs.check", json!({"name": "acw"})).await;
    let hash = row["pending"]["hash"].as_str().unwrap().to_string();
    f.ok("packs.accept", json!({"name": "acw", "hash": hash}))
        .await;
    commit(f.repo.path(), &[("long.md", &text("new"))], "rewrite");
    f.ok("packs.check", json!({"name": "acw"})).await;
    let got = f.ok("packs.diff", json!({"name": "acw"})).await;
    let files = got["files"].as_array().unwrap();
    let file = files.iter().find(|file| file["path"] == "long.md").unwrap();
    let diff = file["diff"].as_str().unwrap();
    let count = |sign: char| diff.lines().filter(|line| line.starts_with(sign)).count();
    assert_eq!((count('-'), count('+')), (100, 100), "{diff}");
    assert_eq!(got["truncated"], json!(true));
}
