//! The Windows confinement and the broker (`imperium_ipc::confine`), with a real AppContainer, real
//! Job Objects and a test probe (`ipc-probe`) as the worker. Nothing here needs administrator
//! rights. The test names start with `confine_` or `broker_`, so `cargo test -p imperium-ipc
//! confine` and `cargo test -p imperium-ipc broker` pick them.

#![cfg(windows)]

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use imperium_ipc::confine::{
    AppContainer, Broker, BrokerClient, BrokerConfig, BrokerEnd, ExitEvent, FrontProcess,
    Inheritable, Job, JobLimits, RemoteWorker, SpawnSpec, WorkerLimits, grant_read_execute,
    pipe_pair, spawn_confined,
};

#[path = "confine/order.rs"]
mod order;

const PROBE: &str = env!("CARGO_BIN_EXE_ipc-probe");

/// CPU-bound tests run one at a time: a spinning probe on a loaded machine is what they time.
fn timed() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Fixture {
    _scratch: tempfile::TempDir,
    container: Arc<AppContainer>,
    probe: PathBuf,
    root: PathBuf,
    temp: PathBuf,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let scratch = tempfile::Builder::new()
            .prefix("ipc-confine")
            .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("scratch folder");
        let root = scratch.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let container = AppContainer::open_or_create("Imperium.IpcTest").expect("an AppContainer");
        grant_read_execute(&container, &root).expect("the ACL grant");
        // Copied after the grant, so the copy inherits it.
        let probe = root.join("ipc-probe.exe");
        std::fs::copy(PROBE, &probe).expect("probe copied into the root");
        let temp = container
            .temp_folder()
            .expect("the container's temporary folder");
        Fixture {
            _scratch: scratch,
            container: Arc::new(container),
            probe,
            root,
            temp,
        }
    })
}

fn limits(cpu: u32, memory: u32, wall: u32, warm_cpu: u32, warm_memory: u32) -> WorkerLimits {
    WorkerLimits {
        cpu_seconds: cpu,
        memory_mib: memory,
        wall_seconds: wall,
        warmup_cpu_seconds: warm_cpu,
        warmup_memory_mib: warm_memory,
    }
}

/// What an AppContainer launch needs: the system folder and the container's own folders.
fn minimal_env() -> Vec<(OsString, OsString)> {
    let fixture = fixture();
    let own = fixture.container.folder().unwrap();
    let local = fixture.container.local_app_data().unwrap();
    vec![
        ("SYSTEMROOT".into(), std::env::var_os("SystemRoot").unwrap()),
        ("APPDATA".into(), own.clone().into_os_string()),
        ("LOCALAPPDATA".into(), local.into_os_string()),
        ("USERPROFILE".into(), own.into_os_string()),
        ("TEMP".into(), fixture.temp.clone().into_os_string()),
        ("TMP".into(), fixture.temp.clone().into_os_string()),
    ]
}

/// A broker served on a thread, and a client of it: this test is the front.
struct Harness {
    client: BrokerClient,
    serving: Option<JoinHandle<BrokerEnd>>,
    /// The broker's own pipe ends, as the broker process sees them.
    broker_handles: [usize; 2],
    server_job: Arc<Job>,
}

impl Harness {
    fn new(limits: WorkerLimits, active: u32, warm_mib: u32) -> Harness {
        let fixture = fixture();
        let (request_read, request_write) = pipe_pair().unwrap();
        let (reply_read, reply_write) = pipe_pair().unwrap();
        let broker_handles = [
            request_read.as_raw_handle() as usize,
            reply_write.as_raw_handle() as usize,
        ];
        let server_job = Arc::new(
            Job::create(JobLimits {
                active_processes: Some(active),
                ..JobLimits::default()
            })
            .unwrap(),
        );
        let broker = Broker::new(
            BrokerConfig {
                container: Arc::clone(&fixture.container),
                server_job: Some(Arc::clone(&server_job)),
                program: fixture.probe.clone(),
                args: vec![
                    "worker".into(),
                    "--warm".into(),
                    warm_mib.to_string().into(),
                ],
                env: minimal_env(),
                cwd: fixture.root.clone(),
                limits,
            },
            FrontProcess::current().unwrap(),
        );
        let serving = std::thread::spawn(move || {
            broker
                .serve(File::from(request_read), File::from(reply_write))
                .unwrap()
        });
        Harness {
            client: BrokerClient::new(File::from(reply_read), File::from(request_write)),
            serving: Some(serving),
            broker_handles,
            server_job,
        }
    }

