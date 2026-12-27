use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::*;
use crate::export::redaction::FinalScan;

/// A credential's certain shape, and a value only the known set holds.
const CANARY: &str = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
const STORED: &str = "canary/stored value+0123456789";
const AUTHOR: &str = "Canary Author";

fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Canary Author",
            "-c",
            "user.email=canary@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    out.stdout
}

fn write(dir: &Path, path: &str, body: impl AsRef<[u8]>) {
    let file = dir.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, body).unwrap();
}

fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(
        dir,
        &["commit", "--quiet", "--allow-empty", "-m", "canary message"],
    );
}

struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("project")).unwrap();
        std::fs::create_dir_all(root.path().join("data")).unwrap();
        Fixture { root }
    }

    fn project(&self) -> std::path::PathBuf {
        self.root.path().join("project")
    }

    fn repository() -> Self {
        let fixture = Self::new();
        git(&fixture.project(), &["init", "--quiet"]);
        fixture
    }

    fn take(
        &self,
        writer: bool,
        held: Option<&str>,
        cap: Option<u64>,
        unfiltered: bool,
    ) -> Result<Prepared, String> {
        let scan = FinalScan::of_values(&[STORED]);
        let known = |bytes: &[u8]| scan.bytes_hold_secret(bytes);
        let keep = BTreeSet::from(["opted.bin".to_string()]);
        let data = self.root.path().join("data");
        let project = self.project();
        prepare(&Options {
            data: &data,
            peer: "0123abcd",
            project: &project,
            writer,
            keep: &keep,
            guarded: &|_| false,
            known: &known,
            held,
            cap,
            unfiltered,
        })
    }

    /// Every object the bundle holds, unpacked and joined.
    fn objects(&self, prepared: &Prepared) -> String {
        let bare = tempfile::tempdir().unwrap();
        git(bare.path(), &["init", "--quiet", "--bare"]);
        let file = prepared.file.to_str().unwrap();
        git(bare.path(), &["bundle", "unbundle", file]);
        let out = git(bare.path(), &["cat-file", "--batch-all-objects", "--batch"]);
        String::from_utf8_lossy(&out).into_owned()
    }
}

fn forms() -> Vec<String> {
    let url: String = STORED
        .bytes()
        .map(|b| match b {
            b'/' => "%2F".to_string(),
            b' ' => "%20".to_string(),
            b'+' => "%2B".to_string(),
            b => char::from(b).to_string(),
        })
        .collect();
    vec![
        STORED.to_string(),
        url,
        STANDARD.encode(STORED),
        URL_SAFE_NO_PAD.encode(STORED),
        CANARY.to_string(),
    ]
}

#[test]
fn g5_no_canary_leaves_and_every_left_out_path_has_a_reason() {
    let fixture = Fixture::repository();
    let project = fixture.project();
    write(&project, "gone.txt", CANARY);
    commit(&project);
    std::fs::remove_file(project.join("gone.txt")).unwrap();
    for (index, form) in forms().iter().enumerate() {
        write(&project, &format!("form{index}.txt"), form);
    }
    write(&project, "opted.bin", format!("\0{CANARY}"));
    write(&project, "other.bin", format!("\0{CANARY}"));
    write(&project, &format!("{CANARY}.txt"), "name");
    write(&project, "kept.txt", "kept");
    commit(&project);
    write(&project, ".env", CANARY);

    let prepared = fixture.take(false, None, None, false).unwrap();
    let objects = fixture.objects(&prepared);
    for form in forms() {
        assert!(!objects.contains(&form), "{form}");
    }
    assert!(!objects.contains(AUTHOR) && !objects.contains("canary message"));
    assert_eq!(prepared.sent, ["kept.txt"]);
    let left: Vec<&str> = prepared.left_out.iter().map(|l| l.path.as_str()).collect();
    for path in [".env", "opted.bin", "other.bin", "form0.txt", "form3.txt"] {
        assert!(left.contains(&path), "{path}");
    }
    assert!(prepared.left_out.iter().all(|l| !l.reason.is_empty()));
    assert_eq!(prepared.preview("p", "w").left_out, prepared.left_out);
}

