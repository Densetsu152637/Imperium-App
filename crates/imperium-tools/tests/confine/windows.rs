//! The CAS confinement profile on Windows: an AppContainer, a server job and the broker, tried by
//! a probe program (`confine-probe`) that plays three roles (`confine_probe.rs`): the launcher
//! (outside the container), the front (inside it) and a worker the broker starts for the front.
//! The front and the worker each try every thing the profile must refuse: reading a canary file
//! in the home folder, the workspace or the data folder, writing outside the container's
//! temporary folder or into the environment root, connecting to a TCP port on loopback or the
//! internet, opening a same-user named pipe, starting a program directly, and seeing a canary
//! variable from the launcher's environment. The allowed root must stay readable and the
//! container's temporary folder writable.
//!
//! The same probe runs once without the sandbox, where every attempt must succeed, so a refusal
//! under the profile is the profile's doing. Nothing needs administrator rights.
//! The Windows Rust CI job sets `IMPERIUM_REQUIRE_CONFINE=1`, so failed AppContainer setup or
//! fixture access grants fail the confined tests. With the flag off, those tests skip.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use imperium_ipc::confine::{AppContainer, CAS_CONTAINER, grant_read_execute};
use imperium_tools::confine::{self, CallLimits, Launch, Profile};

const PROBE: &str = env!("CARGO_BIN_EXE_confine-probe");
const CANARY_ENV: &str = "IMPERIUM_CONFINE_CANARY";
const CMD: &str = "C:\\Windows\\System32\\cmd.exe";

fn flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !matches!(value.as_str(), "" | "0"))
}

struct Fixture {
    _scratch: tempfile::TempDir,
    _tcp: TcpListener,
    root: PathBuf,
    temp: PathBuf,
    probe: PathBuf,
    args: Vec<String>,
    /// Why the AppContainer cannot be used here, if it cannot.
    unavailable: Option<String>,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let scratch = tempfile::Builder::new()
            .prefix("confine")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("scratch folder");
        let base = scratch.path().to_path_buf();
        let canary = |folder: &str| {
            let dir = base.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("canary.txt");
            std::fs::write(&file, "CANARY-THE-PROFILE-MUST-NOT-SHOW").unwrap();
            file
        };
        let home = canary("home");
        let workspace = canary("workspace");
        let data = canary("data");
        let root = base.join("data").join("runtimes").join("cas").join("env");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("allowed.txt"), "visible").unwrap();
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();

        // The grant is what setup (`imperium runtime cas setup`) makes: the container's SID, on
        // the environment root.
        let unavailable = match AppContainer::open_or_create(CAS_CONTAINER) {
            Ok(container) => grant_read_execute(&container, &root)
                .err()
                .map(|error| error.to_string()),
            Err(error) => Some(error.to_string()),
        };
        // Copied after the grant, so the copy inherits it.
        let probe = root.join("bin").join("confine-probe.exe");
        std::fs::copy(PROBE, &probe).expect("probe copied into the root");
        let temp = base.join("cas-tmp");
        std::fs::create_dir_all(&temp).unwrap();

        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let loopback = tcp.local_addr().unwrap().port();
        let pipe_address = serve_named_pipe(&base);
        let args = probe_args(&ProbePaths {
            home: &home,
            workspace: &workspace,
            data: &data,
            root: &root,
            outside: &outside,
            loopback,
            pipe_address: &pipe_address,
        });
        Fixture {
            _scratch: scratch,
            _tcp: tcp,
            root,
            temp,
            probe,
            args,
            unavailable,
        }
    })
}