    /// Ends the front's side and returns why the broker stopped.
    fn finish(mut self) -> BrokerEnd {
        let serving = self.serving.take().unwrap();
        drop(self.client);
        serving.join().unwrap()
    }

    /// The end of the serve loop without ending the front's side first (a refusal).
    fn ended(&mut self) -> BrokerEnd {
        self.serving.take().unwrap().join().unwrap()
    }
}

/// A started worker with its pipes, past its ready line.
struct Live {
    worker: RemoteWorker,
    out: BufReader<File>,
    ready_pid: u32,
}

fn start(harness: &mut Harness) -> Live {
    let worker = harness.client.spawn().expect("a worker");
    let stdout = worker.stdout.try_clone().unwrap();
    let mut out = BufReader::new(stdout);
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let ready_pid: u32 = line
        .trim()
        .strip_prefix("ready ")
        .unwrap_or_else(|| panic!("no ready line: {line:?}"))
        .parse()
        .unwrap();
    Live {
        worker,
        out,
        ready_pid,
    }
}

impl Live {
    fn send(&mut self, command: &str) {
        writeln!(self.worker.stdin, "{command}").unwrap();
        self.worker.stdin.flush().unwrap();
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        line.trim().to_owned()
    }
}

/// The exit event of a worker, or a failure after `within`.
fn exit_of(harness: &mut Harness, live: &Live, within: Duration) -> ExitEvent {
    // The reply pipe cannot time out, so the client is lent to a thread for the wait.
    let (sender, receiver) = mpsc::channel();
    let id = live.worker.id.clone();
    let client = std::mem::replace(
        &mut harness.client,
        BrokerClient::new(
            File::open("NUL").unwrap(),
            std::fs::OpenOptions::new().write(true).open("NUL").unwrap(),
        ),
    );
    let waiter = std::thread::spawn(move || {
        let mut client = client;
        let event = client.wait_exit(&id);
        let _ = sender.send(event.is_ok());
        (client, event)
    });
    let arrived = receiver.recv_timeout(within).is_ok();
    assert!(
        arrived,
        "worker {} did not exit within {within:?}",
        live.worker.id
    );
    let (client, event) = waiter.join().unwrap();
    harness.client = client;
    event.unwrap()
}

#[test]
fn confine_a_broker_spawned_probe_reports_the_pid_the_broker_returned() {
    let mut harness = Harness::new(limits(5, 256, 20, 5, 256), 4, 0);
    let mut live = start(&mut harness);
    assert_eq!(live.ready_pid, live.worker.pid, "the ready line");
    live.send("pid");
    assert_eq!(live.line(), format!("pid {}", live.worker.pid));
    drop(live);
    drop(harness.finish());
}

#[test]
fn confine_a_workers_cpu_spin_is_stopped_within_the_limit_plus_a_second_and_a_poll() {
    let _timed = timed();
    let mut harness = Harness::new(limits(2, 256, 60, 10, 256), 4, 0);
    let mut live = start(&mut harness);
    harness.client.arm(&live.worker.id).unwrap();
    let begin = Instant::now();
    live.send("spin");
    let event = exit_of(&mut harness, &live, Duration::from_secs(30));
    let elapsed = begin.elapsed();
    assert_eq!(event.why, "cpu", "{event:?}");
    // The limit, the second the poll allows, one poll and a margin for a loaded machine.
    assert!(
        elapsed < Duration::from_millis(2000 + 1000 + 50 + 1500),
        "{elapsed:?}"
    );
    assert!(elapsed > Duration::from_secs(2), "{elapsed:?}");
}

#[test]
fn confine_a_workers_allocation_fails_at_the_limit_from_the_post_warm_up_baseline() {
    // 64 MiB are committed before the worker is armed; the limit is 128 MiB on top of that.
    let mut harness = Harness::new(limits(30, 128, 60, 30, 256), 4, 64);
    let mut live = start(&mut harness);
    harness.client.arm(&live.worker.id).unwrap();
    live.send("alloc 8");
    let line = live.line();
    let mib: u32 = line
        .strip_prefix("allocated ")
        .expect(&line)
        .parse()
        .unwrap();
    // Eight-MiB blocks on top of the baseline, less what the runtime itself needs.
    assert!((104..=128).contains(&mib), "allocated {mib} MiB");
}

