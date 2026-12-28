use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn put(dir: &Path, path: &str, contents: &[u8]) {
    let full = dir.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, contents).unwrap();
}

/// A made-up token of a known shape, built here so this file holds none.
fn canary() -> String {
    ["ghp_", "abcdefghijklmnopqrstuvwxyz0123"].concat()
}

struct Fixture {
    top: tempfile::TempDir,
    out: tempfile::TempDir,
}

impl Fixture {
    fn new(files: &[(&str, &[u8])]) -> Self {
        let top = tempfile::tempdir().unwrap();
        git(top.path(), &["init", "--quiet"]);
        git(top.path(), &["config", "core.autocrlf", "false"]);
        for (path, contents) in files {
            put(top.path(), path, contents);
        }
        git(top.path(), &["add", "-A", "-f"]);
        git(top.path(), &["commit", "--quiet", "-m", "history message"]);
        Fixture {
            top,
            out: tempfile::tempdir().unwrap(),
        }
    }

    fn take<'a>(&'a self, change: impl FnOnce(&mut Request<'a>)) -> Result<Snapshot, String> {
        // Leaked so that a test can put borrows of its own into the request.
        let keep: &'static BTreeSet<String> = Box::leak(Box::default());
        let bundle: &'static Path = Box::leak(self.bundle().into_boxed_path());
        let mut request = Request {
            top: self.top.path(),
            scratch: self.out.path(),
            bundle,
            namespace: "refs/imperium/wire/test",
            message: "wire",
            previous: None,
            source: Source::Head,
            keep,
            guarded: &|_| false,
            known: &|_| false,
            limits: Limits::default(),
            unfiltered: false,
        };
        change(&mut request);
        take(&request)
    }

    fn bundle(&self) -> std::path::PathBuf {
        self.out.path().join("snapshot.bundle")
    }
}

fn reason(snapshot: &Snapshot, path: &str) -> Option<Reason> {
    snapshot
        .left_out
        .iter()
        .find(|left| left.path == path)
        .map(|left| left.reason)
}

#[test]
fn canaries_and_history_stay_behind() {
    let token = canary();
    let fixture = Fixture::new(&[
        ("a.txt", b"one\n"),
        ("config.txt", token.as_bytes()),
        (".env", b"A=1\n"),
        ("blob.bin", b"\0\x01"),
    ]);
    put(fixture.top.path(), "new.txt", token.as_bytes());
    let snapshot = fixture.take(|r| r.source = Source::WorkingTree).unwrap();
    assert_eq!(snapshot.sent, ["a.txt"]);
    assert_eq!(reason(&snapshot, "config.txt"), Some(Reason::Secret));
    assert_eq!(reason(&snapshot, "new.txt"), Some(Reason::Secret));
    assert_eq!(reason(&snapshot, ".env"), Some(Reason::Guarded));
    assert_eq!(reason(&snapshot, "blob.bin"), Some(Reason::Binary));
    // No parent: nothing of the repository's history is behind the wire commit.
    let top = fixture.top.path();
    assert_eq!(git(top, &["rev-list", "--count", &snapshot.commit]), "1");
    let header = pack_scan::header(&fixture.bundle()).unwrap();
    assert!(header.prerequisites.is_empty());
    pack_scan::scan_bundle(top, &fixture.bundle(), fixture.out.path(), &|_| false).unwrap();
}

#[test]
fn a_later_snapshot_builds_on_the_previous_wire_commit_only() {
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    let first = fixture.take(|_| {}).unwrap();
    put(fixture.top.path(), "b.txt", b"two\n");
    let second = fixture
        .take(|r| {
            r.previous = Some(&first.commit);
            r.source = Source::WorkingTree;
        })
        .unwrap();
    let header = pack_scan::header(&fixture.bundle()).unwrap();
    assert_eq!(header.prerequisites, std::slice::from_ref(&first.commit));
    assert_eq!(second.sent, ["a.txt", "b.txt"]);
    // A commit of the history is not accepted as a previous one.
    let head = git(fixture.top.path(), &["rev-parse", "HEAD"]);
    assert!(fixture.take(|r| r.previous = Some(&head)).is_err());
}

#[test]
fn the_same_input_gives_the_same_commit_and_the_users_repository_is_unchanged() {
    let fixture = Fixture::new(&[("a.txt", b"one\n")]);
    let top = fixture.top.path();
    let state = || {
        (
            git(top, &["ls-files", "-s"]),
            git(top, &["rev-parse", "HEAD"]),
            git(
                top,
                &["for-each-ref", "refs/heads", "refs/tags", "refs/remotes"],
            ),
            std::fs::read(top.join("a.txt")).unwrap(),
        )
    };
    let before = state();
    let snapshot = fixture.take(|_| {}).unwrap();
    // The id git gives this tree with the fixed author, date and message, on every system.
    assert_eq!(snapshot.commit, "23708c9cb8fe7b39640d5804fe045a87b983b78b");
    assert_eq!(fixture.take(|_| {}).unwrap().commit, snapshot.commit);
    assert_eq!(state(), before);
}