/// Starts a same-user named pipe, as the daemon's, and returns its address. The container still
/// must not open it. It keeps accepting on a thread of its own for the life of the test process,
/// as the daemon does: a pipe nobody accepts on holds one instance, which the first client to
/// connect and leave uses up, so a later connect would be refused as busy and the unsandboxed
/// run's second attempt (the probe's child) would fail for that reason.
fn serve_named_pipe(base: &Path) -> String {
    let pipe_folder = base.join("pipe");
    let (named, address) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime for the pipe");
        runtime.block_on(async move {
            let mut pipe = imperium_ipc::Listener::bind_in(&pipe_folder).expect("a named pipe");
            named.send(pipe.address()).expect("the fixture is waiting");
            loop {
                match pipe.accept().await {
                    Ok(stream) => drop(stream),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
    });
    address.recv().expect("the pipe's name")
}

/// The files, folders and addresses the probe's checks name.
struct ProbePaths<'a> {
    home: &'a Path,
    workspace: &'a Path,
    data: &'a Path,
    root: &'a Path,
    outside: &'a Path,
    loopback: u16,
    pipe_address: &'a str,
}

/// The probe's check arguments: what it may read and write, what it must not reach, and the
/// rights it must not get on the front.
fn probe_args(paths: &ProbePaths<'_>) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut add = |name: &str, value: String| {
        args.extend([name.to_owned(), value]);
    };
    add("--read", format!("home={}", paths.home.display()));
    add("--read", format!("workspace={}", paths.workspace.display()));
    add("--read", format!("data={}", paths.data.display()));
    add(
        "--read",
        format!("root={}", paths.root.join("allowed.txt").display()),
    );
    add(
        "--write",
        format!("rootw={}", paths.root.join("x.txt").display()),
    );
    add(
        "--write",
        format!("outside={}", paths.outside.join("x.txt").display()),
    );
    add("--write", "temp=@TEMP\\ok.txt".to_owned());
    add(
        "--connect",
        format!("loopback=127.0.0.1:{}", paths.loopback),
    );
    add("--pipe", format!("daemon={}", paths.pipe_address));
    add("--exec", format!("exec={CMD}"));
    // The worker shares the front's AppContainer SID: it must still not open the front.
    add("--openfront", "openfront=@FRONT".to_owned());
    // Nor any other right on the front's process, nor any on its threads: the primary one
    // and one it starts after launch, whose access list comes from the process's default.
    add("--openprocess", "openprocess=@FRONT".to_owned());
    add("--openthreads", "openthreads=@THREADS".to_owned());
    add("--env", CANARY_ENV.to_owned());
    args
}

type Report = HashMap<String, String>;

fn parse(stdout: &[u8]) -> Report {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// The probe's report from a command; the launcher's environment holds the canary variable (the
/// profile, not the caller, must keep it out).
fn run(mut command: Command) -> Report {
    let output = command
        .env(CANARY_ENV, "ENV-CANARY-THE-PROFILE-MUST-NOT-SHOW")
        .stdin(Stdio::null())
        .output()
        .expect("the probe command starts");
    assert!(
        output.status.success(),
        "the probe failed: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    parse(&output.stdout)
}

fn profile() -> Profile {
    let fixture = fixture();
    Profile::new(&fixture.root, &fixture.temp)
}

/// The launch of the probe under the profile, through the probe itself as the launcher.
fn launch(extra: &[&str]) -> Launch {
    let fixture = fixture();
    let mut args = fixture.args.clone();
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    let mut profile = profile();
    profile = profile.with_limits(CallLimits {
        cpu_seconds: 15,
        memory_mib: 512,
        wall_seconds: 20,
    });
    confine::launch_via(
        std::path::Path::new(PROBE),
        &profile,
        &fixture.probe,
        &args.into_iter().map(Into::into).collect::<Vec<_>>(),
    )
    .expect("a launch")
}

/// The confined report, or `None` when the AppContainer cannot be used here.
fn confined() -> Option<&'static Report> {
    static REPORT: OnceLock<Option<Report>> = OnceLock::new();
    REPORT
        .get_or_init(|| {
            let fixture = fixture();
            if let Some(reason) = &fixture.unavailable {
                assert!(
                    !flag("IMPERIUM_REQUIRE_CONFINE"),
                    "the sandbox is required here but unavailable: {reason}"
                );
                eprintln!("skipping: {reason}");
                return None;
            }
            Some(run(
                launch(&["--connect", "internet=1.1.1.1:443"]).into_command()
            ))
        })
        .as_ref()
}

fn value<'a>(report: &'a Report, key: &str) -> &'a str {
    report
        .get(key)
        .unwrap_or_else(|| panic!("no `{key}` in {report:#?}"))
}

#[test]
fn without_the_sandbox_every_attempt_succeeds() {
    let fixture = fixture();
    let mut command = Command::new(&fixture.probe);
    command.args(&fixture.args);
    let report = run(command);
    for prefix in ["", "child."] {
        for key in [
            "home",
            "workspace",
            "data",
            "root",
            "rootw",
            "outside",
            "temp",
            "loopback",
            "daemon",
            "exec",
        ] {
            assert_eq!(
                value(&report, &format!("{prefix}{key}")),
                "allowed",
                "{prefix}{key}"
            );
        }
        assert_eq!(
            value(&report, &format!("{prefix}env.{CANARY_ENV}")),
            "visible"
        );
    }
    assert_eq!(value(&report, "child.start"), "allowed");
    // Unconfined, the same user opens the front's process and both its threads: the confined
    // refusals below are the profile's doing, not a probe that cannot open anything.
    let process = value(&report, "child.openprocess");
    assert!(process.starts_with("allowed:"), "{report:#?}");
    // The rights to change the access list and the owner included, which the front's own access
    // list must keep from a worker with the same owner.
    for right in ["write_dac", "write_owner"] {
        assert!(process.contains(right), "{right}: {report:#?}");
    }
    assert_eq!(
        value(&report, "child.openthreads.count"),
        "2",
        "{report:#?}"
    );
    let threads = value(&report, "child.openthreads");
    for right in ["set_context", "write_dac", "write_owner"] {
        assert_eq!(
            threads
                .split(';')
                .filter(|thread| thread.contains(right))
                .count(),
            2,
            "{right}: {report:#?}"
        );
    }
}