#[test]
fn confine_the_active_process_limit_holds() {
    // The server's job holds the front, one running worker and one spare: 3. Here the front is
    // a placeholder process in the same job, started the way the launcher starts the front.
    let fixture = fixture();
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 3, 0);
    let (sink_in, _sink_in_write) = pipe_pair().unwrap();
    let hold_stdin = Inheritable::new(&sink_in).unwrap();
    let front = spawn_confined(&SpawnSpec {
        container: &fixture.container,
        program: &fixture.probe,
        args: &["hold".into()],
        env: &minimal_env(),
        cwd: &fixture.root,
        jobs: &[&harness.server_job],
        stdio: [Some(&hold_stdin), None, None],
        inherit: &[],
    })
    .expect("the front starts in the server's job");
    let first = start(&mut harness);
    let second = start(&mut harness);
    // Nested workers count against the server's limit: front, first and second.
    assert_eq!(harness.server_job.active_processes().unwrap(), 3);
    let refused = harness
        .client
        .spawn()
        .expect_err("a third worker is refused");
    assert!(refused.to_string().contains("err spawn"), "{refused}");
    // The broker still serves: one worker goes and another can start in its place.
    harness.client.kill(&first.worker.id).unwrap();
    let gone = exit_of(&mut harness, &first, Duration::from_secs(10));
    assert_eq!(gone.why, "killed");
    // The job's count follows the exit a moment later.
    let deadline = Instant::now() + Duration::from_secs(5);
    let third = loop {
        match harness.client.spawn() {
            Ok(worker) => break worker,
            Err(error) => {
                assert!(
                    Instant::now() < deadline,
                    "no worker took the freed slot: {error}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    assert_ne!(third.pid, second.worker.pid);
    front.terminate(1).unwrap();
}

#[test]
fn confine_a_worker_cannot_create_a_process() {
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    let mut live = start(&mut harness);
    live.send("spawn");
    assert_eq!(live.line(), "spawn denied");
}

/// Reports of the probe in the Windows Error Reporting and crash dump folders.
fn error_reports() -> usize {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap();
    let wer = |base: PathBuf, queue: &str| {
        base.join("Microsoft")
            .join("Windows")
            .join("WER")
            .join(queue)
    };
    let program_data = std::env::var_os("ProgramData").map(PathBuf::from).unwrap();
    let watched = [
        local.join("CrashDumps"),
        wer(local.clone(), "ReportQueue"),
        wer(local, "ReportArchive"),
        // The machine-wide queue a service-less crash of an unprivileged process can also reach.
        wer(program_data.clone(), "ReportQueue"),
        wer(program_data, "ReportArchive"),
    ];
    watched
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_lowercase()
                .contains("ipc-probe")
        })
        .count()
}

/// Crashes a worker with `command` and checks it ended with `code` and left no report.
fn crash_leaves_no_report(command: &str, code: u32) {
    let before = error_reports();
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    let mut live = start(&mut harness);
    live.send(command);
    let event = exit_of(&mut harness, &live, Duration::from_secs(30));
    assert_eq!(event.code, code, "{command}: {event:?}");
    // Windows Error Reporting works on its own schedule; give it a moment to write a report.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(
        error_reports(),
        before,
        "{command} left a dump or an error report"
    );
}

#[test]
fn confine_a_crashing_worker_leaves_no_dump_or_error_report() {
    // An access violation, which the unhandled-exception flags cover ...
    crash_leaves_no_report("crash", 0xC000_0005);
}

#[test]
fn confine_an_aborting_worker_leaves_no_dump_or_error_report() {
    // ... and a fast fail (`abort`, a failed `/GS` check, CPython's fatal error), which skips
    // them and goes straight to Windows Error Reporting.
    crash_leaves_no_report("abort", 0xC000_0409);
}

#[test]
fn confine_every_job_ends_its_processes_and_reports_no_crash() {
    let job = Job::create(JobLimits::default()).unwrap();
    let flags = job.limit_flags().unwrap();
    // KILL_ON_JOB_CLOSE and DIE_ON_UNHANDLED_EXCEPTION.
    assert_eq!(flags & 0x2000, 0x2000, "{flags:#x}");
    assert_eq!(flags & 0x0400, 0x0400, "{flags:#x}");
}

