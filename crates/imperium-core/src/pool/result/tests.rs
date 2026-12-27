use std::future::Future;
use std::pin::Pin;
use std::process::Command;

use imperium_protocol::methods::PoolSecretGrant;

use super::*;

/// Stands for the walk in the sandbox: a fixed list and fixed contents.
struct Walked {
    files: Vec<(&'static str, &'static str, &'static str)>,
    fails: bool,
}

impl Commands for Walked {
    fn run<'a>(&'a self, _: &'a str) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        Box::pin(async { String::new() })
    }

    fn walk<'a>(
        &'a self,
        script: &'a str,
        args: &'a [String],
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async move {
            if self.fails {
                return Err("timed out".to_string());
            }
            let mut out = Vec::new();
            for (path, mode, body) in &self.files {
                if script == walk::LIST {
                    out.extend(format!("f\0./{path}\0{mode}\0").into_bytes());
                } else if args.iter().any(|arg| arg == &format!("./{path}")) {
                    out.extend(format!("./{path}\0{}\0{body}", body.len()).into_bytes());
                }
            }
            out.extend_from_slice(if script == walk::LIST { b"E\0" } else { b"\0" });
            Ok(out)
        })
    }
}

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
    text(done.stdout)
}

#[tokio::test]
async fn ignored_files_stay_out_known_modes_stay_and_secrets_are_redacted() {
    let repo = tempfile::tempdir().unwrap();
    let top = repo.path();
    git(top, &["init", "-q"]);
    std::fs::write(top.join(".gitignore"), "target/\n*.log\n").unwrap();
    std::fs::write(top.join("run.sh"), "echo\n").unwrap();
    std::fs::write(top.join("kept.log"), "tracked\n").unwrap();
    git(top, &["add", "-f", "."]);
    git(top, &["update-index", "--chmod=+x", "run.sh"]);
    git(top, &["commit", "-qm", "wire"]);
    let wire = git(top, &["rev-parse", "HEAD"]);
    let scratch = tempfile::tempdir().unwrap();
    let grants = Grants::default();
    grants
        .set(&[PoolSecretGrant {
            name: "A_KEY".into(),
            value: "sentinel-123".into(),
        }])
        .unwrap();
    let mut writer = Writer::open(&top.join(".git"), scratch.path(), "t1", &wire).unwrap();
    let walked = Walked {
        files: vec![
            (".gitignore", "100644", "target/\n*.log\n"),
            ("run.sh", "100755", "echo\n"),
            ("kept.log", "100644", "tracked\n"),
            ("target/out", "100644", "built"),
            ("new.log", "100644", "ignored"),
            ("new.txt", "100644", "key=sentinel-123\n"),
        ],
        fails: false,
    };
    let commit = writer.capture(&walked, &grants).await.unwrap().unwrap();
    let listed = git(top, &["ls-tree", "-r", &commit]);
    assert!(
        listed.contains("new.txt") && listed.contains("kept.log"),
        "{listed}"
    );
    assert!(
        !listed.contains("new.log") && !listed.contains("target"),
        "{listed}"
    );
    assert!(listed.contains("100755"), "{listed}");
    let body = git(top, &["cat-file", "blob", &format!("{commit}:new.txt")]);
    assert_eq!(body, "key=[redacted]");
    assert_eq!(git(top, &["rev-parse", "refs/pool/t1/head"]), commit);
    let failed = Walked {
        files: Vec::new(),
        fails: true,
    };
    assert!(writer.capture(&failed, &grants).await.is_err());
    assert_eq!(git(top, &["rev-parse", "refs/pool/t1/head"]), commit);
    assert!(writer.bundle().unwrap().is_some());
}
