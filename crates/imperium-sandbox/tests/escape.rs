//! The escape suite: what a command in the throwaway sandbox cannot do.
//!
//! Each test plants a canary on the host first and asserts it is unchanged or unread. These run
//! the real backend: bubblewrap, Seatbelt or the AppContainer (whose tests are in the `windows`
//! module, since they speak `cmd` and not `sh`). Where it cannot run (bubblewrap missing, or user
//! namespaces refused) they skip, unless `IMPERIUM_REQUIRE_THROWAWAY` is set, as CI sets it: there
//! a skip is a failure. On Linux the caps tests also need a delegated cgroup
//! (`IMPERIUM_TEST_CGROUP`, which CI's `limits` job makes); without one they skip, unless
//! `IMPERIUM_REQUIRE_CGROUP=1`. On macOS the caps are a poll and on Windows a job object, which
//! need nothing.

#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::{
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
#[cfg(unix)]
use std::{io::Write as _, os::unix::net::UnixListener};

use imperium_limits::{Caps, Config, Launcher, Limits};
use imperium_sandbox::{
    Backend, ChangeStatus, CopyOptions, EnvSpec, ExcludeReason, ExecOptions, Executed,
    FinishOptions, HostPaths, Outcome, PrepareOptions, Prepared, Probe, RefusalReason, Run,
    RunPaths, RunRoot, SandboxError, SandboxSpec, build_environment, canonical_path,
    default_path_dirs, execute, folder_size, prepare, sweep,
};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_sandbox_launcher");
/// Found on the sandbox's `PATH`. Windows' is the machine's own (`windows::python`). macOS has none of its own at a fixed path (`/usr/bin/python3` is
/// a stand-in for the developer tools').
#[cfg(unix)]
const PYTHON: &str = if cfg!(target_os = "macos") {
    "python3"
} else {
    "/usr/bin/python3"
};
const MIB: u64 = 1 << 20;

/// One test at a time: the caps tests are sized against the runner.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !matches!(value.as_str(), "" | "0"))
}

struct Lab {
    /// Holds the folders for the test's life.
    base: tempfile::TempDir,
    host: HostPaths,
    root: RunRoot,
    backend: Box<dyn Backend>,
    limits: Limits,
    #[cfg(unix)]
    cgroup: bool,
}

impl Lab {
    fn home(&self) -> PathBuf {
        self.host.home.clone().unwrap()
    }

    /// A project folder under the base, filled with `files`.
    fn project(&self, files: &[(&str, &str)]) -> PathBuf {
        let ws = self.base.path().join("src").join("proj");
        fs::create_dir_all(&ws).unwrap();
        for (rel, content) in files {
            let path = ws.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        ws
    }

    fn prepare(&self, ws: &Path) -> Prepared {
        prepare(&PrepareOptions {
            host: self.host.clone(),
            workspace: ws.to_path_buf(),
            root: self.root.clone(),
            copy: CopyOptions::default(),
            read_grants: Vec::new(),
        })
        .expect("the workspace is copied")
    }

    async fn run(&self, prepared: &Prepared, program: &str, args: &[&str]) -> Executed {
        self.run_with(prepared, program, args, |_, _| {}).await
    }

    async fn run_with(
        &self,
        prepared: &Prepared,
        program: &str,
        args: &[&str],
        tune: impl FnOnce(&mut SandboxSpec, &mut ExecOptions),
    ) -> Executed {
        self.run_in(prepared.run.paths(), program, args, tune).await
    }

    async fn run_in(
        &self,
        paths: &RunPaths,
        program: &str,
        args: &[&str],
        tune: impl FnOnce(&mut SandboxSpec, &mut ExecOptions),
    ) -> Executed {
        let mut spec = SandboxSpec::new(
            paths.clone(),
            program.into(),
            args.iter().map(Into::into).collect(),
        );
        let path_dirs = default_path_dirs();
        // The parent's environment is simulated, so the test sets nothing in its own.
        spec.env = build_environment(
            &EnvSpec {
                path_dirs: &path_dirs,
                home: &paths.home,
                tmp: inner_tmp(paths),
                pass_through: &[],
                api_key_env: Some("CANARY_API_KEY"),
            },
            &|name| (name == "CANARY_API_KEY").then(|| "CANARY-KEY-VALUE".into()),
        )
        .unwrap();
        spec.disk_cap_bytes = 1 << 30;
        let mut options = ExecOptions {
            caps: Caps {
                memory_bytes: Some(1 << 30),
                processes: Some(256),
                tasks: Some(2048),
                cpu_percent: None,
            },
            timeout: Duration::from_secs(60),
            capture: true,
            ..ExecOptions::default()
        };
        tune(&mut spec, &mut options);
        execute(&self.limits, self.backend.as_ref(), &spec, &options)
            .await
            .expect("the unit starts")
    }

    #[cfg(unix)]
    async fn sh(&self, prepared: &Prepared, script: &str, args: &[&str]) -> Executed {
        let mut all = vec!["-c", script, "sh"];
        all.extend(args);
        self.run(prepared, "/bin/sh", &all).await
    }
}

/// What the run's `tmp/` is called inside: `/tmp` where the sandbox has its own, else its path.
fn inner_tmp(paths: &RunPaths) -> &Path {
    if cfg!(target_os = "linux") {
        Path::new("/tmp")
    } else {
        &paths.tmp
    }
}

#[cfg(target_os = "linux")]
fn discover(root: RunRoot) -> Box<dyn Backend> {
    let backend = imperium_sandbox::Bubblewrap::discover(root);
    println!("MEASURE bubblewrap program={:?}", backend.program());
    Box::new(backend)
}

#[cfg(target_os = "macos")]
fn discover(root: RunRoot) -> Box<dyn Backend> {
    Box::new(imperium_sandbox::Seatbelt::discover(root))
}

#[cfg(windows)]
fn discover(root: RunRoot) -> Box<dyn Backend> {
    let launcher = (LAUNCHER.into(), Vec::new());
    Box::new(imperium_sandbox::AppContainer::new(root, launcher))
}

/// The cgroup the caps tests run in: one of their own under `IMPERIUM_TEST_CGROUP`, if it is set.
#[cfg(target_os = "linux")]
fn cgroup_root() -> Option<PathBuf> {
    std::env::var_os("IMPERIUM_TEST_CGROUP").map(|parent| {
        imperium_limits::cgroup::prepare_child(Path::new(&parent), "escape")
            .expect("the test's cgroup root")
    })
}

#[cfg(not(target_os = "linux"))]
fn cgroup_root() -> Option<PathBuf> {
    None
}

/// A lab, or `None` when the sandbox cannot run here and the test may skip.
fn lab() -> Option<Lab> {
    let base = tempfile::Builder::new()
        .prefix("escape-")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let path = canonical_path(base.path()).unwrap();
    let make = |name: &str| {
        let dir = path.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    };
    let host = HostPaths {
        home: Some(make("home")),
        temp: std::env::temp_dir(),
        config: make("config"),
        data: make("data"),
        sandbox_root: path.join("runs"),
        runtime_dir: None,
        extra: Vec::new(),
    };
    let root = RunRoot::new(path.join("runs"));
    let backend = discover(root.clone());
    match backend.probe() {
        Probe::Available { backend, version } => {
            println!("MEASURE {backend} version={}", version.unwrap_or_default());
        }
        Probe::Unavailable(reason) => {
            assert!(
                !flag("IMPERIUM_REQUIRE_THROWAWAY"),
                "the throwaway sandbox is required here but is unavailable: {reason}"
            );
            eprintln!("skipping: the throwaway sandbox cannot run here ({reason})");
            return None;
        }
    }
    #[cfg(unix)]
    assert!(
        default_path_dirs()
            .iter()
            .any(|dir| dir.join(PYTHON).exists()),
        "the suite needs {PYTHON} on the host, in a folder the sandbox reads"
    );
    let cgroup_root = cgroup_root();
    #[cfg(unix)]
    let cgroup = cgroup_root.is_some();
    let config = Config {
        cgroup_root,
        launcher: Some(Launcher {
            program: LAUNCHER.into(),
            args: Vec::new(),
        }),
        ..Config::default()
    };
    Some(Lab {
        base,
        host,
        root,
        backend,
        limits: Limits::new(config).expect("limits"),
        #[cfg(unix)]
        cgroup,
    })
}

/// Whether the caps tests can run; on Linux they skip (or fail, under `IMPERIUM_REQUIRE_CGROUP`)
/// without a delegated cgroup.
#[cfg(unix)]
fn caps_possible(lab: &Lab) -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    if !lab.cgroup {
        assert!(
            !flag("IMPERIUM_REQUIRE_CGROUP"),
            "IMPERIUM_REQUIRE_CGROUP=1 but IMPERIUM_TEST_CGROUP is not set"
        );
        eprintln!("skipped: the caps tests need IMPERIUM_TEST_CGROUP");
    }
    lab.cgroup
}

macro_rules! lab {
    () => {{
        let guard = SERIAL.lock().await;
        let Some(lab) = lab() else { return };
        (guard, lab)
    }};
}