#[test]
fn confine_the_grant_is_to_the_containers_own_sid() {
    let fixture = fixture();
    let acl = imperium_ipc::file_acl(&fixture.root).unwrap();
    let sid = fixture.container.sid_string().unwrap();
    assert!(sid.starts_with("S-1-15-2-"), "{sid}");
    assert!(acl.contains(&sid), "{acl}");
    // Not ALL APPLICATION PACKAGES (S-1-15-2-1) or ALL RESTRICTED APPLICATION PACKAGES.
    assert!(
        !acl.contains("S-1-15-2-1)") && !acl.contains("S-1-15-2-2)"),
        "{acl}"
    );
    assert!(!acl.contains(";AC)") && !acl.contains(";RC)"), "{acl}");
}

#[test]
fn confine_the_grant_refuses_a_drive_root_and_a_missing_folder() {
    let fixture = fixture();
    assert!(grant_read_execute(&fixture.container, std::path::Path::new("C:\\")).is_err());
    assert!(grant_read_execute(&fixture.container, &fixture.root.join("missing")).is_err());
    assert!(grant_read_execute(&fixture.container, std::path::Path::new("relative")).is_err());
}

/// Making a profile while another process makes or deletes one can delete it, so every opening
/// waits for the user's one lock (shared with `imperium-script`).
#[test]
fn confine_opening_a_profile_waits_for_the_users_profile_lock() {
    let data = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(data).join("imperium-appcontainer-profile.lock"))
        .expect("the profile lock file");
    lock.lock().expect("the profile lock");
    let (opened, result) = mpsc::channel();
    let opening = std::thread::spawn(move || {
        let container = AppContainer::open_or_create("Imperium.IpcTest");
        opened.send(container.map(drop)).unwrap();
    });
    let early = result.recv_timeout(Duration::from_secs(2));
    assert!(
        matches!(early, Err(mpsc::RecvTimeoutError::Timeout)),
        "opened while the lock was held: {early:?}"
    );
    drop(lock);
    result
        .recv()
        .expect("the opening ends")
        .expect("an AppContainer");
    opening.join().unwrap();
}

/// The confine launcher's environment holds `SystemRoot` alone: without `LOCALAPPDATA` a
/// profile still opens, and under the same lock as a process that has it.
#[test]
fn confine_a_profile_opens_under_the_users_lock_without_localappdata() {
    const CHILD: &str = "IMPERIUM_IPC_TEST_BARE_OPEN";
    if std::env::var_os(CHILD).is_some() {
        AppContainer::open_or_create("Imperium.IpcTest").expect("an AppContainer");
        return;
    }
    let data = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(data).join("imperium-appcontainer-profile.lock"))
        .expect("the profile lock file");
    lock.lock().expect("the profile lock");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "confine_a_profile_opens_under_the_users_lock_without_localappdata",
        ])
        .env_clear()
        .env(
            "SystemRoot",
            std::env::var_os("SystemRoot").expect("SystemRoot"),
        )
        .env(CHILD, "1")
        .spawn()
        .expect("the child test starts");
    std::thread::sleep(Duration::from_secs(2));
    let early = child.try_wait().expect("the child's state");
    assert!(early.is_none(), "ended while the lock was held: {early:?}");
    drop(lock);
    let status = child.wait().expect("the child ends");
    assert!(status.success(), "the child failed: {status}");
}

/// The launcher is started with only `SystemRoot`: a profile still opens, and waits for the same
/// lock file as a process that has `LOCALAPPDATA`.
#[test]
fn confine_a_profile_opens_under_the_same_lock_without_localappdata() {
    const CHILD: &str = "IMPERIUM_IPC_TEST_OPEN_BARE";
    const NAME: &str = "confine_a_profile_opens_under_the_same_lock_without_localappdata";
    if std::env::var_os(CHILD).is_some() {
        AppContainer::open_or_create("Imperium.IpcTest").expect("an AppContainer");
        return;
    }
    let data = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(data).join("imperium-appcontainer-profile.lock"))
        .expect("the profile lock file");
    lock.lock().expect("the profile lock");
    let mut child = std::process::Command::new(std::env::current_exe().expect("the test program"))
        .args([NAME, "--exact"])
        .env_clear()
        .env(
            "SystemRoot",
            std::env::var_os("SystemRoot").expect("SystemRoot"),
        )
        .env(CHILD, "1")
        .spawn()
        .expect("the child starts");
    std::thread::sleep(Duration::from_secs(2));
    let early = child.try_wait().expect("the child's state");
    drop(lock);
    let status = child.wait().expect("the child ends");
    assert!(early.is_none(), "ended while the lock was held: {early:?}");
    assert!(status.success(), "{status}");
}

