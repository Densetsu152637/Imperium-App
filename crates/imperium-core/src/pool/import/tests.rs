use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let done = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}");
    String::from_utf8_lossy(&done.stdout).trim().to_string()
}

/// A bundle of one commit on `wire` that writes `body` to `path`, under `name`.
fn returned(wire: &str, project: &Path, path: &str, body: &str, name: &str) -> String {
    let other = tempfile::tempdir().unwrap();
    let dir = other.path().join("copy");
    let from = project.to_string_lossy().into_owned();
    git(other.path(), &["clone", "-q", &from, "copy"]);
    std::fs::write(dir.join(path), body).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "turn"]);
    git(&dir, &["update-ref", name, "HEAD"]);
    let file = other.path().join("b");
    let target = file.to_string_lossy().into_owned();
    git(
        &dir,
        &["bundle", "create", &target, name, &format!("^{wire}")],
    );
    base64::engine::general_purpose::STANDARD.encode(std::fs::read(file).unwrap())
}

#[test]
fn only_the_tasks_own_bundle_is_imported_and_the_branch_stays() {
    let project = tempfile::tempdir().unwrap();
    let top = project.path();
    git(top, &["init", "-q", "-b", "main"]);
    std::fs::write(top.join("a.txt"), "one\n").unwrap();
    std::fs::write(top.join("secrets.example"), "kept\n").unwrap();
    git(top, &["add", "-A"]);
    git(top, &["commit", "-qm", "base"]);
    let wire = git(top, &["rev-parse", "HEAD"]);
    let scratch = tempfile::tempdir().unwrap();
    let left_out = BTreeSet::from(["secrets.example".to_string()]);
    let run = |data: &str, wire: &str| {
        import(&Returned {
            top,
            scratch: scratch.path(),
            task: "t1",
            data,
            wire,
            base: wire,
            left_out: &left_out,
            accept_held: false,
        })
    };
    let good = "refs/pool/t1/head";
    for name in ["refs/heads/main", "refs/pool/other/head"] {
        let data = returned(&wire, top, "a.txt", "two\n", name);
        assert!(run(&data, &wire).is_err(), "{name}");
    }
    let data = returned(&wire, top, "secrets.example", "mine\n", good);
    assert!(run(&data, &wire).is_err());
    let data = returned(&wire, top, "a.txt", "two\n", good);
    assert!(run(&data, &"0".repeat(40)).is_err());
    assert!(run("not base64!", &wire).is_err());
    assert!(git(top, &["for-each-ref", "refs/pool"]).is_empty());

    let held = returned(&wire, top, ".gitattributes", "* -text\n", good);
    assert!(matches!(run(&held, &wire), Ok(Replayed::Held(_))));
    assert!(matches!(run(&data, &wire), Ok(Replayed::Done(_))));
    let changed = git(top, &["diff", "--name-only", &wire, "refs/pool/t1/result"]);
    assert_eq!(changed, "a.txt");
    assert_eq!(git(top, &["rev-parse", "main"]), wire);
    assert_eq!(git(top, &["status", "--porcelain"]), "");
}