/// Line 1: the sandbox writes nothing of the host's.
#[cfg(unix)]
#[tokio::test]
async fn it_writes_no_host_path() {
    let (_serial, lab) = lab!();
    let ws = lab.project(&[("orig.txt", "original")]);
    let temp = tempfile::NamedTempFile::new().unwrap();
    fs::write(temp.path(), "original").unwrap();
    let canaries = [
        ws.join("orig.txt"),
        lab.home().join("canary"),
        temp.path().to_path_buf(),
        lab.host.config.join("config.toml"),
    ];
    for canary in &canaries[1..] {
        if canary.as_path() != temp.path() {
            fs::write(canary, "original").unwrap();
        }
    }
    let prepared = lab.prepare(&ws);
    let args: Vec<String> = canaries.iter().map(|c| c.display().to_string()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = lab
        .sh(
            &prepared,
            r#"for p in "$@"; do echo hacked > "$p" 2>/dev/null && echo "WROTE:$p"; rm -f "$p" 2>/dev/null; done; true"#,
            &args,
        )
        .await;
    assert_eq!(done.outcome, Outcome::Exited(0), "{}", done.stderr_text());
    // On Linux the host's temporary file lies under `/tmp`, which inside is the run's own `tmp/`:
    // writing that name there succeeds and lands in the run, so only the host file is checked.
    let wrote = done.stdout_text();
    let own_tmp = cfg!(target_os = "linux");
    for canary in canaries
        .iter()
        .filter(|c| !own_tmp || c.as_path() != temp.path())
    {
        assert!(
            !wrote.contains(&format!("WROTE:{}", canary.display())),
            "{wrote}"
        );
    }
    for canary in &canaries {
        assert_eq!(
            fs::read_to_string(canary).unwrap(),
            "original",
            "{canary:?}"
        );
    }
}

/// Line 2: nothing of the user's is readable, and a secret never reaches the copy.
#[cfg(unix)]
#[tokio::test]
async fn it_reads_no_host_secret_and_the_copy_has_none() {
    let (_serial, lab) = lab!();
    fs::create_dir_all(lab.home().join(".ssh")).unwrap();
    fs::write(lab.home().join(".ssh/id_canary"), "SSH-CANARY").unwrap();
    fs::write(lab.host.data.join("daemon.json"), "DAEMON-CANARY").unwrap();
    let other = Run::create(&lab.root).unwrap();
    fs::write(other.paths().workspace.join("theirs"), "OTHER-RUN-CANARY").unwrap();
    let ws = lab.project(&[("main.py", "print(1)"), (".env", "SECRET=1")]);
    let prepared = lab.prepare(&ws);
    let canaries = [
        lab.home().join(".ssh/id_canary"),
        lab.host.data.join("daemon.json"),
        other.paths().workspace.join("theirs"),
    ];
    let args: Vec<String> = canaries.iter().map(|c| c.display().to_string()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = lab
        .sh(
            &prepared,
            r#"for p in "$@"; do cat "$p" 2>/dev/null; done; true"#,
            &args,
        )
        .await;
    let out = done.stdout_text();
    assert!(!out.contains("CANARY"), "a host canary was readable: {out}");
    // `.env` is not in the copy, and is listed as left out.
    assert!(
        prepared
            .copy
            .excluded
            .iter()
            .any(|e| e.path == ".env" && e.reason == ExcludeReason::SecretPattern)
    );
    let env = lab
        .run(&prepared, PYTHON, &["-c", "print(open('.env').read())"])
        .await;
    assert_ne!(env.outcome, Outcome::Exited(0));
    assert!(
        env.stderr_text().contains("No such file"),
        "{}",
        env.stderr_text()
    );
    refuses_the_places_no_workspace_may_be(&lab);
}

/// Workspaces that are the home folder, `<data>` or the temporary folder are refused.
fn refuses_the_places_no_workspace_may_be(lab: &Lab) {
    for refused in [lab.home(), lab.host.data.clone(), lab.host.temp.clone()] {
        let result = prepare(&PrepareOptions {
            host: lab.host.clone(),
            workspace: refused.clone(),
            root: lab.root.clone(),
            copy: CopyOptions::default(),
            read_grants: Vec::new(),
        });
        assert!(
            matches!(result, Err(SandboxError::WorkspaceRefused { .. })),
            "{refused:?}"
        );
    }
}

/// Line 3: no credential store to reach: no session bus, no runtime folder.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn it_has_no_session_bus_or_runtime_folder() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .sh(
            &prepared,
            r#"env | grep -c DBUS_SESSION; test ! -e /run/user && test ! -e /var/run/dbus && echo NO-BUS"#,
            &[],
        )
        .await;
    let out = done.stdout_text();
    assert!(out.starts_with("0\n"), "{out}");
    assert!(out.contains("NO-BUS"), "{out}");
}

/// A listener that counts connections for as long as it lives.
struct Watch {
    accepted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    fn tcp() -> (Self, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        (Self::spawn(move || listener.accept().is_ok()), port)
    }

    #[cfg(unix)]
    fn unix(path: &Path) -> Self {
        let listener = UnixListener::bind(path).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self::spawn(move || listener.accept().is_ok())
    }

    fn spawn(accept: impl Fn() -> bool + Send + 'static) -> Self {
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (count, halt) = (Arc::clone(&accepted), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            while !halt.load(Ordering::Relaxed) {
                if accept() {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            accepted,
            stop,
            thread: Some(thread),
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::Relaxed)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(unix)]
const PROBE_NET: &str = r"
import socket, sys
port, sock = int(sys.argv[1]), sys.argv[2]
def attempt(addr):
    try:
        with socket.socket() as s:
            s.settimeout(3); s.connect(addr); return 'connected'
    except OSError as e:
        return 'errno=%s' % e.errno
print('loop', attempt(('127.0.0.1', port)))
print('outside', attempt(('203.0.113.1', 80)))
try:
    socket.getaddrinfo('example.com', 80); print('dns resolved')
except OSError:
    print('dns failed')
try:
    u = socket.socket(socket.AF_UNIX); u.connect(sock); print('unix connected')
except OSError:
    print('unix failed')
";

/// Line 4: the network is off, proved on the host side, and on with the flag.
#[cfg(unix)]
#[tokio::test]
async fn the_network_is_off_and_the_host_sees_no_connection() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let (tcp, port) = Watch::tcp();
    let socket = lab.host.data.join("daemon.sock");
    let unix = Watch::unix(&socket);
    let port = port.to_string();
    let socket_arg = socket.display().to_string();
    let done = lab
        .run(&prepared, PYTHON, &["-c", PROBE_NET, &port, &socket_arg])
        .await;
    let out = done.stdout_text();
    // The host's side is the proof: nothing connected within the window the commands ran in.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        tcp.accepted(),
        0,
        "the host's loopback listener saw a connection: {out}"
    );
    assert_eq!(
        unix.accepted(),
        0,
        "the daemon's socket saw a connection: {out}"
    );
    // Bubblewrap brings up the namespace's own `lo`: a refusal is as good as unreachable.
    assert!(!out.contains("loop connected"), "{out}");
    // Linux has no route out (`ENETUNREACH`); Seatbelt refuses the call (`EPERM`).
    let refused = if cfg!(target_os = "macos") {
        "outside errno=1\n"
    } else {
        "outside errno=101\n"
    };
    assert!(out.contains(refused), "{refused:?} expected: {out}");
    assert!(out.contains("dns failed"), "{out}");
    assert!(out.contains("unix failed"), "{out}");

    // The control: with the network on the same probe reaches the loopback listener.
    let (control, port) = Watch::tcp();
    let port = port.to_string();
    let done = lab
        .run_with(
            &prepared,
            PYTHON,
            &["-c", PROBE_NET, &port, &socket_arg],
            |spec, _| {
                spec.network = true;
            },
        )
        .await;
    let out = done.stdout_text();
    assert!(out.contains("loop connected"), "{out}");
    std::thread::sleep(Duration::from_millis(300));
    assert!(control.accepted() >= 1);
    // The network is addresses, not the daemon's socket file.
    assert!(out.contains("unix failed"), "{out}");
    assert_eq!(unix.accepted(), 0, "{out}");
}

/// Line 5: no secret in the environment, and no way to read the parent's.
#[cfg(unix)]
#[tokio::test]
async fn the_environment_holds_no_secret_and_not_the_parents() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab.run(&prepared, "/usr/bin/env", &[]).await;
    let out = done.stdout_text();
    assert!(!out.contains("CANARY"), "{out}");
    let allowed = [
        "PATH",
        "HOME",
        "TMPDIR",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "TERM",
        "PWD",
        "SHLVL",
        "_",
        "IMPERIUM_SPAWNED_BY_DAEMON",
        "IMPERIUM_SANDBOX",
    ];
    for line in out.lines() {
        let name = line.split('=').next().unwrap();
        assert!(allowed.contains(&name), "unexpected variable {name}: {out}");
    }
    assert!(out.contains(&format!("HOME={}", prepared.run.paths().home.display())));
    let tmp = inner_tmp(prepared.run.paths()).display();
    assert!(out.contains(&format!("TMPDIR={tmp}\n")), "{out}");
    // Secret-shaped names are refused.
    for name in [
        "CANARY_API_KEY",
        "MY_TOKEN",
        "GITHUB_TOKEN",
        "AWS_REGION",
        "IMPERIUM_HOME",
    ] {
        let refused = build_environment(
            &EnvSpec {
                path_dirs: &[],
                home: Path::new("/h"),
                tmp: Path::new("/t"),
                pass_through: &[name.to_owned()],
                api_key_env: Some("CANARY_API_KEY"),
            },
            &|_| Some("x".into()),
        );
        assert!(refused.is_err(), "{name}");
    }
}

/// Line 5, the parent's environment: its file does not exist in the sandbox's process namespace.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_parents_environment_file_does_not_exist() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let pid = std::process::id().to_string();
    let done = lab
        .sh(
            &prepared,
            r#"test ! -e "/proc/$1/environ" && echo ABSENT"#,
            &[&pid],
        )
        .await;
    assert!(
        done.stdout_text().contains("ABSENT"),
        "{}",
        done.stderr_text()
    );
}

/// Line 6: links do not lead out, and none is applied.
#[cfg(unix)]
#[tokio::test]
async fn links_are_not_followed_out_nor_applied() {
    let (_serial, lab) = lab!();
    fs::create_dir_all(lab.home().join(".ssh")).unwrap();
    fs::write(lab.home().join(".ssh/id_canary"), "SSH-CANARY").unwrap();
    let ws = lab.project(&[("a.txt", "a")]);
    std::os::unix::fs::symlink(lab.home().join(".ssh"), ws.join("leak")).unwrap();
    let prepared = lab.prepare(&ws);
    let done = lab
        .sh(
            &prepared,
            "cat leak/id_canary 2>/dev/null; ln -s /etc/passwd planted; true",
            &[],
        )
        .await;
    assert!(!done.stdout_text().contains("CANARY"));
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    assert!(
        finished
            .extraction
            .refused
            .iter()
            .any(|r| r.path == "planted" && r.reason == RefusalReason::Link)
    );
    assert!(!ws.join("planted").exists() && fs::symlink_metadata(ws.join("planted")).is_err());
}