#[test]
fn confine_a_container_name_is_checked() {
    for name in ["", "a b", "a\\b", &"x".repeat(65)] {
        assert!(AppContainer::open_or_create(name).is_err(), "{name:?}");
    }
}

// The broker's contract (R2-1).

fn assert_refused(request: &[u8]) {
    let mut harness = Harness::new(limits(5, 256, 20, 5, 256), 4, 0);
    let error = harness.client.send_raw(request).expect_err("no reply");
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::UnexpectedEof,
        "{request:?}: {error}"
    );
    assert!(
        matches!(harness.ended(), BrokerEnd::Refused(_)),
        "{request:?} did not refuse the front"
    );
}

#[test]
fn broker_refuses_a_spawn_with_a_path_an_argument_or_an_extra_field_and_closes_the_pipe() {
    for request in [
        &b"spawn C:\\Windows\\System32\\cmd.exe\n"[..],
        b"spawn --version\n",
        b"spawn extra\n",
        b"spawn \n",
        b"spawn w1 w2\n",
    ] {
        assert_refused(request);
    }
}

#[test]
fn broker_refuses_a_message_over_64_bytes_and_an_unknown_opcode_and_closes_the_pipe() {
    let long = format!("kill w{}\n", "1".repeat(80));
    assert_refused(long.as_bytes());
    let longer = format!("{}\n", "spawn".repeat(20));
    assert_refused(longer.as_bytes());
    for request in [&b"shell\n"[..], b"SPAWN\n", b"exec cmd\n", b"\n", b"quit\n"] {
        assert_refused(request);
    }
}

#[test]
fn broker_refuses_arm_or_kill_with_a_pid_and_closes_the_pipe() {
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    let mut live = start(&mut harness);
    let pid = live.worker.pid;
    for verb in ["arm", "kill"] {
        let mut other = Harness::new(limits(5, 256, 20, 5, 256), 4, 0);
        let error = other
            .client
            .send_raw(format!("{verb} {pid}\n").as_bytes())
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(matches!(other.ended(), BrokerEnd::Refused(_)));
    }
    // The worker was not touched.
    live.send("pid");
    assert_eq!(live.line(), format!("pid {pid}"));
}

#[test]
fn broker_refuses_arm_or_kill_with_an_id_it_did_not_issue_or_one_that_has_exited() {
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    for request in ["arm w999\n", "kill w999\n", "arm w1\n"] {
        let reply = harness.client.send_raw(request.as_bytes()).unwrap();
        assert!(reply.starts_with("err "), "{request}: {reply}");
    }
    let mut live = start(&mut harness);
    let id = live.worker.id.clone();
    live.send("pid");
    assert_eq!(live.line(), format!("pid {}", live.worker.pid));
    harness.client.kill(&id).unwrap();
    let event = exit_of(&mut harness, &live, Duration::from_secs(10));
    assert_eq!(event.why, "killed");
    for request in [format!("arm {id}\n"), format!("kill {id}\n")] {
        let reply = harness.client.send_raw(request.as_bytes()).unwrap();
        assert!(reply.starts_with("err "), "{request}: {reply}");
    }
    // Refusing an id is an answer, not a violation: the front can still ask for a worker.
    let again = start(&mut harness);
    assert_ne!(again.worker.id, id);
    assert!(matches!(harness.finish(), BrokerEnd::Closed));
}

#[test]
fn broker_arm_cannot_raise_a_limit_above_the_default() {
    // The default is 128 MiB plus a 64 MiB allowance, but 160 MiB are committed before arming,
    // so the baseline plus the limit (288 MiB) is above the default (192 MiB): the default holds.
    let mut harness = Harness::new(limits(30, 128, 60, 30, 64), 4, 160);
    let mut live = start(&mut harness);
    harness.client.arm(&live.worker.id).unwrap();
    let again = harness.client.arm(&live.worker.id).unwrap_err();
    assert!(again.to_string().contains("already armed"), "{again}");
    live.send("alloc 4");
    let line = live.line();
    let mib: u32 = line
        .strip_prefix("allocated ")
        .expect(&line)
        .parse()
        .unwrap();
    assert!(
        mib <= 40,
        "the default limit was raised: {mib} MiB more were allowed"
    );
}