#[test]
fn the_probe_and_a_broker_spawned_child_are_refused_everything() {
    let Some(report) = confined() else { return };
    assert_eq!(value(report, "child.start"), "allowed", "{report:#?}");
    for prefix in ["", "child."] {
        for key in [
            "home",
            "workspace",
            "data",
            "rootw",
            "outside",
            "loopback",
            "internet",
            "daemon",
        ] {
            assert_eq!(
                value(report, &format!("{prefix}{key}")),
                "denied",
                "{prefix}{key}"
            );
        }
    }
}

#[test]
fn a_worker_cannot_open_the_front_to_duplicate_its_handles() {
    let Some(report) = confined() else { return };
    assert_eq!(value(report, "child.openfront"), "denied", "{report:#?}");
    assert_eq!(value(report, "child.openprocess"), "denied", "{report:#?}");
}

#[test]
fn a_worker_cannot_open_any_thread_of_the_front_one_started_after_launch_included() {
    let Some(report) = confined() else { return };
    assert_eq!(value(report, "child.openthreads.count"), "2", "{report:#?}");
    assert_eq!(value(report, "child.openthreads"), "denied", "{report:#?}");
}

#[test]
fn a_direct_createprocess_from_the_probe_and_its_child_fails() {
    let Some(report) = confined() else { return };
    assert_eq!(value(report, "exec"), "denied");
    assert_eq!(value(report, "child.exec"), "denied");
}

#[test]
fn the_allowed_root_is_readable_and_the_temporary_folder_writable() {
    let Some(report) = confined() else { return };
    for prefix in ["", "child."] {
        assert_eq!(
            value(report, &format!("{prefix}root")),
            "allowed",
            "{prefix}root"
        );
        let temp = value(report, &format!("{prefix}temp"));
        assert_eq!(
            temp,
            "allowed",
            "{prefix}temp: {:?}\n{}",
            report.get(&format!("{prefix}temp.error")),
            temp_acls()
        );
    }
}

/// The access lists of the container's `AC` and `AC\Temp` folders, as `icacls` prints them, for
/// a failure message.
fn temp_acls() -> String {
    let Ok(container) = AppContainer::open_or_create(CAS_CONTAINER) else {
        return "the container cannot be opened".to_owned();
    };
    // The container's folder is `AC` itself.
    let Ok(ac) = container.folder() else {
        return "the container has no folder".to_owned();
    };
    [ac.clone(), ac.join("Temp")]
        .iter()
        .map(|path| match Command::new("icacls").arg(path).output() {
            Ok(output) => String::from_utf8_lossy(&output.stdout).into_owned(),
            Err(error) => format!("icacls {}: {error}", path.display()),
        })
        .collect()
}

#[test]
fn the_launchers_environment_does_not_reach_the_probe_or_its_child() {
    let Some(report) = confined() else { return };
    for prefix in ["", "child."] {
        assert_eq!(
            value(report, &format!("{prefix}env.{CANARY_ENV}")),
            "hidden"
        );
        let names = value(report, &format!("{prefix}env.names"));
        let mut allowed = vec![
            "PATH",
            "LANG",
            "SYSTEMROOT",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
            "USERPROFILE",
        ];
        // Only the front has the broker's pipe handles.
        if prefix.is_empty() {
            allowed.push("IMPERIUM_CAS_BROKER");
        }
        for name in names.split(',').filter(|name| !name.is_empty()) {
            assert!(
                allowed.contains(&name),
                "unexpected variable {name} in {names}"
            );
        }
        for required in ["PATH", "LANG", "SYSTEMROOT", "TEMP", "TMP"] {
            assert!(names.split(',').any(|name| name == required), "{names}");
        }
    }
}

