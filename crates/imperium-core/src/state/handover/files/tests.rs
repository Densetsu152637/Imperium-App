use std::path::{Path, PathBuf};

use super::*;
use crate::wire_snapshot::moved::{pack_back, unpack};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

struct Trip {
    _root: tempfile::TempDir,
    home: PathBuf,
    far: PathBuf,
    dir: PathBuf,
}

/// Sends `a.txt` and `b.txt`, lets `there` change the far copy, and makes the returned branch.
fn trip(there: impl FnOnce(&Path)) -> Trip {
    let root = tempfile::tempdir().unwrap();
    let (home, far, dir) = (
        root.path().join("home"),
        root.path().join("far"),
        root.path().join("s1.files"),
    );
    for folder in [&home, &far, &dir] {
        std::fs::create_dir_all(folder).unwrap();
    }
    git(&home, &["init", "--quiet"]);
    git(&home, &["config", "core.autocrlf", "false"]);
    std::fs::write(home.join("a.txt"), "one\n").unwrap();
    std::fs::write(home.join("b.txt"), "two\n").unwrap();
    git(&home, &["add", "."]);
    git(&home, &["commit", "--quiet", "-m", "start"]);
    let outgoing = dir.join("outgoing.bundle");
    let snapshot = take(&home, &dir, &outgoing, "s1", &|_| false).unwrap();
    remember(&dir, &home, "s1", Epoch(1), &snapshot).unwrap();
    unpack(&far, &outgoing).unwrap();
    there(&far);
    let back = dir.join("returned.bundle");
    pack_back(
        &far,
        &dir,
        &back,
        &snapshot.commit,
        &Default::default(),
        &|_| false,
    )
    .unwrap();
    make_branch(&dir, "s1", false).unwrap();
    Trip {
        _root: root,
        home,
        far,
        dir,
    }
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap()
}

#[test]
fn nothing_reaches_the_folder_until_it_is_applied() {
    let t = trip(|far| std::fs::write(far.join("a.txt"), "far\n").unwrap());
    assert_eq!(merge_back(&t.dir, false).unwrap().lines, ["a.txt"]);
    assert_eq!(read(&t.home, "a.txt"), "one\n");
    git(
        &t.home,
        &["rev-parse", "--verify", "refs/heads/imperium/returned/s1-1"],
    );
    merge_back(&t.dir, true).unwrap();
    assert_eq!(read(&t.home, "a.txt"), "far\n");
}

#[test]
fn a_change_elsewhere_at_home_is_kept() {
    let t = trip(|far| std::fs::write(far.join("a.txt"), "far\n").unwrap());
    std::fs::write(t.home.join("b.txt"), "newer\n").unwrap();
    merge_back(&t.dir, true).unwrap();
    assert_eq!(read(&t.home, "a.txt"), "far\n");
    assert_eq!(read(&t.home, "b.txt"), "newer\n");
}

#[test]
fn a_newer_change_of_the_same_line_is_never_overwritten() {
    let t = trip(|far| std::fs::write(far.join("a.txt"), "far\n").unwrap());
    std::fs::write(t.home.join("a.txt"), "newer\n").unwrap();
    assert_eq!(merge_back(&t.dir, true).unwrap().lines, ["a.txt"]);
    assert_eq!(read(&t.home, "a.txt"), "newer\n");
}

#[test]
fn a_file_deleted_there_and_changed_here_is_a_conflict() {
    let t = trip(|far| std::fs::remove_file(far.join("b.txt")).unwrap());
    std::fs::write(t.home.join("b.txt"), "newer\n").unwrap();
    merge_back(&t.dir, true).unwrap();
    assert_eq!(read(&t.home, "b.txt"), "newer\n");
}

#[test]
fn only_what_did_not_come_back_is_listed_as_staying() {
    let t = trip(|far| {
        std::fs::write(far.join("a.txt"), "far\n").unwrap();
        std::fs::write(far.join(".env"), "B=2\n").unwrap();
    });
    let got = Got {
        root: t.far.clone(),
        wire: git(&t.far, &["rev-parse", "refs/heads/main"]),
        returned: Some(git(
            &t.far,
            &["rev-parse", "refs/imperium/handover/return/head"],
        )),
        ..Got::default()
    };
    let listed = ["a.txt (4 bytes)", "b.txt (4 bytes)", ".env (4 bytes)"];
    let listed = listed.iter().map(ToString::to_string).collect();
    assert_eq!(not_returned(&got, listed), [".env (4 bytes)"]);
}

#[test]
fn a_folder_without_git_carries_no_files() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!carries_files(dir.path()));
}

#[test]
fn a_repeat_after_a_rewrite_keeps_the_branch_and_says_where_it_starts() {
    let t = trip(|far| std::fs::write(far.join("a.txt"), "far\n").unwrap());
    let branch = "refs/heads/imperium/returned/s1-1";
    let first = git(&t.home, &["rev-parse", branch]);
    git(
        &t.home,
        &["commit", "--quiet", "--amend", "-m", "rewritten"],
    );
    let again = make_branch(&t.dir, "s1", false).unwrap();
    assert_eq!(git(&t.home, &["rev-parse", branch]), first);
    assert!(again.summary.contains("kept snapshot"), "{}", again.summary);
}

#[test]
fn refused_files_are_an_error_and_write_nothing() {
    let t = trip(|far| std::fs::write(far.join("a.txt"), "far\n").unwrap());
    std::fs::write(t.dir.join("returned.bundle"), "not a bundle").unwrap();
    assert!(make_branch(&t.dir, "s1", false).is_err());
    assert_eq!(read(&t.home, "a.txt"), "one\n");
}

#[test]
fn without_the_setting_no_files_are_taken_or_applied() {
    let home = tempfile::tempdir().unwrap();
    let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
        .settings()
        .unwrap();
    let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    assert!(!state.handover_files_on());
    assert!(
        state
            .far_put_files("s1", Epoch(1), 0, b"x", true, &[])
            .is_err()
    );
    assert!(state.returned_files("s1", "apply").is_err());
}
