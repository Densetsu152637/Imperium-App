//! Runs one command in a backend, inside an `imperium-limits` unit, with a timeout and the disk
//! cap's poll, and says how it ended.
//!
//! The unit holds the process tree: the memory and process caps are the unit's, the tree is
//! stopped whole at a timeout, a cap or the disk limit, and nothing of it is left when this
//! returns. The disk cap is also set per file by the backend (`RLIMIT_FSIZE` where there is one).

use std::{
    ffi::OsString,
    path::PathBuf,
    process::{Command as StdCommand, Stdio},
    time::Duration,
};

use imperium_limits::{Caps, Class, Config, Ending, Limits, UnitSpec};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    sync::oneshot,
    task::JoinHandle,
};

use crate::{Backend, DISK_POLL_INTERVAL, DiskLimit, DiskWatcher, SandboxError, SandboxSpec};

/// The most output kept from each of a command's two streams when it is captured. The rest is
/// read and dropped, so the command never blocks on a full pipe.
pub const CAPTURE_LIMIT: usize = 8 * 1024 * 1024;

/// What a command is held to, and what happens to its streams.
#[derive(Clone, Debug)]
pub struct ExecOptions {
    /// The unit's caps (memory and processes; tasks on Linux).
    pub caps: Caps,
    /// The whole command, from its start; its tree is stopped at the end of it.
    pub timeout: Duration,
    /// The run folder's total size past which the command is stopped (the copy's size plus the
    /// growth allowed); `None` is no poll.
    pub disk_total_bytes: Option<u64>,
    /// How often the run folder's size is read.
    pub disk_poll: Duration,
    /// Keep the command's output (up to [`CAPTURE_LIMIT`] each) and give it no input; otherwise
    /// the three standard streams are this process's own.
    pub capture: bool,
    /// What the unit is called in the caps' notices.
    pub label: String,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            caps: Caps::default(),
            timeout: Duration::from_secs(600),
            disk_total_bytes: None,
            disk_poll: DISK_POLL_INTERVAL,
            capture: false,
            label: "sandbox".to_owned(),
        }
    }
}

/// How a command ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The program ended on its own with this exit code (128 plus the signal number for a signal).
    Exited(i32),
    /// The timeout ended it.
    TimedOut,
    /// A cap of the unit ended it: `memory`, `processes` or `tasks` (`imperium-limits`' names).
    Limited {
        limit: &'static str,
        value: u64,
        peak: u64,
    },
    /// The run folder grew past the disk cap.
    DiskLimit(DiskLimit),
}

/// A command that has ended, its tree gone.
#[derive(Clone, Debug)]
pub struct Executed {
    pub outcome: Outcome,
    /// Empty unless the output was captured.
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// What the mechanism could not enforce for this unit (`cpu`, for example).
    pub not_enforced: Vec<&'static str>,
}

impl Executed {
    /// The exit code a wrapper reports: the program's, 124 for a timeout, and
    /// [`imperium_limits::cli::LIMITED`] (99) for a cap or the disk limit, as `imperium limit`
    /// reports a cap: not 137, which a command killed by a person also ends with.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match &self.outcome {
            Outcome::Exited(code) => *code,
            Outcome::TimedOut => 124,
            Outcome::Limited { .. } | Outcome::DiskLimit(_) => imperium_limits::cli::LIMITED,
        }
    }

    #[must_use]
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    #[must_use]
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// The units' limits on this host: where they live (a delegated cgroup, else rlimits and a poll)
/// and the launcher a Linux unit starts through. `launcher` is the program that handles the
/// `imperium-limits` launcher arguments (`imperium` and the daemon call it as
/// `<exe> limit ...`, so their arguments are `["limit"]`), or `None` for this process's own
/// executable with no leading argument. Returns the notes on why no cgroup was used.
///
/// # Errors
///
/// The limits could not be set up.
pub fn host_limits(
    launcher: Option<(PathBuf, Vec<OsString>)>,
) -> Result<(Limits, Vec<String>), SandboxError> {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut config = Config::default();
    #[cfg(target_os = "linux")]
    let notes = {
        let outcome = imperium_limits::delegation::bootstrap_for(
            std::env::var_os("IMPERIUM_CGROUP_ROOT").map(Into::into),
        );
        config.cgroup_root = outcome.root;
        let notes = outcome.reasons;
        let (program, args) = match launcher {
            Some(launcher) => launcher,
            None => (
                std::env::current_exe()
                    .map_err(|error| SandboxError::io("finding this program", error))?,
                Vec::new(),
            ),
        };
        config.launcher = Some(imperium_limits::Launcher { program, args });
        notes
    };
    #[cfg(not(target_os = "linux"))]
    let notes = {
        let _ = launcher;
        Vec::new()
    };
    let limits = Limits::new(config)
        .map_err(|error| SandboxError::Invalid(format!("the resource caps: {error}")))?;
    Ok((limits, notes))
}