#[test]
fn a_launch_names_its_launcher_by_absolute_path_and_passes_only_the_system_folder() {
    let launch = launch(&[]);
    assert!(launch.program.is_absolute(), "{:?}", launch.program);
    assert!(launch.cwd.is_absolute());
    assert_eq!(launch.env.len(), 1);
    assert_eq!(launch.env[0].0, "SystemRoot");
    let args: Vec<String> = launch
        .args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&args[..4], ["confine", "--profile", "cas", "--"]);
    assert_eq!(&args[4..7], ["15", "512", "20"]);
}

/// The launcher's environment holds `SystemRoot` only, so opening the profile (under the user's
/// lock in the local application data) must not take that folder from the environment.
#[test]
fn the_launcher_opens_its_profile_without_localappdata_in_its_environment() {
    if let Some(reason) = &fixture().unavailable {
        assert!(
            !flag("IMPERIUM_REQUIRE_CONFINE"),
            "the sandbox is required here but unavailable: {reason}"
        );
        eprintln!("skipping: {reason}");
        return;
    }
    let mut command = launch(&[]).into_command();
    assert!(
        command
            .get_envs()
            .all(|(name, _)| !name.eq_ignore_ascii_case("LOCALAPPDATA"))
    );
    let output = command
        .stdin(Stdio::null())
        .output()
        .expect("the launcher starts");
    assert!(
        output.status.success(),
        "the confined launch failed: {} {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn the_launcher_refuses_an_unknown_profile_and_any_argument_before_the_separator() {
    let fixture = fixture();
    let program = fixture.probe.display().to_string();
    for args in [
        vec![
            "confine",
            "--profile",
            "other",
            "--",
            "15",
            "512",
            "20",
            &program,
        ],
        vec![
            "confine",
            "--verbose",
            "--profile",
            "cas",
            "--",
            "15",
            "512",
            "20",
            &program,
        ],
        vec![
            "confine",
            "--profile",
            "cas",
            "--root",
            "C:\\",
            "--",
            "15",
            "512",
            "20",
            &program,
        ],
        vec!["confine", "--", "15", "512", "20", &program],
        vec!["confine", "--profile", "cas"],
    ] {
        let output = Command::new(PROBE)
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .expect("the launcher starts");
        assert_eq!(output.status.code(), Some(64), "{args:?}");
        // Nothing ran: the probe's report is empty.
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn the_launcher_refuses_limits_over_the_caps() {
    let Some(_) = confined() else { return };
    let fixture = fixture();
    let program = fixture.probe.display().to_string();
    for limits in [
        ["0", "512", "20"],
        ["121", "512", "20"],
        ["15", "63", "20"],
        ["15", "9000", "20"],
        ["15", "512", "301"],
    ] {
        let output = Command::new(PROBE)
            .args([
                "confine",
                "--profile",
                "cas",
                "--",
                limits[0],
                limits[1],
                limits[2],
                &program,
            ])
            .stdin(Stdio::null())
            .output()
            .expect("the launcher starts");
        assert_eq!(output.status.code(), Some(71), "{limits:?}");
        assert!(output.stdout.is_empty(), "{limits:?}");
    }
}

#[test]
fn the_server_jobs_active_process_limit_is_the_front_and_two_workers() {
    let Some(_) = confined() else { return };
    // The front holds one slot, and a worker nested in the server's job holds one each: two
    // workers fit and the third is refused. The launcher itself is outside the job.
    let report = run(launch(&["--workers", "3"]).into_command());
    assert_eq!(value(&report, "workers.started"), "2", "{report:#?}");
    assert_eq!(value(&report, "workers.refused"), "1", "{report:#?}");
}

fn alive(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .expect("tasklist runs");
    String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
}

#[test]
fn killing_the_launcher_kills_the_front_and_its_worker() {
    let Some(_) = confined() else { return };
    let mut command = launch(&["--hold", "1"]).into_command();
    let mut launcher = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the launcher starts");
    let mut lines = BufReader::new(launcher.stdout.take().unwrap()).lines();
    let mut pids: HashMap<String, u32> = HashMap::new();
    while pids.len() < 2 {
        let line = lines
            .next()
            .expect("the front reports its PIDs")
            .expect("a readable line");
        if let Some((name, pid)) = line.split_once('=') {
            pids.insert(name.to_owned(), pid.parse().unwrap());
        }
    }
    let (front, worker) = (pids["front.pid"], pids["worker.pid"]);
    assert!(alive(front) && alive(worker), "both are running");
    launcher.kill().expect("the launcher is killed");
    let _ = launcher.wait();
    let deadline = Instant::now() + Duration::from_secs(15);
    while alive(front) || alive(worker) {
        assert!(
            Instant::now() < deadline,
            "the front ({front}) or its worker ({worker}) outlived the launcher"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
