//! The escape checks with the container backend. They skip without a runtime and the image, unless
//! `IMPERIUM_REQUIRE_CONTAINER` is set, as CI's Linux job sets it.

#![cfg(unix)]

use std::{fs, path::PathBuf, process::Command, time::Duration};

use imperium_limits::{Caps, Config, Launcher, Limits};
use imperium_sandbox::{
    Backend, Container, CopyOptions, EnvSpec, ExecOptions, Executed, HostPaths, Outcome,
    PrepareOptions, Prepared, Probe, RunRoot, SandboxSpec, build_environment, canonical_path,
    default_path_dirs, execute, folder_size, prepare,
};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_sandbox_launcher");
/// The image the server's Dockerfile pins; CI pulls it before the tests.
const IMAGE: &str =
    "debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0";
const MIB: u64 = 1 << 20;

struct Lab {
    base: tempfile::TempDir,
    prepared: Prepared,
    backend: Container,
    limits: Limits,
}

fn lab() -> Option<Lab> {
    let base = tempfile::Builder::new()
        .prefix("container-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let path = canonical_path(base.path()).unwrap();
    let make = |name: &str| {
        let dir = path.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    };
    let backend = Container::discover(
        "docker",
        IMAGE,
        Caps {
            memory_bytes: Some(512 * MIB),
            processes: Some(32),
            tasks: Some(128),
            cpu_percent: Some(100),
        },
        &[],
    );
    if let Probe::Unavailable(reason) = backend.probe() {
        let required = std::env::var("IMPERIUM_REQUIRE_CONTAINER")
            .is_ok_and(|value| !matches!(value.as_str(), "" | "0"));
        assert!(
            !required,
            "the container sandbox is required here: {reason}"
        );
        eprintln!("skipping: the container sandbox cannot run here ({reason})");
        return None;
    }
    let ws = make("ws");
    fs::write(ws.join("a"), "a").unwrap();
    let prepared = prepare(&PrepareOptions {
        host: HostPaths {
            home: Some(make("home")),
            temp: std::env::temp_dir(),
            config: make("config"),
            data: make("data"),
            sandbox_root: path.join("runs"),
            runtime_dir: None,
            extra: Vec::new(),
        },
        workspace: ws,
        root: RunRoot::new(path.join("runs")),
        copy: CopyOptions::default(),
        read_grants: Vec::new(),
    })
    .unwrap();
    let limits = Limits::new(Config {
        launcher: Some(Launcher {
            program: LAUNCHER.into(),
            args: Vec::new(),
        }),
        ..Config::default()
    })
    .unwrap();
    Some(Lab {
        base,
        prepared,
        backend,
        limits,
    })
}

impl Lab {
    async fn run(
        &self,
        script: &str,
        tune: impl FnOnce(&mut SandboxSpec, &mut ExecOptions),
    ) -> Executed {
        let paths = self.prepared.run.paths().clone();
        let mut spec =
            SandboxSpec::new(paths.clone(), "sh".into(), vec!["-c".into(), script.into()]);
        spec.env = build_environment(
            &EnvSpec {
                path_dirs: &default_path_dirs(),
                home: &paths.home,
                tmp: &paths.tmp,
                pass_through: &[],
                api_key_env: Some("CANARY_API_KEY"),
            },
            &|name| (name == "CANARY_API_KEY").then(|| "CANARY-KEY-VALUE".into()),
        )
        .unwrap();
        let mut options = ExecOptions {
            capture: true,
            timeout: Duration::from_secs(60),
            ..ExecOptions::default()
        };
        tune(&mut spec, &mut options);
        execute(&self.limits, &self.backend, &spec, &options)
            .await
            .unwrap()
    }

    /// Whether any container still has this run's name.
    fn left_behind(&self) -> bool {
        let folder = &self.prepared.run.paths().folder;
        let id = folder.file_name().unwrap().to_string_lossy();
        let out = Command::new("docker")
            .args(["ps", "-a", "--format", "{{.Names}}", "--filter"])
            .arg(format!("name=imperium-sbx-{id}"))
            .output()
            .unwrap();
        assert!(out.status.success());
        !out.stdout.is_empty()
    }
}

#[tokio::test]
async fn nothing_of_the_host_is_reached() {
    let Some(lab) = lab() else { return };
    let canary = lab.base.path().join("home").join("canary");
    fs::write(&canary, "HOST-CANARY").unwrap();
    let outside: PathBuf = lab.base.path().join("home").join("written");
    let script = format!(
        "cat '{}'; echo x > '{}'; env; id -u; echo ok > made; cat /proc/net/dev",
        canary.display(),
        outside.display()
    );
    let done = lab.run(&script, |_, _| {}).await;
    let out = done.stdout_text();
    assert!(!out.contains("HOST-CANARY"), "{out}");
    assert!(!out.contains("CANARY-KEY-VALUE"), "{out}");
    assert!(!outside.exists(), "{out}");
    // The copy is writable, as the caller.
    let made = lab.prepared.run.paths().workspace.join("made");
    assert_eq!(fs::read_to_string(made).unwrap(), "ok\n", "{out}");
    // `--network none` has the loopback interface alone.
    assert!(!out.contains("eth0"), "{out}");
    assert!(!lab.left_behind());

    // With the network on there is an interface out.
    let done = lab
        .run("cat /proc/net/dev", |spec, _| spec.network = true)
        .await;
    assert!(
        done.stdout_text().contains("eth0"),
        "{}",
        done.stdout_text()
    );
}

#[tokio::test]
async fn a_timeout_removes_the_container() {
    let Some(lab) = lab() else { return };
    let done = lab
        .run("sleep 120", |_, options| {
            options.timeout = Duration::from_secs(5);
        })
        .await;
    assert_eq!(done.outcome, Outcome::TimedOut);
    assert!(!lab.left_behind());
}

#[tokio::test]
async fn a_disk_cap_stop_removes_the_container() {
    let Some(lab) = lab() else { return };
    let start = folder_size(&lab.prepared.run.paths().folder).bytes;
    let done = lab
        .run(
            "for i in 1 2 3 4 5 6; do head -c 524288 /dev/zero > f$i; done; sleep 120",
            |spec, options| {
                spec.disk_cap_bytes = 4 * MIB;
                options.disk_total_bytes = Some(start + MIB);
                options.disk_poll = Duration::from_millis(200);
            },
        )
        .await;
    assert!(
        matches!(done.outcome, Outcome::DiskLimit(_)),
        "{:?}",
        done.outcome
    );
    assert!(!lab.left_behind());
}