#[test]
fn the_final_scan_alone_fails_the_dispatch_and_leaves_no_bundle() {
    let fixture = Fixture::repository();
    write(&fixture.project(), "key.txt", CANARY);
    commit(&fixture.project());
    assert!(fixture.take(false, None, None, true).is_err());
    let out = fixture.root.path().join("data/pool/snapshots/out");
    assert_eq!(std::fs::read_dir(out).unwrap().count(), 0);
}

#[test]
fn an_ignored_file_and_a_submodule_entry_never_leave() {
    let fixture = Fixture::repository();
    let project = fixture.project();
    write(&project, ".gitignore", "ignored.txt\n");
    write(&project, "ignored.txt", "stays here");
    commit(&project);
    let head = String::from_utf8(git(&project, &["rev-parse", "HEAD"])).unwrap();
    let entry = format!("160000,{},module", head.trim());
    git(&project, &["update-index", "--add", "--cacheinfo", &entry]);
    git(&project, &["commit", "--quiet", "-m", "module"]);

    let prepared = fixture.take(false, None, None, false).unwrap();
    assert!(!fixture.objects(&prepared).contains("stays here"));
    assert_eq!(prepared.sent, [".gitignore"]);
    assert!(prepared.left_out.iter().any(|l| l.path == "module"));
}

#[test]
fn a_second_snapshot_is_small_and_a_bundle_over_the_cap_is_refused() {
    let fixture = Fixture::repository();
    let project = fixture.project();
    for file in 0..40 {
        let body: String = (0..600)
            .map(|line| format!("file {file} line {line} {}\n", (file * 7919 + line) * 31))
            .collect();
        write(&project, &format!("src/{file}.txt"), body);
    }
    commit(&project);
    let first = fixture.take(true, None, None, false).unwrap();
    let held = first.commit.clone().unwrap();
    let data = fixture.root.path().join("data");
    record_sent(&data, "0123abcd", &project, &held).unwrap();

    write(&project, "src/0.txt", "changed\n");
    commit(&project);
    let second = fixture.take(true, Some(&held), None, false).unwrap();
    assert!(
        second.bytes * 10 < first.bytes,
        "{} {}",
        second.bytes,
        first.bytes
    );
    assert_eq!(second.project_id, first.project_id);
    assert!(fixture.take(false, None, Some(100), false).is_err());
}

#[test]
fn a_plain_folder_is_filtered_the_same_way_into_a_tar() {
    let fixture = Fixture::new();
    let project = fixture.project();
    write(&project, ".gitignore", "ignored.txt\n");
    write(&project, "ignored.txt", "stays here");
    write(&project, ".env", CANARY);
    write(&project, "key.txt", CANARY);
    write(&project, "kept.txt", "kept");

    let prepared = fixture.take(false, None, None, false).unwrap();
    assert!(prepared.tar && prepared.commit.is_none());
    assert_eq!(prepared.sent, [".gitignore", "kept.txt"]);
    let body = String::from_utf8_lossy(&std::fs::read(&prepared.file).unwrap()).into_owned();
    assert!(!body.contains(CANARY) && !body.contains("stays here"));
    assert!(fixture.take(false, None, Some(10), false).is_err());
}

#[test]
fn a_folder_inside_a_repository_is_refused() {
    let fixture = Fixture::repository();
    std::fs::create_dir(fixture.project().join("inner")).unwrap();
    let inner = fixture.project().join("inner");
    let data = fixture.root.path().join("data");
    let result = prepare(&Options {
        data: &data,
        peer: "0123abcd",
        project: &inner,
        writer: true,
        keep: &BTreeSet::new(),
        guarded: &|_| false,
        known: &|_| false,
        held: None,
        cap: None,
        unfiltered: false,
    });
    assert!(result.is_err());
}