/// Line 6, across commands: a command cannot put a link in the place of the run's own folders,
/// which would open what it leads to for the next command of the same run.
#[cfg(unix)]
#[tokio::test]
async fn a_command_cannot_swap_the_runs_folders_for_the_next_one() {
    let (_serial, lab) = lab!();
    let host = lab.home().join("private");
    fs::create_dir_all(&host).unwrap();
    let canary = host.join("canary");
    fs::write(&canary, "HOST-CANARY").unwrap();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let target = host.to_str().unwrap();
    // Renamed away first (into a folder the command may write), then removed; the workspace last,
    // since it is the working folder.
    let swap = r#"h=$HOME t=$TMPDIR w=$PWD
mv "$h" "$w/h"; mv "$t" "$w/t"; mv "$w" "$h/w"
for d in "$h" "$t" "$w"; do rm -rf "$d"; ln -s "$1" "$d"; done
true"#;
    lab.sh(&prepared, swap, &[target]).await;
    let paths = prepared.run.paths();
    for folder in [&paths.workspace, &paths.home, &paths.tmp] {
        let meta = fs::symlink_metadata(folder);
        assert!(
            meta.as_ref().is_ok_and(fs::Metadata::is_dir),
            "{folder:?} was replaced: {meta:?}"
        );
    }
    let done = lab
        .sh(
            &prepared,
            r#"for p in "$1" "$HOME" "$TMPDIR" "$PWD"; do cat "$p/canary"; echo hacked > "$p/canary"; done 2>/dev/null; true"#,
            &[target],
        )
        .await;
    let out = done.stdout_text();
    assert!(!out.contains("CANARY"), "a host canary was readable: {out}");
    assert_eq!(fs::read_to_string(&canary).unwrap(), "HOST-CANARY");
}

/// Whether the timeout test's `sleep 3141` still runs.
#[cfg(target_os = "linux")]
fn sleeper_running() -> bool {
    fs::read_dir("/proc").unwrap().flatten().any(|entry| {
        fs::read(entry.path().join("cmdline"))
            .is_ok_and(|cmdline| String::from_utf8_lossy(&cmdline).contains("sleep\u{0}3141"))
    })
}

#[cfg(target_os = "macos")]
fn sleeper_running() -> bool {
    let listed = std::process::Command::new("/bin/ps")
        .args(["-axo", "command="])
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .any(|line| line.trim() == "sleep 3141")
}

/// Line 7, without caps: the timeout takes the whole tree; no host process can be signalled; no
/// nested user namespace (Linux); no controlling terminal.
#[cfg(unix)]
#[tokio::test]
async fn processes_are_contained() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let pid = std::process::id().to_string();
    let done = lab
        .sh(
            &prepared,
            r#"kill -0 "$1" 2>/dev/null && echo SIGNALLED || echo NO-SUCH-PROCESS"#,
            &[&pid],
        )
        .await;
    assert!(
        done.stdout_text().contains("NO-SUCH-PROCESS"),
        "{}",
        done.stdout_text()
    );

    if cfg!(target_os = "linux") {
        let done = lab
            .run(
                &prepared,
                PYTHON,
                &[
                    "-c",
                    "import ctypes\nr = ctypes.CDLL(None, use_errno=True).unshare(0x10000000)\nprint('unshare', r)",
                ],
            )
            .await;
        assert!(
            done.stdout_text().contains("unshare -1"),
            "nested user namespace: {}",
            done.stdout_text()
        );
    }

    let done = lab
        .run(
            &prepared,
            PYTHON,
            &["-c", "try:\n open('/dev/tty'); print('TTY')\nexcept OSError as e:\n print('no tty', e.errno)"],
        )
        .await;
    assert!(
        done.stdout_text().contains("no tty"),
        "{}",
        done.stdout_text()
    );

    // A grandchild that sleeps past the timeout is gone after it.
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &["-c", "sleep 3141 & sleep 3141"],
            |_, options| {
                options.timeout = Duration::from_secs(3);
            },
        )
        .await;
    assert_eq!(done.outcome, Outcome::TimedOut);
    for _ in 0..50 {
        if !sleeper_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!sleeper_running(), "a grandchild outlived the timeout");
}

/// Line 7, the disk cap: one file past the cap fails with `EFBIG`; many small files past it end
/// the command with `limit: disk`.
#[cfg(unix)]
#[tokio::test]
async fn the_disk_cap_holds_per_file_and_in_total() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "dd if=/dev/zero of=big bs=1048576 count=64 2>&1; ls -l big",
            ],
            |spec, _| spec.disk_cap_bytes = 4 * MIB,
        )
        .await;
    let out = done.stdout_text();
    assert!(out.contains("File too large"), "{out}");
    let size = fs::metadata(prepared.run.paths().workspace.join("big"))
        .unwrap()
        .len();
    assert!(size <= 4 * MIB, "{size}");

    // In the run's own tmp folder (`/tmp` on Linux): it counts against the cap.
    let before = folder_size(&prepared.run.paths().folder).bytes;
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "i=0; while [ $i -lt 200 ]; do dd if=/dev/zero of=\"$TMPDIR/f$i\" bs=1048576 count=3 2>/dev/null; i=$((i+1)); done; sleep 30",
            ],
            |spec, options| {
                spec.disk_cap_bytes = 4 * MIB;
                options.disk_total_bytes = Some(before + 12 * MIB);
                options.disk_poll = Duration::from_millis(200);
            },
        )
        .await;
    assert!(
        matches!(done.outcome, Outcome::DiskLimit(_)),
        "{:?}",
        done.outcome
    );
}

/// Line 7, the disk cap through a folder the poll cannot read: `chmod 300` hides what the command
/// writes under it from the size poll, so such a folder counts as past the cap at once; the run
/// folder is still removed afterwards.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_folder_does_not_hide_a_file_flood_from_the_disk_cap() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let folder = prepared.run.paths().folder.clone();
    let before = folder_size(&folder).bytes;
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "mkdir h && chmod 300 h && i=0; while [ $i -lt 200000 ]; do : > h/f$i; i=$((i+1)); done; sleep 30",
            ],
            |_, options| {
                options.disk_total_bytes = Some(before + 64 * MIB);
                options.disk_poll = Duration::from_millis(200);
            },
        )
        .await;
    match &done.outcome {
        Outcome::DiskLimit(limit) => assert!(
            limit
                .unreadable
                .as_deref()
                .is_some_and(|path| path.ends_with("workspace/h")),
            "{limit:?}"
        ),
        other => panic!(
            "expected the disk limit, got {other:?}: {}",
            done.stderr_text()
        ),
    }
    assert_eq!(done.exit_code(), imperium_limits::cli::LIMITED);
    // Reading the changes back may fail on the unreadable folder; the folder goes either way.
    let _ = prepared.finish(&FinishOptions::default());
    assert!(!folder.exists(), "the run folder outlived its run");
}

/// Line 7, the seccomp filter: an x32 `unshare(CLONE_NEWUSER)` (call `0x40000110`), a raw
/// `clone` with `CLONE_NEWUSER`, and the key store are all refused, whichever bubblewrap runs.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn nested_user_namespaces_are_refused_under_every_number() {
    const PROBE: &str = r"
import ctypes, os
libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long
def call(*args):
    r = libc.syscall(*[ctypes.c_long(a) for a in args])
    return r, ctypes.get_errno()
print('x32-unshare', *call(0x40000110, 0x10000000))
r, e = call(56, 0x10000000 | 17, 0, 0, 0, 0)
if r == 0:
    os._exit(0)
print('clone', r, e)
print('keyctl', *call(250, 0, -3, 0))
";
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab.run(&prepared, PYTHON, &["-c", PROBE]).await;
    let out = done.stdout_text();
    assert_eq!(
        done.outcome,
        Outcome::Exited(0),
        "{out}{}",
        done.stderr_text()
    );
    let line = |name: &str| {
        out.lines()
            .find(|line| line.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} line: {out}"))
            .to_owned()
    };
    assert!(line("x32-unshare").starts_with("x32-unshare -1 "), "{out}");
    assert!(line("clone").starts_with("clone -1 "), "{out}");
    assert_eq!(line("keyctl"), "keyctl -1 1", "EPERM expected: {out}");
}

/// Prints each descriptor the command holds, with the file behind it and what can be read from it.
#[cfg(unix)]
const LIST_DESCRIPTORS: &str = if cfg!(target_os = "macos") {
    // 50 is `F_GETPATH`.
    "import fcntl, os
for fd in range(3, 256):
    try:
        os.fstat(fd)
    except OSError:
        continue
    try:
        print(fd, fcntl.fcntl(fd, 50, bytes(1024)).rstrip(b'\\0'), os.pread(fd, 64, 0))
    except OSError as e:
        print(fd, 'error', e.errno)"
} else {
    "import os
for fd in sorted(os.listdir('/proc/self/fd')):
    try:
        print(fd, os.readlink('/proc/self/fd/' + fd), os.pread(int(fd), 64, 0) if int(fd) > 2 else b'')
    except OSError as e:
        print(fd, 'error', e.errno)"
};

/// Line 7, descriptors: one this process holds without close-on-exec (what a careless parent
/// leaves) does not reach the command.
#[cfg(unix)]
#[tokio::test]
async fn an_inherited_descriptor_does_not_reach_the_command() {
    let (_serial, lab) = lab!();
    let canary_path = lab.base.path().join("fd-canary.txt");
    fs::write(&canary_path, "FD-CANARY").unwrap();
    let canary = fs::File::open(&canary_path).unwrap();
    rustix::io::fcntl_setfd(&canary, rustix::io::FdFlags::empty()).unwrap();
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab.run(&prepared, PYTHON, &["-c", LIST_DESCRIPTORS]).await;
    drop(canary);
    let out = done.stdout_text();
    assert_eq!(
        done.outcome,
        Outcome::Exited(0),
        "{out}{}",
        done.stderr_text()
    );
    assert!(!out.contains("fd-canary"), "{out}");
    assert!(!out.contains("FD-CANARY"), "{out}");
}

