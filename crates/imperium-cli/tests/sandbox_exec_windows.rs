//! `imperium sandbox exec` on Windows: its command is untrusted, so no words in it may make the
//! program act as the sandbox's own launcher, which applies none of the caller's limits.

#![cfg(windows)]

use std::{
    fs,
    process::{Command, Output},
};

#[test]
fn the_launchers_own_words_are_an_ordinary_program_name() {
    let base = tempfile::Builder::new()
        .prefix("wrapper-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let project = base.path().join("project");
    for dir in ["project", "imperium", "cache"] {
        fs::create_dir_all(base.path().join(dir)).unwrap();
    }
    let imperium = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env("IMPERIUM_HOME", base.path().join("imperium"))
            .env("LOCALAPPDATA", base.path().join("cache"))
            .current_dir(&project)
            .args(args)
            .output()
            .unwrap()
    };
    // Its probe makes the shared container, so the launch below would find it.
    let status = imperium(&["sandbox", "status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();

    let system32 = format!(r"{}\System32", std::env::var("SystemRoot").unwrap());
    let done = imperium(&[
        "sandbox",
        "exec",
        "--network",
        "off",
        "--",
        "imperium-appcontainer-launch",
        "Imperium.Sandbox",
        "Imperium.Sandbox.0123456789abcdef0123456789abcdef",
        "on",
        &system32,
        &format!(r"{system32}\cmd.exe"),
        "/D",
        "/C",
        "echo LAUNCHED",
    ]);
    let stdout = String::from_utf8_lossy(&done.stdout);
    let stderr = String::from_utf8_lossy(&done.stderr);
    assert!(!stdout.contains("LAUNCHED"), "{stdout}{stderr}");
    let launcher_spoke = stderr
        .lines()
        .any(|line| line.starts_with("appcontainer: "));
    assert!(!launcher_spoke, "{stderr}");
    assert_eq!(done.status.code(), Some(125), "{stdout}{stderr}");
    let refusal = if status["available"] == true {
        "the program imperium-appcontainer-launch was not found"
    } else {
        "no sandbox is available here"
    };
    assert!(stderr.contains(refusal), "{status}: {stderr}");
}

/// `status` names the backend headless runs use, and `exec` confines with it: a write outside the
/// copy and a connection both fail, and the source folder is unchanged.
#[test]
fn status_and_exec_use_the_appcontainer() {
    let base = tempfile::Builder::new()
        .prefix("confined-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let project = base.path().join("project");
    for dir in ["project", "imperium", "cache"] {
        fs::create_dir_all(base.path().join(dir)).unwrap();
    }
    fs::write(project.join("kept.txt"), "kept").unwrap();
    let imperium = |args: &[&str]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_imperium"))
            .env("IMPERIUM_HOME", base.path().join("imperium"))
            .env("LOCALAPPDATA", base.path().join("cache"))
            .current_dir(&project)
            .args(args)
            .output()
            .unwrap()
    };
    let status = imperium(&["sandbox", "status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["backend"], "appcontainer", "{status}");
    if status["available"] != true {
        let required = std::env::var("IMPERIUM_REQUIRE_THROWAWAY").as_deref() == Ok("1");
        assert!(!required, "the sandbox is required here: {status}");
        return;
    }
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let script = format!(
        "echo changed>\"{}\" & curl.exe -sS --max-time 5 http://{}/",
        project.join("kept.txt").display(),
        server.local_addr().unwrap()
    );
    let done = imperium(&["sandbox", "exec", "--", "cmd", "/D", "/C", &script]);
    assert!(!done.status.success(), "{done:?}");
    assert!(server.accept().is_err(), "the sandbox reached the network");
    assert_eq!(
        fs::read_to_string(project.join("kept.txt")).unwrap(),
        "kept"
    );
}