/// Copies a std command's program, arguments, environment and folder onto a unit's.
fn carry_over(from: &StdCommand, to: &mut tokio::process::Command) {
    to.args(from.get_args());
    to.env_clear();
    for (name, value) in from.get_envs() {
        match value {
            Some(value) => to.env(name, value),
            None => to.env_remove(name),
        };
    }
    if let Some(dir) = from.get_current_dir() {
        to.current_dir(dir);
    }
}

/// Reads a stream to its end, keeping the first [`CAPTURE_LIMIT`] bytes.
fn keep<R: AsyncRead + Unpin + Send + 'static>(stream: Option<R>) -> JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut kept = Vec::new();
        let Some(mut stream) = stream else {
            return kept;
        };
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return kept,
                Ok(n) => {
                    let room = CAPTURE_LIMIT.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    })
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal))
            .unwrap_or(1)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1)
    }
}

/// Runs `spec` in `backend` inside a unit of `limits`, and waits for it to end.
///
/// # Errors
///
/// The backend refused the spec, or the unit could not be started (the program never ran).
pub async fn execute(
    limits: &Limits,
    backend: &dyn Backend,
    spec: &SandboxSpec,
    options: &ExecOptions,
) -> Result<Executed, SandboxError> {
    let built = backend.command(spec)?;
    let unit_spec = UnitSpec {
        class: Class::Command,
        caps: options.caps,
        session: None,
        label: options.label.clone(),
    };
    let mut command = limits
        .command(unit_spec, built.get_program())
        .map_err(|error| SandboxError::Invalid(error.to_string()))?;
    carry_over(&built, &mut command);
    // The launcher, and so the sandbox, starts with the standard streams alone: a descriptor
    // this process inherited without close-on-exec never reaches the command.
    imperium_ipc::close_inherited_on_exec(command.as_std_mut());
    if options.capture {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    let mut unit = command
        .spawn()
        .map_err(|error| SandboxError::Invalid(error.to_string()))?;
    let not_enforced = unit
        .not_enforced()
        .into_iter()
        .map(|limit| limit.as_str())
        .collect();
    let out = keep(unit.stdout.take());
    let err = keep(unit.stderr.take());

    let (over, mut over_rx) = oneshot::channel::<DiskLimit>();
    let watcher = options.disk_total_bytes.map(|total| {
        DiskWatcher::start(
            spec.run.folder.clone(),
            total,
            options.disk_poll,
            move |limit| {
                let _ = over.send(limit);
            },
        )
    });

    let mut stopped_by: Option<Outcome> = None;
    let ending = tokio::select! {
        ending = unit.ended() => ending,
        () = tokio::time::sleep(options.timeout) => {
            stopped_by = Some(Outcome::TimedOut);
            unit.stop();
            unit.ended().await
        }
        Ok(limit) = &mut over_rx => {
            stopped_by = Some(Outcome::DiskLimit(limit));
            unit.stop();
            unit.ended().await
        }
    };
    // Whatever the command left running goes with it, and the sandbox with the tree.
    unit.stop();
    let _ = unit.finished().await;
    backend.stop(spec);
    drop(watcher);
    // The poll may have crossed the cap just as the command ended on its own.
    let outcome = match (stopped_by, ending) {
        (Some(reason), _) => reason,
        (None, Ending::Limited { limit, value, peak }) => Outcome::Limited {
            limit: limit.as_str(),
            value,
            peak,
        },
        (None, Ending::Exited(status) | Ending::Stopped(status)) => {
            Outcome::Exited(exit_code(status))
        }
    };
    // A grandchild that outlived the stop could hold the pipes; the read ends do not wait for it.
    let finish = |handle: JoinHandle<Vec<u8>>| async move {
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    };
    Ok(Executed {
        outcome,
        stdout: finish(out).await,
        stderr: finish(err).await,
        not_enforced,
    })
}