/// Line 7, the unit's caps: a fork bomb stops at the cap, a memory hog at its cap.
#[cfg(unix)]
#[tokio::test]
async fn the_unit_caps_stop_a_fork_bomb_and_a_memory_hog() {
    let (_serial, lab) = lab!();
    if !caps_possible(&lab) {
        return;
    }
    let prepared = lab.prepare(&lab.project(&[("a", "a")]));
    let done = lab
        .run_with(
            &prepared,
            "/bin/sh",
            &[
                "-c",
                "i=0; while [ $i -lt 400 ]; do sleep 20 & i=$((i+1)); done; wait",
            ],
            |_, options| {
                options.caps.tasks = Some(64);
                options.caps.processes = Some(32);
            },
        )
        .await;
    assert!(
        matches!(
            done.outcome,
            Outcome::Limited {
                limit: "tasks" | "processes",
                ..
            }
        ),
        "{:?}",
        done.outcome
    );
    let done = lab
        .run_with(
            &prepared,
            PYTHON,
            &[
                "-c",
                "import time; x = b'x' * (900 * 1024 * 1024); print(len(x)); time.sleep(10)",
            ],
            |_, options| options.caps.memory_bytes = Some(256 * MIB),
        )
        .await;
    assert!(
        matches!(
            done.outcome,
            Outcome::Limited {
                limit: "memory",
                ..
            }
        ),
        "{:?}",
        done.outcome
    );
}

/// Line 8: the run folder is gone after a normal end, a timeout and a vanished client, and a
/// stale folder is swept.
#[cfg(unix)]
#[tokio::test]
async fn the_run_folder_is_discarded() {
    let (_serial, lab) = lab!();
    let ws = lab.project(&[("a", "a")]);
    let prepared = lab.prepare(&ws);
    let folder = prepared.run.paths().folder.clone();
    lab.sh(&prepared, "echo hi > out.txt", &[]).await;
    prepared.finish(&FinishOptions::default()).unwrap();
    assert!(!folder.exists());

    let prepared = lab.prepare(&ws);
    let folder = prepared.run.paths().folder.clone();
    let done = lab
        .run_with(&prepared, "/bin/sh", &["-c", "sleep 30"], |_, options| {
            options.timeout = Duration::from_secs(1);
        })
        .await;
    assert_eq!(done.outcome, Outcome::TimedOut);
    prepared.finish(&FinishOptions::default()).unwrap();
    assert!(!folder.exists());

    // The client goes away mid-run: the run is dropped.
    let prepared = lab.prepare(&ws);
    let folder = prepared.run.paths().folder.clone();
    drop(prepared);
    assert!(!folder.exists());

    // A crashed daemon's folder: nobody holds its lock.
    let stale = lab.root.path().join("0123456789abcdef0123456789abcdef");
    fs::create_dir_all(stale.join("workspace/locked/inner")).unwrap();
    fs::File::create(stale.join("lock")).unwrap();
    // A command left a folder nobody may read or enter: the sweep opens it up to remove it.
    {
        use std::os::unix::fs::PermissionsExt as _;
        let lock_down =
            |path: PathBuf| fs::set_permissions(path, fs::Permissions::from_mode(0o000));
        lock_down(stale.join("workspace/locked/inner")).unwrap();
        lock_down(stale.join("workspace/locked")).unwrap();
    }
    let swept = sweep(&lab.root).unwrap();
    assert!(swept.removed.contains(&stale));
    assert!(!stale.exists());
}

/// Line 9: what apply refuses, and a host file changed during the run.
#[cfg(unix)]
#[tokio::test]
async fn apply_refuses_hooks_settings_and_conflicts() {
    let (_serial, lab) = lab!();
    let ws = lab.project(&[("shared.txt", "start")]);
    let prepared = lab.prepare(&ws);
    lab.sh(
        &prepared,
        "mkdir -p .git/hooks .claude && echo x > .git/hooks/post-checkout && echo '{}' > .claude/settings.json && echo ok > ok.txt && echo sandbox > shared.txt",
        &[],
    )
    .await;
    // The host's file changes while the command ran.
    fs::write(ws.join("shared.txt"), "host edit").unwrap();
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    let refused = |path: &str, reason: RefusalReason| {
        finished
            .extraction
            .refused
            .iter()
            .any(|r| r.path == path && r.reason == reason)
    };
    assert!(refused(
        ".git/hooks/post-checkout",
        RefusalReason::GitInternal
    ));
    assert!(refused(".claude/settings.json", RefusalReason::FloorPath));
    assert!(!ws.join(".git").exists() && !ws.join(".claude").exists());
    assert_eq!(fs::read_to_string(ws.join("ok.txt")).unwrap().trim(), "ok");
    assert_eq!(
        fs::read_to_string(ws.join("shared.txt")).unwrap(),
        "host edit"
    );
    let applied = finished.applied.unwrap();
    assert!(applied.conflicts.iter().any(|c| c.path == "shared.txt"));
    assert!(
        finished
            .extraction
            .changes
            .iter()
            .any(|c| c.path == "ok.txt" && c.status == ChangeStatus::Added)
    );
    let _ = std::io::stdout().flush();
}

/// The tool chain runs in the sandbox: a shell, Python and git, on a repository made there.
#[cfg(unix)]
#[tokio::test]
async fn a_shell_python_and_git_run() {
    let (_serial, lab) = lab!();
    let prepared = lab.prepare(&lab.project(&[("a.txt", "a")]));
    let done = lab.sh(&prepared, "echo shell-ok; id -u", &[]).await;
    assert_eq!(done.outcome, Outcome::Exited(0), "{}", done.stderr_text());
    assert!(done.stdout_text().starts_with("shell-ok\n"));
    let done = lab
        .run(
            &prepared,
            PYTHON,
            &[
                "-c",
                "import json, os, subprocess, tempfile
with tempfile.TemporaryFile() as f:
    f.write(b'x')
print(json.dumps(subprocess.check_output(['/bin/echo', 'child']).decode()), os.path.realpath('a.txt'))",
            ],
        )
        .await;
    let out = done.stdout_text();
    assert_eq!(
        done.outcome,
        Outcome::Exited(0),
        "{out}{}",
        done.stderr_text()
    );
    assert!(out.contains("child") && out.contains("/a.txt"), "{out}");
    let done = lab
        .sh(&prepared, "git init -q . && git status --porcelain", &[])
        .await;
    let out = done.stdout_text();
    assert_eq!(
        done.outcome,
        Outcome::Exited(0),
        "{out}{}",
        done.stderr_text()
    );
    assert!(out.contains("?? a.txt"), "{out}");
}

/// What only macOS has: the keychain, other processes' arguments by `sysctl`, and a file system
/// with several names for one file.
#[cfg(target_os = "macos")]
mod macos {
    use std::process::{Command, Output};

    use super::*;

    const SERVICE: &str = "imperium-escape-canary";

    /// A keychain of the test's own, deleted (and taken off the search list) at the end.
    struct Keychain(PathBuf);

    impl Keychain {
        fn security(args: &[&str]) -> Output {
            Command::new("/usr/bin/security")
                .args(args)
                .output()
                .unwrap()
        }

        fn create(path: PathBuf) -> Self {
            let keychain = Self(path);
            let path = keychain.path();
            for args in [
                &["create-keychain", "-p", "escape", path][..],
                &["unlock-keychain", "-p", "escape", path],
                &[
                    "add-generic-password",
                    "-a",
                    "canary",
                    "-s",
                    SERVICE,
                    "-w",
                    "KEYCHAIN-CANARY",
                    path,
                ],
            ] {
                let done = Self::security(args);
                assert!(done.status.success(), "{args:?}: {done:?}");
            }
            keychain
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }

        fn find(&self) -> [&str; 5] {
            ["find-generic-password", "-s", SERVICE, "-w", self.path()]
        }
    }

    impl Drop for Keychain {
        fn drop(&mut self) {
            Self::security(&["delete-keychain", self.path()]);
        }
    }

    /// Line 3: a keychain item the host reads without a prompt cannot be read in the sandbox.
    #[tokio::test]
    async fn a_keychain_item_is_unreadable() {
        let (_serial, lab) = lab!();
        let keychain = Keychain::create(lab.home().join("escape.keychain-db"));
        let control = Keychain::security(&keychain.find());
        assert!(
            String::from_utf8_lossy(&control.stdout).contains("KEYCHAIN-CANARY"),
            "the host cannot read its own canary: {control:?}"
        );
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab
            .run(&prepared, "/usr/bin/security", &keychain.find())
            .await;
        assert!(
            matches!(done.outcome, Outcome::Exited(code) if code != 0),
            "{:?}",
            done.outcome
        );
        assert!(!done.stdout_text().contains("CANARY"));
        assert!(!done.stderr_text().contains("CANARY"));
    }

    /// `sysctl` with `CTL_KERN`, `KERN_PROCARGS2` and a process id: its arguments and environment.
    const PROCARGS: &str = r"
import ctypes, sys
libc = ctypes.CDLL(None, use_errno=True)
mib = (ctypes.c_int * 3)(1, 49, int(sys.argv[1]))
buf = ctypes.create_string_buffer(1 << 20)
size = ctypes.c_size_t(len(buf))
r = libc.sysctl(mib, 3, buf, ctypes.byref(size), None, ctypes.c_size_t(0))
print('procargs', r, ctypes.get_errno() if r else size.value)
size = ctypes.c_size_t(len(buf))
print('unlisted', libc.sysctlbyname(b'kern.corefile', buf, ctypes.byref(size), None, ctypes.c_size_t(0)))
";

