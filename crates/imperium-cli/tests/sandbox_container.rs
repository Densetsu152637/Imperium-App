//! `imperium sandbox exec --backend container`: what it refuses (never running on the host) and
//! that Ctrl+C removes the container. The tests that need Docker skip without it, unless
//! `IMPERIUM_REQUIRE_CONTAINER` is set.

#![cfg(target_os = "linux")]

use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    thread::sleep,
    time::Duration,
};

/// The image the server's Dockerfile pins; CI pulls it before the tests.
const IMAGE: &str =
    "debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0";

struct Scratch {
    base: tempfile::TempDir,
}

impl Scratch {
    fn new(config: &str) -> Self {
        let base = tempfile::Builder::new()
            .prefix("container-cli-")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .unwrap();
        for dir in ["home", "imperium/config", "cache", "ws"] {
            fs::create_dir_all(base.path().join(dir)).unwrap();
        }
        let scratch = Self { base };
        fs::write(scratch.path("imperium/config").join("config.toml"), config).unwrap();
        scratch
    }

    fn path(&self, name: &str) -> PathBuf {
        self.base.path().canonicalize().unwrap().join(name)
    }

    fn exec(&self, program: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_imperium"));
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.path("home"))
            .env("IMPERIUM_HOME", self.path("imperium"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .current_dir(self.path("ws"))
            .args(["sandbox", "exec", "--backend", "container", "--"])
            .args(program);
        command
    }

    /// Runs a command that would leave a file on the host, and checks that it was refused.
    fn refused(&self, why: &str) {
        self.refused_with(&[], why);
    }

    /// [`Scratch::refused`] with `env` set for the command.
    fn refused_with(&self, env: &[(&str, &str)], why: &str) {
        let marker = self.path("home").join("ran");
        let out = self
            .exec(&["touch", marker.to_str().unwrap()])
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(125), "{stderr}");
        assert!(stderr.contains(why), "{why:?} expected: {stderr}");
        assert!(!marker.exists(), "{stderr}");
    }
}

fn docker_ready() -> bool {
    let ready = Command::new("docker")
        .args(["image", "inspect", IMAGE])
        .output()
        .is_ok_and(|out| out.status.success());
    let required = std::env::var("IMPERIUM_REQUIRE_CONTAINER")
        .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
    assert!(ready || !required, "Docker and the image are required here");
    ready
}

#[test]
fn it_refuses_and_never_runs_on_the_host() {
    Scratch::new("").refused("isolation.container_image is not set");
    Scratch::new("[isolation]\ncontainer_image = 'x'\ncontainer_runtime = '/nonexistent/docker'\n")
        .refused("container runtime missing");
    // Server mode is read from the environment only, never from a file.
    Scratch::new("[isolation]\ncontainer_image = 'x'\n")
        .refused_with(&[("IMPERIUM_DAEMON__SERVER", "true")], "daemon.server");
    if docker_ready() {
        Scratch::new("[isolation]\ncontainer_image = 'imperium-test/absent:none'\n")
            .refused("is not present locally");
    }
}

#[test]
fn ctrl_c_removes_the_container() {
    if !docker_ready() {
        return;
    }
    let scratch = Scratch::new(&format!("[isolation]\ncontainer_image = '{IMAGE}'\n"));
    let mut child = scratch
        .exec(&["sleep", "120"])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let listed = |name: &str| {
        let out = Command::new("docker")
            .args(["ps", "-a", "--format", "{{.Names}}", "--filter"])
            .arg(format!("name={name}"))
            .output()
            .unwrap();
        !out.stdout.is_empty()
    };
    let name = (0..300)
        .find_map(|_| {
            sleep(Duration::from_millis(200));
            let runs = fs::read_dir(scratch.path("cache").join("imperium-sandbox")).ok()?;
            runs.flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| format!("imperium-sbx-{}", entry.file_name().to_string_lossy()))
                .find(|name| listed(name))
        })
        .expect("the container started");
    let signalled = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(signalled.success());
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(!listed(&name), "{name} remains");
}
