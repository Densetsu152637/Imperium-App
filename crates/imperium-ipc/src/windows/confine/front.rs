//! The launcher's flow (`imperium-core confine --profile cas -- ...`): the AppContainer, the
//! server's Job Object, the front started in both with the broker pipe, the broker, and the
//! front's exit code.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::windows::io::{AsHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
};

use super::BROKER_ENV;
use super::broker::{Broker, BrokerConfig, BrokerEnd, FrontProcess, WorkerLimits};
use super::container::AppContainer;
use super::job::{Job, JobLimits};
use super::spawn::{ConfinedChild, Inheritable, SpawnSpec, pipe_pair, spawn_confined};

/// The most processes the server's job allows: the front, one running worker and one spare.
/// Asserted by `tests/confine.rs` (imperium-ipc) and `tests/confine/windows.rs` (imperium-tools):
/// a worker nested in the server's job counts against it, the launcher (outside the job) does not, and nothing else starts.
pub const ACTIVE_PROCESS_LIMIT: u32 = 3;
/// CPU time a worker may use before it is armed: importing SymPy and the warm-up.
pub const WARMUP_CPU_SECONDS: u32 = 30;
/// Committed memory a worker may add before it is armed.
pub const WARMUP_MEMORY_MIB: u32 = 512;
/// The caps of the limits (the front's own, `framing.py`).
const CPU_RANGE: (u32, u32) = (1, 120);
const MEMORY_RANGE: (u32, u32) = (64, 8192);
const WALL_RANGE: (u32, u32) = (1, 300);

/// What the launcher starts.
#[derive(Debug)]
pub struct FrontLaunch {
    /// The AppContainer profile name.
    pub container: String,
    /// The front's program (the managed base interpreter) and its arguments.
    pub program: PathBuf,
    /// The front's arguments after the program.
    pub args: Vec<OsString>,
    /// The workers' arguments after the same program (fixed by the launcher, not by a request).
    pub worker_args: Vec<OsString>,
    /// The CPU limit of a worker's call, in seconds. The three limits are checked against the
    /// caps; the warm-up allowances are set here.
    pub cpu_seconds: u32,
    /// The memory limit of a worker's call, in MiB.
    pub memory_mib: u32,
    /// The wall-clock limit of a worker's call, in seconds.
    pub wall_seconds: u32,
}

fn within(name: &str, value: u32, (low, high): (u32, u32)) -> io::Result<()> {
    if (low..=high).contains(&value) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} must be {low} to {high}"),
        ))
    }
}

/// The environment of the front and its workers: nothing from the launcher but `SystemRoot`, the
/// container's folders and a `PATH` of the interpreter's own folder.
pub(super) fn minimal_environment(
    program: &std::path::Path,
    container: &AppContainer,
) -> io::Result<Vec<(OsString, OsString)>> {
    let system_root = std::env::var_os("SystemRoot")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| io::Error::other("SystemRoot is not set"))?;
    let temp = container.temp_folder()?;
    let own = container.folder()?;
    let local = container.local_app_data()?;
    let folder = program
        .parent()
        .ok_or_else(|| io::Error::other("the program has no folder"))?;
    let owned = |path: &std::path::Path| path.as_os_str().to_owned();
    Ok(vec![
        ("PATH".into(), owned(folder)),
        ("LANG".into(), "C.UTF-8".into()),
        ("SYSTEMROOT".into(), system_root),
        // The container's own folders. A launch fails when one of these five is missing. Windows
        // rewrites `LOCALAPPDATA` to `<LOCALAPPDATA>\Packages\<name>\AC` (from the value given,
        // so it is given the folder that holds `Packages`) and `TEMP` and `TMP` to its `Temp`;
        // `APPDATA` and `USERPROFILE` stay as given, so they name the container's own folder.
        ("APPDATA".into(), owned(&own)),
        ("LOCALAPPDATA".into(), owned(&local)),
        ("USERPROFILE".into(), owned(&own)),
        ("TEMP".into(), owned(&temp)),
        ("TMP".into(), owned(&temp)),
    ])
}

/// An inheritable copy of one of this process's standard handles, or `None` when it has none.
pub(super) fn standard(handle: io::Result<OwnedHandle>) -> io::Result<Option<Inheritable>> {
    match handle {
        Ok(owned) => Ok(Some(Inheritable::new(&owned)?)),
        Err(_) => Ok(None),
    }
}