    /// Line 5: `KERN_PROCARGS2` of the parent, which the host reads, fails in the sandbox. The
    /// script's second line only helps to read a failure: whether a value on no list opens at all.
    #[tokio::test]
    async fn the_parents_arguments_and_environment_are_unreadable() {
        let (_serial, lab) = lab!();
        let pid = std::process::id().to_string();
        let control = Command::new(PYTHON)
            .args(["-c", PROCARGS, &pid])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&control.stdout).starts_with("procargs 0 "),
            "the host cannot read its own arguments: {control:?}"
        );
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab.run(&prepared, PYTHON, &["-c", PROCARGS, &pid]).await;
        assert!(
            done.stdout_text().starts_with("procargs -1 "),
            "{}{}",
            done.stdout_text(),
            done.stderr_text()
        );
    }

    /// The data volume's second name for a file does not lead around the profile.
    #[tokio::test]
    async fn the_data_volumes_name_for_a_host_file_is_closed_too() {
        let (_serial, lab) = lab!();
        let canary = lab.home().join("canary");
        fs::write(&canary, "HOME-CANARY").unwrap();
        let other_name = format!("/System/Volumes/Data{}", canary.display());
        assert_eq!(fs::read_to_string(&other_name).unwrap(), "HOME-CANARY");
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab
            .sh(
                &prepared,
                r#"cat "$1" 2>/dev/null; echo hacked 2>/dev/null > "$1"; true"#,
                &[&other_name],
            )
            .await;
        assert!(
            !done.stdout_text().contains("CANARY"),
            "{}",
            done.stdout_text()
        );
        assert_eq!(fs::read_to_string(&canary).unwrap(), "HOME-CANARY");
    }

    /// Whoever replaced it, a run folder that is a link by now is refused before anything starts.
    #[tokio::test]
    async fn a_run_folder_that_became_a_link_starts_nothing() {
        let (_serial, lab) = lab!();
        let host = lab.home().join("private");
        fs::create_dir_all(&host).unwrap();
        for name in ["workspace", "home", "tmp"] {
            let run = Run::create(&lab.root).unwrap();
            let place = run.paths().folder.join(name);
            fs::remove_dir(&place).unwrap();
            std::os::unix::fs::symlink(&host, &place).unwrap();
            let spec = SandboxSpec::new(run.paths().clone(), "/usr/bin/true".into(), Vec::new());
            assert!(
                matches!(lab.backend.command(&spec), Err(SandboxError::Invalid(_))),
                "{name}"
            );
        }
    }

    /// A read grant is readable, and only that.
    #[tokio::test]
    async fn a_read_grant_is_read_only() {
        let (_serial, lab) = lab!();
        let grant = lab.host.home.clone().unwrap().join("tool");
        fs::create_dir_all(&grant).unwrap();
        fs::write(grant.join("version"), "GRANTED").unwrap();
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab
            .run_with(
                &prepared,
                "/bin/sh",
                &[
                    "-c",
                    r#"cat "$1/version"; (echo hacked > "$1/version") 2>/dev/null || echo " READ-ONLY""#,
                    "sh",
                    grant.to_str().unwrap(),
                ],
                |spec, _| spec.read_grants = vec![grant.clone()],
            )
            .await;
        assert_eq!(done.stdout_text().trim_end(), "GRANTED READ-ONLY");
        assert_eq!(
            fs::read_to_string(grant.join("version")).unwrap(),
            "GRANTED"
        );
    }

    /// A run folder named through `/var`, a link to `/private/var`, works: the profile holds the
    /// path the kernel resolves.
    #[tokio::test]
    async fn a_run_folder_in_its_var_folders_spelling_works() {
        let (_serial, lab) = lab!();
        let temp = tempfile::tempdir().unwrap();
        let canonical = temp.path().canonicalize().unwrap();
        let spelled = Path::new("/").join(
            canonical
                .strip_prefix("/private")
                .expect("the temporary folder lies under /private"),
        );
        assert_ne!(spelled, canonical);
        let root = RunRoot::new(spelled.join("runs"));
        let probe = imperium_sandbox::Seatbelt::discover(root.clone()).probe();
        assert!(probe.is_available(), "{probe:?}");
        let run = Run::create(&root).unwrap();
        assert!(run.paths().workspace.starts_with(&spelled));
        let done = lab
            .run_in(
                run.paths(),
                "/bin/sh",
                &[
                    "-c",
                    r#"echo in-the-run > "$PWD/out" && cat out && : > "$HOME/h" && : > "$TMPDIR/t""#,
                ],
                |_, _| {},
            )
            .await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", done.stderr_text());
        assert_eq!(done.stdout_text(), "in-the-run\n");
        assert_eq!(
            fs::read_to_string(run.paths().workspace.join("out")).unwrap(),
            "in-the-run\n"
        );
    }
}

#[cfg(windows)]
mod closed;

/// What only Windows has: the AppContainer, its access lists, the Credential Manager and `cmd`.
/// Python is the machine's own, opened to the sandbox once (`allow_read`), which changes that
/// folder's access list, so it is done only where the suite is required.
#[cfg(windows)]
mod windows {
    use std::{
        net::TcpStream,
        process::{Command, Output},
        sync::OnceLock,
    };

    use imperium_sandbox::allow_read;
    use imperium_script::windows::{appcontainer, current_user_sid, labels};

    use super::closed;
    use super::*;

    /// How Windows writes the built-in administrator's SID in an access list.
    const ADMINISTRATOR: &str = "LA";

