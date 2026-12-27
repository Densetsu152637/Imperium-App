use std::path::Path;
use std::process::{Command, Stdio};

use imperium_protocol::methods::PoolTaskRef;

use super::*;

const ROOMY: Limits = Limits {
    upload: 1 << 20,
    cache: 8 << 20,
};

fn git(dir: &Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A bundle of one commit holding one entry `name`, and its commit.
fn bundle(mode: &str, name: &str, body: &str) -> (Vec<u8>, String) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "--quiet"], "");
    let blob = git(repo, &["hash-object", "-w", "--stdin"], body);
    let tree = git(repo, &["mktree"], &format!("{mode} blob {blob}\t{name}\n"));
    let commit = git(repo, &["commit-tree", "-m", "w", &tree], "");
    git(repo, &["update-ref", "refs/pool/x/head", &commit], "");
    git(repo, &["bundle", "create", "b", "refs/pool/x/head"], "");
    (std::fs::read(repo.join("b")).unwrap(), commit)
}

fn put(project: &str, commit: Option<&str>, data: &[u8]) -> PoolRequest {
    PoolRequest::SnapshotPut(PoolSnapshotPut {
        project_id: project.to_string(),
        commit: commit.map(str::to_string),
        tar: commit.is_none(),
        offset: 0,
        data: STANDARD.encode(data),
        last: true,
    })
}

fn have(cache: &Cache, peer: &str, project: &str, commit: &str) -> bool {
    let request = PoolRequest::SnapshotHave(PoolSnapshotHave {
        project_id: project.to_string(),
        commits: vec![commit.to_string()],
    });
    let reply = cache.answer(peer, request).unwrap();
    reply["have"].as_array().unwrap().len() == 1
}

/// Nothing may appear beside the pool folder.
fn only_pool(data: &Path) {
    let names: Vec<_> = std::fs::read_dir(data)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["pool"]);
}

#[test]
fn a_snapshot_is_held_for_its_sender_alone_and_checks_out_as_plain_bytes() {
    let data = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let cache = Cache::new(data.path(), ROOMY);
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 1\n";
    let (bytes, commit) = bundle("100644", "pointer.bin", pointer);
    cache.answer("a", put("p", Some(&commit), &bytes)).unwrap();
    assert!(have(&cache, "a", "p", &commit));
    assert!(!have(&cache, "b", "p", &commit));
    let git_dir = cache
        .checkout("a", "p", Some(&commit), "task-1", target.path())
        .unwrap()
        .unwrap();
    let written = std::fs::read(target.path().join("pointer.bin")).unwrap();
    assert_eq!(written, pointer.as_bytes());
    assert!(git_dir.join("objects/info/alternates").is_file());
    let forget = || PoolRequest::Forget(PoolTaskRef::default());
    cache.answer("b", forget()).unwrap();
    assert!(have(&cache, "a", "p", &commit) && git_dir.is_dir());
    cache.answer("a", forget()).unwrap();
    assert!(!have(&cache, "a", "p", &commit) && !git_dir.exists());
    only_pool(data.path());
}

#[test]
fn a_link_checks_out_as_a_plain_file() {
    let data = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let cache = Cache::new(data.path(), ROOMY);
    let (bytes, commit) = bundle("120000", "link", "other");
    cache.answer("a", put("p", Some(&commit), &bytes)).unwrap();
    cache
        .checkout("a", "p", Some(&commit), "t", target.path())
        .unwrap();
    let meta = std::fs::symlink_metadata(target.path().join("link")).unwrap();
    assert!(meta.is_file());
}

#[test]
fn g11_bad_uploads_are_refused_with_nothing_outside_the_pool() {
    let data = tempfile::tempdir().unwrap();
    let cache = Cache::new(data.path(), ROOMY);
    for name in ["GIT~1", ".git", ".."] {
        let (bytes, commit) = bundle("100644", name, "x");
        assert!(cache.answer("a", put("p", Some(&commit), &bytes)).is_err());
        assert!(!have(&cache, "a", "p", &commit), "{name}");
    }
    let (mut bytes, commit) = bundle("100644", "file", "x");
    let at = bytes.len() - 25;
    bytes[at] ^= 0xff;
    assert!(cache.answer("a", put("p", Some(&commit), &bytes)).is_err());
    let small = Cache::new(
        data.path(),
        Limits {
            upload: 10,
            ..ROOMY
        },
    );
    assert!(small.answer("a", put("p", Some(&commit), &bytes)).is_err());
    only_pool(data.path());
    for path in [
        "../x",
        ".git/hooks/post-checkout",
        "GIT~1",
        "/a",
        "C:/a",
        "a\\b",
    ] {
        assert!(!safe_path(path), "{path}");
    }
}

#[test]
fn over_the_cache_cap_only_the_senders_oldest_project_goes() {
    let data = tempfile::tempdir().unwrap();
    let cache = Cache::new(data.path(), ROOMY);
    let (bytes, commit) = bundle("100644", "file", &"x".repeat(2000));
    cache
        .answer("b", put("kept", Some(&commit), &bytes))
        .unwrap();
    cache
        .answer("a", put("old", Some(&commit), &bytes))
        .unwrap();
    let one = size_of(&cache.peer("a"));
    let tight = Cache::new(
        data.path(),
        Limits {
            cache: one + one / 2,
            ..ROOMY
        },
    );
    tight
        .answer("a", put("new", Some(&commit), &bytes))
        .unwrap();
    assert!(!have(&tight, "a", "old", &commit));
    assert!(have(&tight, "a", "new", &commit) && have(&tight, "b", "kept", &commit));
}

/// One tar entry, with just the fields the reader looks at.
fn entry(name: &str, kind: u8, body: &[u8]) -> Vec<u8> {
    let mut block = vec![0u8; 512];
    block[..name.len()].copy_from_slice(name.as_bytes());
    block[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
    block[156] = kind;
    block.extend_from_slice(body);
    block.resize(block.len().next_multiple_of(512), 0);
    block
}

#[test]
fn a_tar_with_a_bad_entry_is_refused_whole() {
    let end = vec![0u8; 1024];
    let tar = |last: Vec<u8>| [entry("ok", b'0', b"ok"), last, end.clone()].concat();
    for name in ["../x", "/abs", "C:/x", "a/.git/config"] {
        assert!(tar_files(&tar(entry(name, b'0', b"x"))).is_err(), "{name}");
    }
    assert!(tar_files(&tar(entry("link", b'2', b""))).is_err());
    assert!(tar_files(&tar(entry("hard", b'1', b""))).is_err());

    let data = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let cache = Cache::new(data.path(), ROOMY);
    let good = tar(entry("dir/file", b'0', b"body"));
    cache.answer("a", put("p", None, &good)).unwrap();
    cache.checkout("a", "p", None, "t", target.path()).unwrap();
    assert_eq!(
        std::fs::read(target.path().join("dir/file")).unwrap(),
        b"body"
    );
    only_pool(data.path());
}

#[test]
fn a_checkout_that_fails_leaves_no_git_folder() {
    let data = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let cache = Cache::new(data.path(), ROOMY);
    // A name no file system takes: the checkout fails after the git folder is made.
    let (bytes, commit) = bundle("100644", &"a".repeat(300), "x");
    cache.answer("a", put("p", Some(&commit), &bytes)).unwrap();
    assert!(
        cache
            .checkout("a", "p", Some(&commit), "t", target.path())
            .is_err()
    );
    assert!(!data.path().join("pool/git/t").exists());
}
