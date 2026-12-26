use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const IDENTITY: &[&str] = &["-c", "user.email=t@example.com", "-c", "user.name=t"];

/// Run Git with the fixture identity and commit signing disabled.
pub(crate) fn unsigned(dir: &Path, args: &[&str]) -> String {
    configured(dir, args, &["-c", "commit.gpgsign=false"])
}

/// Run Git with the fixture identity.
pub(crate) fn with_identity(dir: &Path, args: &[&str]) -> String {
    configured(dir, args, &[])
}

/// Run Git with the fixture identity, signing and CRLF conversion disabled.
pub(crate) fn without_crlf(dir: &Path, args: &[&str]) -> String {
    configured(
        dir,
        args,
        &["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"],
    )
}

/// Run Git with its normal configuration.
pub(crate) fn plain(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    text(output, args)
}

fn configured(dir: &Path, args: &[&str], options: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(IDENTITY)
        .args(options)
        .args(args)
        .output()
        .expect("git runs");
    text(output, args)
}

fn text(output: Output, args: &[&str]) -> String {
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Create a bare origin and a working clone on the pushed feature branch.
pub(crate) fn review_repo(root: &Path) -> (PathBuf, PathBuf) {
    let origin = root.join("origin.git");
    let clone = root.join("clone");
    std::fs::create_dir_all(&origin).unwrap();
    plain(&origin, &["init", "--bare", "-q"]);
    plain(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    plain(&clone, &["config", "user.name", "Test"]);
    plain(&clone, &["config", "user.email", "test@example.com"]);
    plain(&clone, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(clone.join("greeting.txt"), "hello").unwrap();
    plain(&clone, &["add", "-A"]);
    plain(&clone, &["commit", "-q", "-m", "add greeting"]);
    plain(&clone, &["push", "-q", "-u", "origin", "feature"]);
    // A binding is checked against the checkout's `origin`, so it names the GitHub repository;
    // git still reaches the bare repository through `insteadOf`.
    let bare = origin.display().to_string().replace('\\', "/");
    let github = "https://github.com/owner/repo.git";
    plain(&clone, &["config", "remote.origin.url", github]);
    plain(
        &clone,
        &["config", &format!("url.{bare}.insteadOf"), github],
    );
    (origin, clone)
}