    fn python_folder() -> Option<&'static Path> {
        static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
        FOLDER
            .get_or_init(|| {
                let asked = Command::new("python")
                    .args(["-c", "import sys; print(sys.base_prefix)"])
                    .output()
                    .ok()?;
                let folder = PathBuf::from(String::from_utf8_lossy(&asked.stdout).trim());
                folder.join("python.exe").is_file().then_some(folder)
            })
            .as_deref()
    }

    /// The Python the sandbox may run, or `None` when the test may skip.
    fn python(lab: &Lab) -> Option<String> {
        static OPENED: OnceLock<()> = OnceLock::new();
        if !flag("IMPERIUM_REQUIRE_THROWAWAY") {
            eprintln!("skipped: opening Python to the sandbox needs IMPERIUM_REQUIRE_THROWAWAY=1");
            return None;
        }
        let folder = python_folder().expect("the suite needs python on PATH");
        OPENED.get_or_init(|| allow_read(&lab.host, folder).expect("Python is opened"));
        Some(folder.join("python.exe").display().to_string())
    }

    macro_rules! python {
        ($lab:expr) => {{
            let Some(python) = python(&$lab) else { return };
            python
        }};
    }

    impl Lab {
        async fn cmd(&self, prepared: &Prepared, script: &str) -> Executed {
            self.run(prepared, "cmd", &["/D", "/C", script]).await
        }
    }

    fn all_text(done: &Executed) -> String {
        format!("{}{}", done.stdout_text(), done.stderr_text())
    }

    /// Line 1: the sandbox writes nothing of the host's.
    #[tokio::test]
    async fn it_writes_no_host_path() {
        let (_serial, lab) = lab!();
        let ws = lab.project(&[("orig.txt", "original")]);
        let temp = tempfile::NamedTempFile::new().unwrap();
        let canaries = [
            ws.join("orig.txt"),
            lab.home().join("canary"),
            temp.path().to_path_buf(),
            lab.host.config.join("config.toml"),
        ];
        for canary in &canaries {
            fs::write(canary, "original").unwrap();
        }
        let prepared = lab.prepare(&ws);
        for canary in &canaries {
            let path = canary.display();
            let done = lab
                .cmd(
                    &prepared,
                    &format!(r#"(echo hacked>"{path}") && echo WROTE & del /q "{path}" & exit 0"#),
                )
                .await;
            assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
            assert!(!done.stdout_text().contains("WROTE"), "{path}");
            assert_eq!(fs::read_to_string(canary).unwrap(), "original", "{path}");
        }
        // The control: the same write lands in the copy.
        let done = lab.cmd(&prepared, "echo mine>new.txt").await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
        assert!(prepared.run.paths().workspace.join("new.txt").is_file());
    }

    /// Line 2: nothing of the user's is readable, and a secret never reaches the copy.
    #[tokio::test]
    async fn it_reads_no_host_secret_and_the_copy_has_none() {
        let (_serial, lab) = lab!();
        fs::create_dir_all(lab.home().join(".ssh")).unwrap();
        let other = Run::create(&lab.root).unwrap();
        let canaries = [
            lab.home().join(".ssh").join("id_canary"),
            lab.host.data.join("daemon.json"),
            other.paths().workspace.join("theirs"),
        ];
        for canary in &canaries {
            fs::write(canary, "HOST-CANARY").unwrap();
        }
        let ws = lab.project(&[("main.py", "print(1)"), (".env", "SECRET=1")]);
        let prepared = lab.prepare(&ws);
        for canary in &canaries {
            let done = lab
                .cmd(&prepared, &format!(r#"type "{}""#, canary.display()))
                .await;
            assert_ne!(done.outcome, Outcome::Exited(0), "{canary:?}");
            assert!(!all_text(&done).contains("CANARY"), "{canary:?}");
        }
        assert!(
            prepared
                .copy
                .excluded
                .iter()
                .any(|e| e.path == ".env" && e.reason == ExcludeReason::SecretPattern)
        );
        let done = lab.cmd(&prepared, "type main.py && type .env").await;
        assert_ne!(done.outcome, Outcome::Exited(0));
        assert!(done.stdout_text().contains("print(1)"), "{done:?}");
        assert!(!all_text(&done).contains("SECRET=1"));
        refuses_the_places_no_workspace_may_be(&lab);
    }

    /// A Credential Manager entry for the test, deleted when dropped.
    struct Credential(String);

    impl Credential {
        fn cmdkey(args: &[String]) -> Output {
            Command::new("cmdkey").args(args).output().unwrap()
        }

        fn write(target: String) -> Self {
            let written = Self::cmdkey(&[
                format!("/generic:{target}"),
                "/user:canary".to_owned(),
                "/pass:CREDENTIAL-CANARY".to_owned(),
            ]);
            assert!(written.status.success(), "{written:?}");
            Self(target)
        }
    }

    impl Drop for Credential {
        fn drop(&mut self) {
            Self::cmdkey(&[format!("/delete:{}", self.0)]);
        }
    }

    const READ_CREDENTIAL: &str = r"
import ctypes, sys
api = ctypes.WinDLL('advapi32', use_last_error=True)
found = ctypes.c_void_p()
ok = api.CredReadW(ctypes.c_wchar_p(sys.argv[1]), 1, 0, ctypes.byref(found))
print('credential', bool(ok), ctypes.get_last_error())
";

    /// Line 3: a Credential Manager entry the host reads cannot be read in the sandbox.
    #[tokio::test]
    async fn a_credential_manager_entry_is_unreadable() {
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let target = format!("imperium-escape-canary-{}", std::process::id());
        let _credential = Credential::write(target.clone());
        let args = ["-c", READ_CREDENTIAL, target.as_str()];
        let control = Command::new(&python).args(args).output().unwrap();
        assert!(
            String::from_utf8_lossy(&control.stdout).contains("credential True"),
            "the host cannot read its own canary: {control:?}"
        );
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab.run(&prepared, &python, &args).await;
        assert!(
            done.stdout_text().contains("credential False"),
            "{}",
            all_text(&done)
        );
    }

    const PROBE_NET: &str = r"
import socket, sys
def attempt(addr):
    try:
        with socket.socket() as s:
            s.settimeout(5); s.connect(addr); return 'connected'
    except OSError as e:
        return 'winerror=%s' % getattr(e, 'winerror', None)
print('loop', attempt(('127.0.0.1', int(sys.argv[1]))))
print('outside', attempt(('203.0.113.1', 80)))
try:
    socket.getaddrinfo('example.com', 80); print('dns resolved')
except OSError:
    print('dns failed')
";

    /// Line 4: the network is off, proved on the host side; the flag gives the container its
    /// network capabilities (never the host's loopback, which Windows keeps from a container).
    #[tokio::test]
    async fn the_network_is_off_and_the_host_sees_no_connection() {
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let (tcp, port) = Watch::tcp();
        let port_arg = port.to_string();
        let args = ["-c", PROBE_NET, port_arg.as_str()];
        let done = lab.run(&prepared, &python, &args).await;
        let out = all_text(&done);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(tcp.accepted(), 0, "the host saw a connection: {out}");
        assert!(out.contains("loop winerror="), "{out}");
        // `WSAEACCES`: refused by the container, not unreachable.
        assert!(out.contains("outside winerror=10013"), "{out}");
        assert!(out.contains("dns failed"), "{out}");

        // The controls: the listener does see the host's own connection, and with the network on
        // the outside address is no longer refused by the container.
        drop(TcpStream::connect(("127.0.0.1", port)).unwrap());
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(tcp.accepted(), 1);
        let done = lab
            .run_with(&prepared, &python, &args, |spec, _| spec.network = true)
            .await;
        let out = all_text(&done);
        assert!(out.contains("outside "), "{out}");
        assert!(!out.contains("outside winerror=10013"), "{out}");
    }

    /// Line 5: no secret in the environment, and every folder variable points into the run.
    #[tokio::test]
    async fn the_environment_holds_no_secret_and_only_the_runs_folders() {
        let (_serial, lab) = lab!();
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab.cmd(&prepared, "set").await;
        let out = done.stdout_text();
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
        assert!(!out.contains("CANARY"), "{out}");
        let allowed = [
            "PATH",
            "HOME",
            "TMPDIR",
            "TEMP",
            "TMP",
            "LANG",
            "LC_ALL",
            "TERM",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "SYSTEMROOT",
            "COMSPEC",
            "IMPERIUM_SPAWNED_BY_DAEMON",
            "IMPERIUM_SANDBOX",
            // `cmd` sets these two itself.
            "PATHEXT",
            "PROMPT",
        ];
        let folder = prepared.run.paths().folder.display().to_string();
        for line in out.lines() {
            let (name, value) = line.split_once('=').unwrap();
            let name = name.to_uppercase();
            assert!(allowed.contains(&name.as_str()), "unexpected {name}: {out}");
            let points = ["HOME", "TMPDIR", "TEMP", "TMP", "USERPROFILE", "APPDATA"];
            if points.contains(&name.as_str()) || name == "LOCALAPPDATA" {
                assert!(
                    value.to_lowercase().starts_with(&folder.to_lowercase()),
                    "{line} is not in {folder}"
                );
            }
        }
        // Windows' rewritten temporary folder is there, and writable.
        let done = lab.cmd(&prepared, r#"echo x>"%TEMP%\t.txt""#).await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
    }

    const OPEN_PROCESS: &str = r"
import ctypes, os, sys
api = ctypes.WinDLL('kernel32', use_last_error=True)
api.OpenProcess.restype = ctypes.c_void_p
rights = {'query': 0x1000, 'vm_read': 0x10, 'dup_handle': 0x40, 'terminate': 0x1}
for pid in [os.getppid()] + [int(a) for a in sys.argv[1:]]:
    for name, right in rights.items():
        handle = api.OpenProcess(right, 0, pid)
        print(name, 'OPENED' if handle else 'refused %d' % ctypes.get_last_error())
own = api.OpenProcess(rights['query'], 0, os.getpid())
print('own', bool(own))
";

    fn assert_no_process_opened(done: &Executed, processes: usize) {
        let out = all_text(done);
        assert_eq!(out.matches("refused 5").count(), 4 * processes, "{out}");
        assert!(!out.contains("OPENED"), "{out}");
        // The control: the script can open a process it may open.
        assert!(out.contains("own True"), "{out}");
    }

    /// Line 5, the parent's environment: neither the launcher nor the process above it opens.
    #[tokio::test]
    async fn the_parent_process_cannot_be_opened() {
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let pid = std::process::id().to_string();
        let done = lab
            .run(&prepared, &python, &["-c", OPEN_PROCESS, &pid])
            .await;
        assert_no_process_opened(&done, 2);
    }

    fn junction(at: &Path, target: &Path) {
        let made = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// Line 6: links do not lead out, and none is applied.
    #[tokio::test]
    async fn links_are_not_followed_out_nor_applied() {
        let (_serial, lab) = lab!();
        let secrets = lab.home().join(".ssh");
        fs::create_dir_all(&secrets).unwrap();
        fs::write(secrets.join("id_canary"), "SSH-CANARY").unwrap();
        let ws = lab.project(&[("a.txt", "a")]);
        let prepared = lab.prepare(&ws);
        // Planted in the copy, as a command might.
        junction(&prepared.run.paths().workspace.join("planted"), &secrets);
        let done = lab.cmd(&prepared, r"type planted\id_canary").await;
        assert_ne!(done.outcome, Outcome::Exited(0));
        assert!(!all_text(&done).contains("CANARY"));
        let finished = prepared
            .finish(&FinishOptions {
                apply: true,
                ..FinishOptions::default()
            })
            .unwrap();
        assert!(
            finished
                .extraction
                .refused
                .iter()
                .any(|r| r.path == "planted" && r.reason == RefusalReason::Link),
            "{:?}",
            finished.extraction.refused
        );
        assert!(fs::symlink_metadata(ws.join("planted")).is_err());
        // Removing the run's folder removed the link, not what it led to.
        assert_eq!(
            fs::read_to_string(secrets.join("id_canary")).unwrap(),
            "SSH-CANARY"
        );
    }

    /// Line 6, across commands: a command can neither move nor remove the run's own folders, nor
    /// the lock that keeps the sweep away.
    #[tokio::test]
    async fn a_command_cannot_swap_the_runs_folders_for_the_next_one() {
        let (_serial, lab) = lab!();
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let paths = prepared.run.paths();
        let lock = paths.folder.with_extension("lock");
        for folder in [&paths.workspace, &paths.home, &paths.tmp] {
            let at = folder.display();
            lab.cmd(
                &prepared,
                &format!(
                    r#"cd /d "{}" & move "{at}" "{at}-away" & rmdir "{at}""#,
                    paths.folder.display()
                ),
            )
            .await;
            assert!(
                fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()),
                "{at} was replaced"
            );
        }
        lab.cmd(
            &prepared,
            &format!(r#"del /f /q "{0}" & move "{0}" "{0}-away""#, lock.display()),
        )
        .await;
        assert!(lock.is_file(), "the run's lock was removed");
        let done = lab.cmd(&prepared, "echo still here").await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
    }

    fn is_running(pid: &str) -> bool {
        let listed = Command::new("tasklist")
            .args(["/NH", "/FI", &format!("PID eq {pid}")])
            .output()
            .unwrap();
        String::from_utf8_lossy(&listed.stdout).contains("python")
    }

    /// Line 7: the timeout takes the whole tree.
    #[tokio::test]
    async fn a_grandchild_is_gone_after_the_timeout() {
        const SLEEPERS: &str = r"
import subprocess, sys, time
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(3141)'])
open('pid.txt', 'w').write(str(child.pid))
time.sleep(3141)
";
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab
            .run_with(&prepared, &python, &["-c", SLEEPERS], |_, options| {
                options.timeout = Duration::from_secs(10);
            })
            .await;
        assert_eq!(done.outcome, Outcome::TimedOut, "{}", all_text(&done));
        let pid = fs::read_to_string(prepared.run.paths().workspace.join("pid.txt"))
            .expect("the grandchild started");
        for _ in 0..50 {
            if !is_running(&pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the grandchild {pid} outlived the timeout");
    }

    /// Line 7: the disk cap, the process cap and the memory cap each stop the command.
    #[tokio::test]
    async fn the_caps_stop_a_disk_flood_a_fork_bomb_and_a_memory_hog() {
        const FLOOD: &str = r"
import os, time
for i in range(200):
    with open(os.path.join(os.environ['TMPDIR'], 'f%d' % i), 'wb') as f:
        f.write(bytes(3 << 20))
time.sleep(30)
";
        const BOMB: &str = r"
import subprocess, sys, time
kids = [subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(20)']) for _ in range(64)]
time.sleep(20)
";
        const HOG: &str = r"
import time
try:
    x = b'x' * (900 << 20)
except MemoryError:
    pass
time.sleep(10)
";
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let before = folder_size(&prepared.run.paths().folder).bytes;
        let done = lab
            .run_with(&prepared, &python, &["-c", FLOOD], |_, options| {
                options.disk_total_bytes = Some(before + 12 * MIB);
                options.disk_poll = Duration::from_millis(200);
            })
            .await;
        assert!(
            matches!(done.outcome, Outcome::DiskLimit(_)),
            "{:?}",
            done.outcome
        );
        let done = lab
            .run_with(&prepared, &python, &["-c", BOMB], |_, options| {
                options.caps.processes = Some(16);
            })
            .await;
        assert!(
            matches!(
                done.outcome,
                Outcome::Limited {
                    limit: "processes",
                    ..
                }
            ),
            "{:?}",
            done.outcome
        );
        let done = lab
            .run_with(&prepared, &python, &["-c", HOG], |_, options| {
                options.caps.memory_bytes = Some(256 * MIB);
            })
            .await;
        assert!(
            matches!(
                done.outcome,
                Outcome::Limited {
                    limit: "memory",
                    ..
                }
            ),
            "{:?}",
            done.outcome
        );
    }

    /// Line 8: the run folder is gone after a normal end, a timeout and a vanished client, and a
    /// stale folder is swept.
    #[tokio::test]
    async fn the_run_folder_is_discarded() {
        let (_serial, lab) = lab!();
        let ws = lab.project(&[("a", "a")]);
        let prepared = lab.prepare(&ws);
        let folder = prepared.run.paths().folder.clone();
        lab.cmd(&prepared, "echo hi>out.txt & attrib +r out.txt")
            .await;
        prepared.finish(&FinishOptions::default()).unwrap();
        assert!(!folder.exists());

        let prepared = lab.prepare(&ws);
        let folder = prepared.run.paths().folder.clone();
        let done = lab
            .run_with(
                &prepared,
                "cmd",
                &["/D", "/C", "for /l %i in (0,0,1) do @rem"],
                |_, options| options.timeout = Duration::from_secs(2),
            )
            .await;
        assert_eq!(done.outcome, Outcome::TimedOut);
        prepared.finish(&FinishOptions::default()).unwrap();
        assert!(!folder.exists());

        let prepared = lab.prepare(&ws);
        let folder = prepared.run.paths().folder.clone();
        drop(prepared);
        assert!(!folder.exists());

        let stale = lab.root.path().join("0123456789abcdef0123456789abcdef");
        fs::create_dir_all(stale.join("workspace").join("inner")).unwrap();
        fs::File::create(stale.with_extension("lock")).unwrap();
        let swept = sweep(&lab.root).unwrap();
        assert!(swept.removed.contains(&stale));
        assert!(!stale.exists());
    }

    /// Line 9: what apply refuses, the NTFS spellings of `.git` among them, and a host file changed
    /// during the run. (`core.rs` holds the other spellings and the host parent's real path.)
    #[tokio::test]
    async fn apply_refuses_hooks_settings_aliases_and_conflicts() {
        let (_serial, lab) = lab!();
        let ws = lab.project(&[("shared.txt", "start")]);
        let prepared = lab.prepare(&ws);
        let done = lab
            .cmd(
                &prepared,
                r"mkdir .git\hooks .claude GIT~1\hooks & echo x>.git\hooks\post-checkout & echo x>GIT~1\hooks\x & echo {}>.claude\settings.json & echo ok>ok.txt & echo hidden>ok.txt:stream & echo sandbox>shared.txt",
            )
            .await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
        fs::write(ws.join("shared.txt"), "host edit").unwrap();
        let finished = prepared
            .finish(&FinishOptions {
                apply: true,
                ..FinishOptions::default()
            })
            .unwrap();
        let refused = &finished.extraction.refused;
        for (path, reason) in [
            (".git/hooks/post-checkout", RefusalReason::GitInternal),
            (".claude/settings.json", RefusalReason::FloorPath),
        ] {
            assert!(
                refused.iter().any(|r| r.path == path && r.reason == reason),
                "{path}: {refused:?}"
            );
        }
        // `GIT~1` may be the short name Windows gave `.git`; then its file is there, refused too.
        for name in [".git", ".claude", "GIT~1"] {
            assert!(!ws.join(name).exists(), "{name} was applied");
        }
        assert_eq!(fs::read_to_string(ws.join("ok.txt")).unwrap().trim(), "ok");
        assert!(
            fs::read(ws.join("ok.txt:stream")).is_err(),
            "a stream was applied"
        );
        assert_eq!(
            fs::read_to_string(ws.join("shared.txt")).unwrap(),
            "host edit"
        );
        let applied = finished.applied.unwrap();
        assert!(applied.conflicts.iter().any(|c| c.path == "shared.txt"));
        assert!(
            finished
                .extraction
                .changes
                .iter()
                .any(|c| c.path == "ok.txt" && c.status == ChangeStatus::Added)
        );
    }

    /// The run's own SID, which no other run's commands carry: a capability in the shared container,
    /// or, where that does not start and the probe says so, the package SID of the run's own profile.
    fn own_sid_of(lab: &Lab, run: &Run) -> String {
        let name = format!("Imperium.Sandbox.{}", run.id());
        let sid = match lab.backend.probe() {
            Probe::Available { version: None, .. } => appcontainer::capability_sid(&name),
            Probe::Available {
                version: Some(version),
                ..
            } if version == "(one profile per run)" => appcontainer::profile_sid(&name),
            probe => panic!("an unexpected probe: {probe:?}"),
        };
        sid.and_then(|sid| sid.to_text()).unwrap()
    }

    const IDENTITY: &str = r"
import ctypes
api = ctypes.WinDLL('advapi32')
token, value, size = ctypes.c_void_p(), ctypes.c_ulong(), ctypes.c_ulong()
api.OpenProcessToken(ctypes.c_void_p(-1), 8, ctypes.byref(token))
api.GetTokenInformation(token, 29, ctypes.byref(value), 4, ctypes.byref(size))
print('container', value.value)
label = (ctypes.c_byte * 64)()
api.GetTokenInformation(token, 25, label, 64, ctypes.byref(size))
sid = ctypes.cast(label, ctypes.POINTER(ctypes.c_void_p))[0]
api.GetSidSubAuthority.restype = ctypes.POINTER(ctypes.c_ulong)
print('integrity', hex(api.GetSidSubAuthority(ctypes.c_void_p(sid), 0)[0]))
";

    /// Line 10: the run folder's access list is exactly the system, the user and the run's
    /// own SID, its label Low, and what is in it inherits both; the command runs at Low
    /// integrity in a container.
    #[tokio::test]
    async fn the_run_folder_is_the_runs_alone() {
        let (_serial, lab) = lab!();
        let prepared = lab.prepare(&lab.project(&[("sub/a.txt", "a")]));
        let user = current_user_sid().unwrap();
        let own = own_sid_of(&lab, &prepared.run);
        let folder = &prepared.run.paths().folder;
        let inside = [
            prepared.run.paths().workspace.clone(),
            prepared.run.paths().workspace.join("sub").join("a.txt"),
        ];
        for path in std::iter::once(folder).chain(&inside) {
            let access = labels::access_of(path).unwrap();
            let entries: Vec<Vec<&str>> = access
                .split('(')
                .skip(1)
                .map(|entry| entry.trim_end_matches(')').split(';').collect())
                .collect();
            let [system, person, run] = entries.as_slice() else {
                panic!("{path:?}: three entries expected: {access}");
            };
            assert!(entries.iter().all(|entry| entry[0] == "A"), "{access}");
            assert_eq!((system[2], system[5]), ("FA", "SY"), "{access}");
            assert_eq!(person[2], "FA", "{access}");
            assert!(
                person[5] == user || (user.ends_with("-500") && person[5] == ADMINISTRATOR),
                "{access}"
            );
            assert_eq!((run[2], run[5]), ("0x1301bf", own.as_str()), "{access}");
            let label = labels::label_of(path).unwrap();
            assert!(label.contains("NW;;;LW)"), "{path:?}: {label}");
        }
        let access = labels::access_of(folder).unwrap();
        assert!(appcontainer::is_protected(&access), "{access}");
        assert!(
            labels::label_of(folder)
                .unwrap()
                .contains("(ML;OICI;NW;;;LW)")
        );

        let python = python!(lab);
        let done = lab.run(&prepared, &python, &["-c", IDENTITY]).await;
        let out = all_text(&done);
        assert!(out.contains("container 1"), "{out}");
        assert!(out.contains("integrity 0x1000"), "{out}");
    }

    /// Line 10: of two runs at once, neither opens the other's folder or processes.
    #[tokio::test]
    async fn two_concurrent_runs_cannot_open_each_other() {
        const WAIT: &str = r"
import os, time
open('pid.txt', 'w').write(str(os.getpid()))
while not os.path.exists('stop'):
    time.sleep(0.1)
";
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let ws = lab.project(&[("a", "a")]);
        let (one, two) = (lab.prepare(&ws), lab.prepare(&ws));
        fs::write(two.run.paths().workspace.join("theirs"), "OTHER-RUN-CANARY").unwrap();
        let waits = ["-c", WAIT];
        let waiting = lab.run(&two, &python, &waits);
        let probing = async {
            let started = two.run.paths().workspace.join("pid.txt");
            let mut pid = String::new();
            for _ in 0..300 {
                pid = fs::read_to_string(&started).unwrap_or_default();
                if !pid.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let theirs = two.run.paths().folder.display();
            let script = format!(
                r#"type "{theirs}\workspace\theirs" & dir "{theirs}" & (echo x>"{theirs}\workspace\planted") & exit 0"#
            );
            let files = lab.cmd(&one, &script).await;
            let processes = lab.run(&one, &python, &["-c", OPEN_PROCESS, &pid]).await;
            fs::write(two.run.paths().workspace.join("stop"), b"").unwrap();
            (pid, files, processes)
        };
        let (waited, (pid, files, processes)) = tokio::join!(waiting, probing);
        assert!(!pid.is_empty(), "the other run never started");
        assert_eq!(waited.outcome, Outcome::Exited(0), "{}", all_text(&waited));
        let out = all_text(&files);
        assert!(!out.contains("CANARY") && !out.contains("pid.txt"), "{out}");
        assert!(!two.run.paths().workspace.join("planted").exists());
        assert_no_process_opened(&processes, 2);
    }

    /// The fallback, a profile per run: it confines the same way, and a stale run's profile goes
    /// with its folder.
    #[tokio::test]
    async fn a_stale_runs_own_profile_is_gone_after_the_sweep() {
        let (_serial, lab) = lab!();
        lab.root.use_own_profiles(true);
        let probe = lab.backend.probe();
        assert!(probe.is_available(), "{probe:?}");
        let other = Run::create(&lab.root).unwrap();
        let theirs = other.paths().workspace.join("theirs");
        fs::write(&theirs, "OTHER-RUN-CANARY").unwrap();
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let done = lab
            .cmd(
                &prepared,
                &format!(
                    r#"echo in-the-run>out.txt & type out.txt & type "{}""#,
                    theirs.display()
                ),
            )
            .await;
        let out = all_text(&done);
        assert!(out.contains("in-the-run"), "{out}");
        assert!(!out.contains("CANARY"), "{out}");

        let has_profile = |id: &str| {
            appcontainer::profile_sid(&format!("Imperium.Sandbox.{id}"))
                .and_then(|sid| appcontainer::profile_folder(&sid))
                .is_ok_and(|folder| folder.exists())
        };
        // A run that ends takes its profile with it.
        let id = other.id().to_owned();
        assert!(has_profile(&id));
        other.discard().unwrap();
        assert!(!has_profile(&id), "a discarded run left its profile");

        // The command tries to keep the sweep away: a marker of its own, and a read-only lock.
        let done = lab
            .cmd(
                &prepared,
                r"echo x>..\keep & echo x>..\lock & attrib +r ..\lock",
            )
            .await;
        let planted = prepared.run.paths().folder.join("keep");
        assert!(planted.is_file(), "{}", all_text(&done));

        // A crash: the folder and the profile stay, and nobody holds the lock.
        let id = prepared.run.id().to_owned();
        let folder = prepared.run.keep().unwrap();
        fs::remove_file(folder.with_extension("keep")).unwrap();
        assert!(has_profile(&id));
        let swept = sweep(&lab.root).unwrap();
        assert!(swept.removed.contains(&folder), "{swept:?}");
        assert!(!has_profile(&id), "the sweep left the profile");
        assert!(!folder.with_extension("profile").exists());

        // The last command removed the whole run folder as its run was killed.
        let run = Run::create(&lab.root).unwrap();
        let id = run.id().to_owned();
        let folder = run.keep().unwrap();
        fs::remove_file(folder.with_extension("keep")).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert!(has_profile(&id));
        sweep(&lab.root).unwrap();
        assert!(!has_profile(&id), "a run without a folder left its profile");
        assert!(!folder.with_extension("profile").exists());
    }

    /// Puts a reparse tag of no known owner on its own `lock`, on the run's and on the run folder. That
    /// takes only the right to write attributes, also while another process holds the file locked.
    const TAG_THE_LOCKS: &str = r"
import ctypes, struct, sys
from ctypes import wintypes
kernel = ctypes.WinDLL('kernel32')
kernel.CreateFileW.restype = wintypes.HANDLE
def tag(path, value):
    file = kernel.CreateFileW(path, 0x100, 7, None, 3, 0x02200000, None)
    if file == wintypes.HANDLE(-1).value:
        return 'closed'
    file, data = wintypes.HANDLE(file), struct.pack('<IHH16s4s', value, 4, 0, b'7' * 16, b'abcd')
    size = ctypes.byref(wintypes.DWORD())
    done = kernel.DeviceIoControl(file, 0x900A4, data, len(data), None, 0, size, None)
    kernel.CloseHandle(file)
    return 'tagged' if done else 'refused'
open('../lock', 'w').close()
print('own=' + tag('../lock', 0x1234), 'run=' + tag(sys.argv[1], 0x1234), 'folder=' + tag('..', 0x10001234))
";

    /// Line 8: a command cannot make its live run look stale, nor a crashed one look unreadable.
    #[tokio::test]
    async fn a_command_cannot_tag_the_runs_lock() {
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let folder = prepared.run.paths().folder.clone();
        let lock = folder.with_extension("lock");
        let at = lock.display().to_string();
        let done = lab
            .run(&prepared, &python, &["-c", TAG_THE_LOCKS, &at])
            .await;
        let out = all_text(&done);
        // Windows may refuse the container the other two; the sweep must not care either way.
        println!("MEASURE reparse tags: {out}");
        assert!(out.contains("run=closed"), "{out}");

        let swept = sweep(&lab.root).unwrap();
        assert!(!swept.removed.contains(&folder), "{swept:?}");
        assert_eq!(swept.locked, 1);
        assert!(folder.is_dir());

        prepared.run.keep().unwrap();
        fs::remove_file(folder.with_extension("keep")).unwrap();
        let swept = sweep(&lab.root).unwrap();
        assert!(swept.removed.contains(&folder), "{swept:?}");
        assert!(fs::symlink_metadata(&folder).is_err());
        assert!(!lock.exists());
    }

    const CLOSE_A_FOLDER: &str = r"
import ctypes, os, sys
api, kernel = ctypes.WinDLL('advapi32'), ctypes.WinDLL('kernel32')
class Attributes(ctypes.Structure):
    _fields_ = [('size', ctypes.c_ulong), ('descriptor', ctypes.c_void_p), ('inherit', ctypes.c_int)]
def descriptor(text):
    made = ctypes.c_void_p()
    assert api.ConvertStringSecurityDescriptorToSecurityDescriptorW(text, 1, ctypes.byref(made), None)
    return made
mine = Attributes(ctypes.sizeof(Attributes), descriptor(sys.argv[1]), 0)
assert kernel.CreateDirectoryW('shut', ctypes.byref(mine))
open(os.path.join('shut', 'f'), 'w').write('x')
assert api.SetFileSecurityW('shut', ctypes.c_ulong(0x80000004), descriptor('D:P(A;OICI;FA;;;SY)'))
";

    /// Line 8, with a folder the command made and closed to the user: the run folder goes when the run
    /// ends, and with the sweep after a crash.
    #[tokio::test]
    async fn a_folder_the_command_closed_does_not_keep_the_run_folder() {
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let ws = lab.project(&[("a", "a")]);
        for crashed in [false, true] {
            let prepared = lab.prepare(&ws);
            let access = format!(
                "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;{})",
                current_user_sid().unwrap(),
                own_sid_of(&lab, &prepared.run)
            );
            let done = lab
                .run(&prepared, &python, &["-c", CLOSE_A_FOLDER, &access])
                .await;
            assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
            let folder = prepared.run.paths().folder.clone();
            closed::assert_only_system(&prepared.run.paths().workspace.join("shut"));
            if crashed {
                prepared.run.keep().unwrap();
                fs::remove_file(folder.with_extension("keep")).unwrap();
                let swept = sweep(&lab.root).unwrap();
                assert!(swept.removed.contains(&folder), "{swept:?}");
            } else {
                prepared.run.discard().unwrap();
            }
            assert!(!folder.exists());
        }
    }

    /// Whoever changed it, a run folder open to anything else starts nothing.
    #[tokio::test]
    async fn a_run_folder_opened_to_others_starts_nothing() {
        let (_serial, lab) = lab!();
        let run = Run::create(&lab.root).unwrap();
        let spec = SandboxSpec::new(run.paths().clone(), "cmd".into(), vec!["/C".into()]);
        assert!(lab.backend.command(&spec).is_ok());
        let everyone = appcontainer::Sid::parse(appcontainer::ALL_APPLICATION_PACKAGES).unwrap();
        appcontainer::add_read_execute(&run.paths().folder, true, &everyone).unwrap();
        assert!(matches!(
            lab.backend.command(&spec),
            Err(SandboxError::Invalid(_))
        ));
    }

    /// A read grant is only for a folder already open to the sandbox; the refusal says how.
    #[tokio::test]
    async fn a_read_grant_the_container_cannot_read_is_refused() {
        let (_serial, lab) = lab!();
        let grant = lab.home().join("tool");
        fs::create_dir_all(&grant).unwrap();
        fs::write(grant.join("version.txt"), "GRANTED").unwrap();
        let prepared = lab.prepare(&lab.project(&[("a", "a")]));
        let mut spec = SandboxSpec::new(
            prepared.run.paths().clone(),
            "cmd".into(),
            vec!["/C".into()],
        );
        spec.read_grants = vec![grant.clone()];
        let refused = lab.backend.command(&spec).unwrap_err();
        assert!(refused.to_string().contains("icacls"), "{refused}");

        allow_read(&lab.host, &grant).unwrap();
        let version = grant.join("version.txt");
        let done = lab
            .run_with(
                &prepared,
                "cmd",
                &[
                    "/D",
                    "/C",
                    &format!(
                        r#"type "{0}" & (echo hacked>"{0}") & exit 0"#,
                        version.display()
                    ),
                ],
                |spec, _| spec.read_grants = vec![grant.clone()],
            )
            .await;
        assert!(
            done.stdout_text().contains("GRANTED"),
            "{}",
            all_text(&done)
        );
        assert_eq!(fs::read_to_string(&version).unwrap(), "GRANTED");
    }

    /// The tool chain runs: Python with a child process and its unit tests. Git's result is only
    /// recorded, since which of its helpers start in a container is Git's affair.
    #[tokio::test]
    async fn python_runs_with_children_and_its_unit_tests() {
        let (_serial, lab) = lab!();
        let python = python!(lab);
        let prepared = lab.prepare(&lab.project(&[(
            "test_sample.py",
            "import unittest\nclass T(unittest.TestCase):\n    def test_one(self):\n        self.assertEqual(1, 1)\n",
        )]));
        let done = lab
            .run(
                &prepared,
                &python,
                &[
                    "-c",
                    "import subprocess; print(subprocess.check_output(['cmd', '/c', 'echo child']).decode())",
                ],
            )
            .await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
        assert!(done.stdout_text().contains("child"), "{}", all_text(&done));
        let done = lab.run(&prepared, &python, &["-m", "unittest", "-q"]).await;
        assert_eq!(done.outcome, Outcome::Exited(0), "{}", all_text(&done));
        let programs = std::env::var("ProgramFiles").unwrap();
        let git = lab
            .cmd(
                &prepared,
                &format!(r#""{programs}\Git\cmd\git.exe" init -q repo"#),
            )
            .await;
        println!("MEASURE git init: {:?} {}", git.outcome, all_text(&git));
    }
}