#[test]
fn broker_a_worker_that_is_never_armed_is_stopped_at_the_default_cpu_limit() {
    let _timed = timed();
    // The default is 1 s plus a 1 s allowance; the poll adds its second.
    let mut harness = Harness::new(limits(1, 256, 60, 1, 256), 4, 0);
    let mut live = start(&mut harness);
    let begin = Instant::now();
    live.send("spin");
    let event = exit_of(&mut harness, &live, Duration::from_secs(30));
    let elapsed = begin.elapsed();
    assert_eq!(event.why, "cpu", "{event:?}");
    assert!(
        elapsed < Duration::from_millis(1000 + 1000 + 1000 + 50 + 1500),
        "{elapsed:?}"
    );
    assert!(elapsed > Duration::from_millis(1500), "{elapsed:?}");
}

#[test]
fn broker_an_armed_worker_whose_front_never_kills_it_is_stopped_at_the_wall_clock_cap() {
    // The cap is 2 s from arming plus the second the broker waits after the front's own limit.
    let mut harness = Harness::new(limits(30, 256, 2, 30, 256), 4, 0);
    let mut live = start(&mut harness);
    harness.client.arm(&live.worker.id).unwrap();
    let begin = Instant::now();
    live.send("sleep");
    let event = exit_of(&mut harness, &live, Duration::from_secs(30));
    let elapsed = begin.elapsed();
    assert_eq!(event.why, "wall", "{event:?}");
    assert!(elapsed >= Duration::from_millis(2900), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(8), "{elapsed:?}");
}

#[test]
fn broker_a_worker_that_is_never_armed_has_no_wall_clock() {
    let mut harness = Harness::new(limits(30, 256, 1, 30, 256), 4, 0);
    let mut live = start(&mut harness);
    live.send("sleep");
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        harness.client.kill(&live.worker.id).is_ok(),
        "an unarmed idle worker was stopped by a wall clock"
    );
}

#[test]
fn broker_the_workers_handle_list_does_not_include_the_broker_pipe() {
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    let [request_read, reply_write] = harness.broker_handles;
    for value in [request_read, reply_write] {
        let mut live = start(&mut harness);
        live.send(&format!("write {value}"));
        // A write to a handle the worker does not hold fails with an error, or, where the
        // system raises on invalid handle references in AppContainer processes (Windows 11),
        // ends the worker with STATUS_INVALID_HANDLE. Either way nothing was written.
        let got = live.line();
        if got.is_empty() {
            let event = exit_of(&mut harness, &live, Duration::from_secs(10));
            assert_eq!(event.code, 0xC000_0008, "handle {value}: {event:?}");
        } else {
            assert_eq!(got, "write denied", "handle {value}");
        }
    }
    // Nothing reached the broker's request pipe or its reply pipe: it still answers.
    let reply = harness.client.send_raw(b"kill w999\n").unwrap();
    assert!(reply.starts_with("err "), "{reply}");
    assert!(matches!(harness.finish(), BrokerEnd::Closed));
}