#[test]
fn the_final_scan_stands_without_the_filter_and_leaves_no_bundle() {
    let token = canary();
    let fixture = Fixture::new(&[("config.txt", token.as_bytes())]);
    let error = fixture.take(|r| r.unfiltered = true).unwrap_err();
    assert!(error.contains("config.txt"), "{error}");
    assert!(!error.contains(&token), "{error}");
    assert!(!fixture.bundle().exists());
    assert_eq!(
        git(fixture.top.path(), &["for-each-ref", "refs/imperium"]),
        ""
    );
}

#[test]
fn known_values_keep_files_and_names_behind() {
    let fixture = Fixture::new(&[("a.txt", b"hunter2-value\n"), ("hunter2-value.md", b"x\n")]);
    let known = |bytes: &[u8]| bytes.windows(13).any(|w| w == b"hunter2-value");
    let snapshot = fixture.take(|r| r.known = &known).unwrap();
    assert_eq!(reason(&snapshot, "a.txt"), Some(Reason::Secret));
    assert_eq!(
        reason(&snapshot, "hunter2-value.md"),
        Some(Reason::SecretName)
    );
}

#[test]
fn links_names_and_limits() {
    assert!(link_leads_out("a", b"../x"));
    assert!(link_leads_out("d/a", b"/etc/passwd"));
    assert!(link_leads_out("d/a", b"b/../../x"));
    assert!(link_leads_out("d/a", b"c:\\x"));
    assert!(!link_leads_out("d/a", b"../x"));
    for name in [
        "../a",
        ".git/config",
        "a/GIT~1/x",
        "a.",
        "a\\b",
        "c:x",
        "a//b",
    ] {
        assert!(bad_name(name), "{name}");
    }
    assert!(!bad_name("src/.gitignore"));

    let fixture = Fixture::new(&[("big", b"0123456789"), ("small", b"1")]);
    let snapshot = fixture.take(|r| r.limits.max_file_bytes = 5).unwrap();
    assert_eq!(reason(&snapshot, "big"), Some(Reason::TooLarge));
    assert!(fixture.take(|r| r.limits.max_files = 1).is_err());
    assert!(fixture.take(|r| r.limits.max_bytes = 4).is_err());
    assert!(fixture.take(|r| r.namespace = "refs/heads").is_err());
}

/// A worker's commit on the wire commit, as a bundle.
fn returned(fixture: &Fixture, wire: &str, path: &str, contents: &[u8]) -> std::path::PathBuf {
    let worker = fixture.out.path().join("worker");
    let _ = std::fs::remove_dir_all(&worker);
    std::fs::create_dir_all(&worker).unwrap();
    git(&worker, &["init", "--quiet"]);
    let sent = fixture.bundle();
    git(&worker, &["bundle", "unbundle", sent.to_str().unwrap()]);
    git(&worker, &["checkout", "--quiet", "-b", "work", wire]);
    put(&worker, path, contents);
    git(&worker, &["add", "-A", "-f"]);
    git(&worker, &["commit", "--quiet", "-m", "work"]);
    let back = fixture.out.path().join("back.bundle");
    let not = format!("^{wire}");
    let back_text = back.to_str().unwrap().to_string();
    git(&worker, &["bundle", "create", &back_text, "work", &not]);
    back
}

#[test]
fn replay_keeps_left_out_files_and_refuses_changes_to_them() {
    let token = canary();
    let fixture = Fixture::new(&[("a.txt", b"one\n"), ("config.txt", token.as_bytes())]);
    let top = fixture.top.path();
    let snapshot = fixture.take(|_| {}).unwrap();
    let left: BTreeSet<String> = snapshot.left_out.iter().map(|l| l.path.clone()).collect();
    let run = |bundle: &Path, accept_held| {
        replay(&ReplayRequest {
            top,
            scratch: fixture.out.path(),
            bundle,
            namespace: "refs/imperium/wire/test",
            wire: &snapshot.commit,
            base: &snapshot.base,
            left_out: &left,
            accept_held,
            limits: Limits::default(),
        })
    };

    let back = returned(&fixture, &snapshot.commit, "a.txt", b"two\n");
    let Ok(Replayed::Done(made)) = run(&back, false) else {
        panic!("not replayed");
    };
    let diff = git(top, &["diff", "--name-only", &snapshot.base, &made[0]]);
    assert_eq!(diff, "a.txt");

    let back = returned(&fixture, &snapshot.commit, "config.txt", b"mine\n");
    assert!(run(&back, false).is_err());

    let back = returned(&fixture, &snapshot.commit, ".gitattributes", b"* -text\n");
    assert_eq!(
        run(&back, false),
        Ok(Replayed::Held(vec![".gitattributes".to_string()]))
    );
    assert!(matches!(run(&back, true), Ok(Replayed::Done(_))));
}
