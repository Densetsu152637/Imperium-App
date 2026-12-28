//! The command line on a server (`daemon.server`): `imperium runtime vllm setup --docker` is
//! refused before anything is checked or downloaded.

use std::process::{Command, Stdio};

#[test]
fn a_server_refuses_to_set_up_vllm_in_docker() {
    use imperium_local::caller::{Verdict, verdict};
    // The command inherits this process's verdict: an agent's is refused before the server check
    // (`local::refuse_for_agents`).
    if verdict() == Verdict::Agent {
        return eprintln!("skipped: this test process runs under an agent");
    }
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_imperium"))
        .env("IMPERIUM_HOME", home.path())
        .env("IMPERIUM_DAEMON__SERVER", "true")
        // Local models are off by default, and setting vLLM up is refused while they are.
        .env("IMPERIUM_MODELS__LOCAL__ENABLED", "true")
        .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
        .args(["runtime", "vllm", "setup", "--docker", "--yes"])
        .stdin(Stdio::null())
        .output()
        .expect("the imperium binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("vLLM in Docker is unavailable on a server"),
        "{stderr}"
    );
    // Nothing was set up.
    assert!(!home.path().join("data").join("vllm").exists());
}

/// `imperium secret set|delete` follows the daemon's store: with Docker secrets it fails before
/// reading a value, names the secret and nothing else, and writes nowhere (not the folder, the
/// data folder or the encrypted file).
#[test]
fn secret_commands_are_refused_when_secrets_are_docker_secrets() {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    let secrets = tempfile::tempdir().unwrap();
    std::fs::write(secrets.path().join("kept"), "kept-value\n").unwrap();
    let value = "sentinel-secret-value";
    for args in [["secret", "set", "kept"], ["secret", "delete", "kept"]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env("IMPERIUM_HOME", home.path())
            .env("IMPERIUM_SECRETS__STORE", "directory")
            .env("IMPERIUM_SECRETS__DIRECTORY", secrets.path())
            .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the imperium binary runs");
        let _ = child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{value}\n").as_bytes());
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{args:?}: {stderr}");
        assert!(
            stderr.contains("Docker secrets") && stderr.contains("`kept`"),
            "{args:?}: {stderr}"
        );
        assert!(!stderr.contains(value) && !stdout.contains(value));
    }
    // Nothing changed anywhere.
    assert_eq!(
        std::fs::read_to_string(secrets.path().join("kept")).unwrap(),
        "kept-value\n"
    );
    assert_eq!(std::fs::read_dir(secrets.path()).unwrap().count(), 1);
    for stray in ["secrets.enc", "secrets.key"] {
        assert!(!home.path().join("data").join(stray).exists(), "{stray}");
        assert!(!home.path().join("config").join(stray).exists(), "{stray}");
    }
}

/// Rekeying is this machine's file only: refused for Docker secrets and with `--remote`, writing
/// nothing.
#[test]
fn secret_rekey_is_refused_for_docker_secrets_and_a_remote_server() {
    let home = tempfile::tempdir().unwrap();
    let secrets = tempfile::tempdir().unwrap();
    for (args, says) in [
        (vec!["secret", "rekey"], "read-only"),
        (vec!["--remote", "box", "secret", "rekey"], "--remote"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env("IMPERIUM_HOME", home.path())
            .env("IMPERIUM_SECRETS__STORE", "directory")
            .env("IMPERIUM_SECRETS__DIRECTORY", secrets.path())
            .env("IMPERIUM_NO_DAEMON_SPAWN", "1")
            .args(&args)
            .output()
            .expect("the imperium binary runs");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {stderr}");
        assert!(stderr.contains(says), "{args:?}: {stderr}");
    }
    for stray in ["secrets.enc", "secrets.key"] {
        assert!(!home.path().join("data").join(stray).exists(), "{stray}");
    }
}