#[test]
fn broker_kills_every_worker_when_the_front_closes_the_pipe() {
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    let live = start(&mut harness);
    let pid = live.worker.pid;
    let server_job = Arc::clone(&harness.server_job);
    assert_eq!(server_job.active_processes().unwrap(), 1);
    assert!(matches!(harness.finish(), BrokerEnd::Closed));
    let deadline = Instant::now() + Duration::from_secs(10);
    while server_job.active_processes().unwrap() != 0 {
        assert!(
            Instant::now() < deadline,
            "worker {pid} outlived the broker"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What `CreateDesktopW` did in a probe started directly in `job`, with no broker.
fn desktop_verdict(jobs: &[&Job]) -> String {
    let fixture = fixture();
    let (stdin_read, stdin_write) = pipe_pair().unwrap();
    let (stdout_read, stdout_write) = pipe_pair().unwrap();
    let child_in = Inheritable::new(&stdin_read).unwrap();
    let child_out = Inheritable::new(&stdout_write).unwrap();
    let child = spawn_confined(&SpawnSpec {
        container: &fixture.container,
        program: &fixture.probe,
        args: &["worker".into()],
        env: &minimal_env(),
        cwd: &fixture.root,
        jobs,
        stdio: [Some(&child_in), Some(&child_out), None],
        inherit: &[],
    })
    .expect("the probe starts");
    drop((child_in, child_out, stdin_read, stdout_write));
    let mut out = BufReader::new(File::from(stdout_read));
    let mut ready = String::new();
    out.read_line(&mut ready).unwrap();
    assert!(ready.starts_with("ready "), "{ready:?}");
    let mut stdin = File::from(stdin_write);
    writeln!(stdin, "desktop").unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    child.terminate(1).unwrap();
    line.trim().to_owned()
}

#[test]
fn confine_a_worker_nested_in_the_server_job_cannot_create_a_desktop() {
    // The server job holds the UI restrictions; the worker's job, nested in it, has none of its
    // own. An AppContainer is refused a desktop anyway, so this pins the outcome rather than
    // proving the job's share in it: outside a container (probed by hand on Windows 11), the
    // outer job's restriction alone denies `CreateDesktop` to a nested process.
    let server = Job::create(JobLimits::default()).unwrap();
    let worker = Job::create(JobLimits {
        nested: true,
        ..JobLimits::default()
    })
    .unwrap();
    assert_eq!(desktop_verdict(&[&server, &worker]), "desktop denied");
}

#[test]
fn confine_a_worker_without_a_server_job_keeps_its_own_ui_restrictions() {
    let worker = Job::create(JobLimits::default()).unwrap();
    assert_eq!(desktop_verdict(&[&worker]), "desktop denied");
}

#[test]
fn broker_a_worker_cannot_create_a_desktop() {
    let mut harness = Harness::new(limits(30, 256, 60, 30, 256), 4, 0);
    let mut live = start(&mut harness);
    live.send("desktop");
    assert_eq!(live.line(), "desktop denied");
}

/// What `CreateDesktopW` did in a probe started outside any AppContainer (which would deny it on
/// its own), put in `jobs` in order once it is running (it waits on its standard input). An
/// assignment error is returned as the verdict.
fn desktop_verdict_without_container(jobs: &[&Job]) -> String {
    let mut child = std::process::Command::new(PROBE)
        .arg("worker")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the probe starts");
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ready = String::new();
    out.read_line(&mut ready).unwrap();
    assert!(ready.starts_with("ready "), "{ready:?}");
    let verdict = (|| {
        for job in jobs {
            job.assign_process(&child)
                .map_err(|error| error.to_string())?;
        }
        writeln!(stdin, "desktop").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        Ok::<String, String>(line.trim().to_owned())
    })();
    let _ = child.kill();
    let _ = child.wait();
    verdict.unwrap_or_else(|error| format!("assign failed: {error}"))
}

fn ui_restricted() -> Job {
    Job::create(JobLimits::default()).unwrap()
}

fn nested() -> Job {
    Job::create(JobLimits {
        nested: true,
        ..JobLimits::default()
    })
    .unwrap()
}

#[test]
fn confine_the_desktop_probe_is_allowed_without_a_job() {
    // The control: outside a container and any job the call works, so the denials below are the
    // jobs' doing. If the machine refuses it anyway (a service session, no window station), the
    // job tests below prove nothing, and this says so.
    assert_eq!(
        desktop_verdict_without_container(&[]),
        "desktop allowed",
        "this session cannot create a desktop even without a job; the job-only tests prove nothing"
    );
}

#[test]
fn confine_the_server_jobs_ui_restrictions_bind_a_worker_job_nested_in_it() {
    let (server, worker) = (ui_restricted(), nested());
    assert_eq!(
        desktop_verdict_without_container(&[&server, &worker]),
        "desktop denied"
    );
}

#[test]
fn confine_a_worker_job_alone_keeps_its_own_ui_restrictions() {
    assert_eq!(
        desktop_verdict_without_container(&[&ui_restricted()]),
        "desktop denied"
    );
}

#[test]
fn confine_a_job_with_ui_restrictions_cannot_nest_in_another_that_has_them() {
    // Why the worker's job is `nested`: this is the refusal (`ERROR_NOT_SUPPORTED`).
    let verdict = desktop_verdict_without_container(&[&ui_restricted(), &ui_restricted()]);
    assert!(
        verdict.starts_with("assign failed") && verdict.contains("os error 50"),
        "{verdict}"
    );
}