/// Runs the front in the AppContainer with the broker beside it and returns the front's exit
/// code. When the broker refuses the front the server's job is killed and the result is an
/// error. The server never runs unconfined: any failure before the front starts is an error.
pub fn run_front(launch: &FrontLaunch) -> io::Result<i32> {
    within("the CPU limit", launch.cpu_seconds, CPU_RANGE)?;
    within("the memory limit", launch.memory_mib, MEMORY_RANGE)?;
    within("the wall clock", launch.wall_seconds, WALL_RANGE)?;
    // SAFETY: SetErrorMode takes a plain flag set. Children inherit it, and the jobs also set
    // `DIE_ON_UNHANDLED_EXCEPTION`, so a crashed front or worker leaves no error report (no
    // Windows Error Reporting dump of its memory, which holds the request).
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }
    let container = Arc::new(AppContainer::open_or_create(&launch.container)?);
    let env = minimal_environment(&launch.program, &container)?;
    let cwd = container.temp_folder()?;
    let server_job = Arc::new(create_server_job(launch)?);

    let (child, request_read, reply_write) =
        start_front(launch, &container, &server_job, &env, &cwd)?;
    let broker = Broker::new(
        BrokerConfig {
            container: Arc::clone(&container),
            server_job: Some(Arc::clone(&server_job)),
            program: launch.program.clone(),
            args: launch.worker_args.clone(),
            env,
            cwd,
            limits: WorkerLimits {
                cpu_seconds: launch.cpu_seconds,
                memory_mib: launch.memory_mib,
                wall_seconds: launch.wall_seconds,
                warmup_cpu_seconds: WARMUP_CPU_SECONDS,
                warmup_memory_mib: WARMUP_MEMORY_MIB,
            },
        },
        FrontProcess::from_child(&child)?,
    );
    let poisoned = broker.poison_flag();
    let ended: Arc<Mutex<Option<BrokerEnd>>> = Arc::new(Mutex::new(None));
    let serving = {
        let ended = Arc::clone(&ended);
        std::thread::Builder::new()
            .name("broker".into())
            .spawn(move || {
                let end = broker.serve(File::from(request_read), File::from(reply_write));
                if let (Ok(end), Ok(mut slot)) = (end, ended.lock()) {
                    *slot = Some(end);
                }
            })?
    };

    let code = wait_front(&child, &ended, &poisoned, &server_job);
    // Whatever is left of the server (a worker the front did not wait for) dies with its job.
    let _ = server_job.terminate(1);
    drop(serving);
    code
}

/// The server's Job Object: the front and every worker are in it, at most
/// `ACTIVE_PROCESS_LIMIT` processes and a memory cap of twice the workers' limit plus a margin.
fn create_server_job(launch: &FrontLaunch) -> io::Result<Job> {
    Job::create(JobLimits {
        active_processes: Some(ACTIVE_PROCESS_LIMIT),
        process_memory: None,
        job_memory: Some(
            usize::try_from(u64::from(launch.memory_mib) * 2 + 512).unwrap_or(usize::MAX)
                * 1024
                * 1024,
        ),
        user_time_ticks: None,
        nested: false,
    })
}

/// Starts the front in the container and the server's job, with the broker's two pipes (its
/// replies and its requests) in its handle list, and the launcher's own copies of the front's
/// ends closed so the front's exit ends the pipes. Returns the front and the broker's ends: the
/// read end of the requests and the write end of the replies.
fn start_front(
    launch: &FrontLaunch,
    container: &AppContainer,
    server_job: &Job,
    env: &[(OsString, OsString)],
    cwd: &std::path::Path,
) -> io::Result<(ConfinedChild, OwnedHandle, OwnedHandle)> {
    let (request_read, request_write) = pipe_pair()?;
    let (reply_read, reply_write) = pipe_pair()?;
    let stdin = standard(std::io::stdin().as_handle().try_clone_to_owned())?;
    let stdout = standard(std::io::stdout().as_handle().try_clone_to_owned())?;
    let stderr = standard(std::io::stderr().as_handle().try_clone_to_owned())?;
    let front_replies = Inheritable::new(&reply_read)?;
    let front_requests = Inheritable::new(&request_write)?;
    let mut front_env = env.to_vec();
    front_env.push((
        BROKER_ENV.into(),
        format!("{},{}", front_replies.value(), front_requests.value()).into(),
    ));
    let child = spawn_confined(&SpawnSpec {
        container,
        program: &launch.program,
        args: &launch.args,
        env: &front_env,
        cwd,
        jobs: &[server_job],
        stdio: [stdin.as_ref(), stdout.as_ref(), stderr.as_ref()],
        inherit: &[&front_replies, &front_requests],
    })?;
    // The launcher's own copies of the front's ends close, so the front's exit ends the pipes.
    drop((front_replies, front_requests, reply_read, request_write));
    Ok((child, request_read, reply_write))
}

/// Waits for the front to exit and returns its exit code. When the broker refuses the front (or
/// the front stops reading its replies) the server's whole job is terminated and the result is
/// an error.
fn wait_front(
    child: &ConfinedChild,
    ended: &Mutex<Option<BrokerEnd>>,
    poisoned: &AtomicBool,
    server_job: &Job,
) -> io::Result<i32> {
    loop {
        if let Some(code) = child.wait_timeout(Duration::from_millis(100))? {
            return Ok(i32::from_ne_bytes(code.to_ne_bytes()));
        }
        let refused = ended
            .lock()
            .ok()
            .and_then(|slot| match slot.as_ref() {
                Some(BrokerEnd::Refused(reason)) => Some(reason.clone()),
                _ => None,
            })
            .or_else(|| {
                poisoned
                    .load(Ordering::SeqCst)
                    .then(|| "the front stopped reading its replies".to_owned())
            });
        if let Some(reason) = refused {
            // The front broke the contract: the server's whole job goes.
            let _ = server_job.terminate(1);
            let _ = child.wait_timeout(Duration::from_secs(5));
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the broker refused the front: {reason}"),
            ));
        }
    }
}
