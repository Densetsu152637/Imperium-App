use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A home repository with one committed file and an `.env`, and the far workspace made from it.
struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    far: PathBuf,
    scratch: PathBuf,
    snapshot: Snapshot,
    kept: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let far = root.path().join("far");
        let scratch = root.path().join("scratch");
        for dir in [&home, &far, &scratch] {
            std::fs::create_dir_all(dir).unwrap();
        }
        git(&home, &["init", "--quiet"]);
        git(&home, &["config", "core.autocrlf", "false"]);
        std::fs::write(home.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(home.join(".env"), "A=1\n").unwrap();
        git(&home, &["add", "a.txt"]);
        git(&home, &["commit", "--quiet", "-m", "start"]);
        let sent = scratch.join("sent.bundle");
        let snapshot = take(&Request {
            top: &home,
            scratch: &scratch,
            bundle: &sent,
            namespace: "refs/imperium/handover/s1",
            message: "Imperium hand-over",
            previous: None,
            source: Source::WorkingTree,
            keep: &BTreeSet::new(),
            guarded: &|_| false,
            known: &|_| false,
            limits: Limits::default(),
            unfiltered: false,
        })
        .unwrap();
        let kept = kept_base(&home, &scratch, &snapshot, "refs/imperium/handover/s1").unwrap();
        unpack(&far, &sent).unwrap();
        Fixture {
            _root: root,
            home,
            far,
            scratch,
            snapshot,
            kept,
        }
    }

    fn back(&self) -> Option<PathBuf> {
        let bundle = self.scratch.join("back.bundle");
        let left: BTreeSet<String> = self.left_out();
        pack_back(
            &self.far,
            &self.scratch,
            &bundle,
            &self.snapshot.commit,
            &left,
            &|_| false,
        )
        .unwrap()
        .map(|_| bundle)
    }

    fn left_out(&self) -> BTreeSet<String> {
        self.snapshot
            .left_out
            .iter()
            .map(|l| l.path.clone())
            .collect()
    }

    fn replay(&self, bundle: &Path) -> Replayed {
        replay(&ReplayRequest {
            top: &self.home,
            scratch: &self.scratch,
            bundle,
            namespace: "refs/imperium/handover/s1",
            wire: &self.snapshot.commit,
            base: &self.kept,
            left_out: &self.left_out(),
            accept_held: false,
            limits: Limits::default(),
        })
        .unwrap()
    }
}

#[test]
fn what_comes_back_has_the_same_ids_when_the_step_is_repeated() {
    let f = Fixture::new();
    std::fs::write(f.far.join("a.txt"), "one\ntwo\nTHREE\n").unwrap();
    let first = f.replay(&f.back().unwrap());
    assert_eq!(first, f.replay(&f.back().unwrap()));
    assert!(matches!(first, Replayed::Done(ref made) if made.len() == 1));
}

#[test]
fn a_left_out_file_made_there_stays_there() {
    let f = Fixture::new();
    assert!(!f.far.join(".env").exists());
    std::fs::write(f.far.join(".env"), "B=2\n").unwrap();
    assert!(f.back().is_none());
}

#[test]
fn a_held_file_needs_its_own_yes() {
    let f = Fixture::new();
    std::fs::write(f.far.join(".gitattributes"), "* text\n").unwrap();
    assert!(matches!(f.replay(&f.back().unwrap()), Replayed::Held(_)));
}

#[test]
fn nothing_done_there_sends_nothing_back() {
    assert!(Fixture::new().back().is_none());
}

#[test]
fn a_file_changed_on_both_sides_is_a_conflict_and_a_rewrite_keeps_the_base() {
    let f = Fixture::new();
    std::fs::write(f.far.join("a.txt"), "one\ntwo\nfar\n").unwrap();
    std::fs::write(f.home.join("a.txt"), "one\ntwo\nhome\n").unwrap();
    let Replayed::Done(made) = f.replay(&f.back().unwrap()) else {
        panic!("held");
    };
    git(
        &f.home,
        &["commit", "--quiet", "--amend", "-am", "rewritten"],
    );
    let ours = git(&f.home, &["rev-parse", "HEAD"]);
    let outcome = merge::three_way(&f.home, &f.kept, &ours, made.last().unwrap()).unwrap();
    assert!(matches!(outcome, merge::Outcome::Conflicts(_)));
}
