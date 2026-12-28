//! Cap units for the processes Imperium starts.
//!
//! A **unit** is one process tree with a memory cap, a process (or, on Linux, task) cap and an
//! optional CPU cap. The OS enforces them where it can: a Job Object on Windows, a cgroup v2
//! child of a delegated subtree on Linux, and otherwise per-process rlimits plus a poll of
//! the tree (the fallback, and macOS). Units can sit in a session group, and every capped unit
//! sits under one total.
//!
//! Every process starts inside its unit: on Windows it is created suspended, assigned, then
//! resumed; on Linux a launcher (`Config::launcher`) joins the cgroup or sets the rlimits and
//! then `exec`s the program; on macOS the tree is polled from its first sample. On Windows a
//! failure at any step ends the process before its code runs and [`UnitCommand::spawn`] returns a
//! `refused_start` error. On Linux the launcher refuses inside the child, before `exec`: the unit
//! then ends with exit code 125 (`launcher::REFUSED`), which the daemon reports as
//! `refused_start`.
//!
//! When a cap stops a unit, [`Unit::ended`] says which limit, its value and the unit's peak. The
//! unit's descendants stay capped after its main process exits, and
//! [`Unit::finished`] says how the whole tree ended.
//!
//! Group caps a mechanism cannot enforce (session and total caps on macOS and in the Linux
//! fallback, for example) are listed by [`Limits::not_enforced_groups`], not dropped silently.

#![warn(unreachable_pub)]

mod adopted;
#[cfg(target_os = "linux")]
pub mod cgroup;
pub mod cli;
pub mod confine;
pub mod delegation;
#[cfg(target_os = "linux")]
pub mod launcher;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod notify;
#[cfg(any(unix, test))]
mod process_identity;
mod registry;
mod supervision;
#[cfg(windows)]
pub mod user_presence;
#[cfg(target_os = "linux")]
use linux as backend;
pub use supervision::TreeExit;
use supervision::{Shared, supervise};
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
use macos as backend;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
use windows as backend;

use std::{
    ffi::{OsStr, OsString},
    fmt,
    ops::{Deref, DerefMut},
    path::PathBuf,
    process::ExitStatus,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub use adopted::{Adopted, AdoptedHandle};
pub use registry::LiveUnit;

use tokio::{
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    sync::{mpsc, watch},
};

/// What a unit runs, which decides its default caps and priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Command,
    /// The user's own terminals: a unit with no caps.
    Terminal,
    Mcp,
    Hook,
    Cas,
    Script,
    Browser,
    /// The managed local search server (SearXNG on loopback).
    Search,
    /// The built-in reference MCP server (`lookup`): capped, at below-normal priority.
    Lookup,
    /// A language server.
    Lsp,
    Internal,
    Model,
}

impl Class {
    /// The class's name, as settings and notices spell it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Terminal => "terminal",
            Self::Mcp => "mcp",
            Self::Hook => "hook",
            Self::Cas => "cas",
            Self::Script => "script",
            Self::Browser => "browser",
            Self::Search => "search",
            Self::Lookup => "lookup",
            Self::Lsp => "lsp",
            Self::Internal => "internal",
            Self::Model => "model",
        }
    }
}

/// Lowers a `lookup` unit's main process to below-normal priority (what it starts inherits it).
/// A refusal is ignored: priority is not a cap.
#[cfg(unix)]
fn lower_priority(class: Class, pid: i32) {
    if class == Class::Lookup
        && let Some(pid) = rustix::process::Pid::from_raw(pid)
    {
        let _ = rustix::process::setpriority_process(Some(pid), 10);
    }
}

/// A unit's caps; `None` is no cap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// Memory of the whole tree, in bytes (committed memory on Windows, the cgroup's charge on
    /// Linux, the summed footprint on macOS and in the Linux fallback).
    pub memory_bytes: Option<u64>,
    /// Processes in the tree: Windows' active-process limit and the macOS poll's count.
    pub processes: Option<u32>,
    /// Linux tasks (`pids.max`), which counts threads as well as processes.
    pub tasks: Option<u32>,
    /// Percent of the whole machine's CPU (1 to 100).
    pub cpu_percent: Option<u16>,
}

/// What to start a unit as.
#[derive(Clone, Debug)]
pub struct UnitSpec {
    pub class: Class,
    pub caps: Caps,
    /// The session whose aggregate the unit counts against, if any.
    pub session: Option<String>,
    /// A short description for notices (cut and cleaned by the caller).
    pub label: String,
}

/// Which limit stopped a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Memory,
    Processes,
    Tasks,
    Cpu,
    SessionMemory,
    SessionProcesses,
    TotalMemory,
    TotalProcesses,
    /// The unit's use could not be read, so it was stopped rather than left unmeasured.
    Unmeasured,
}

impl Limit {
    /// The limit's name in `resource.limited`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Processes => "processes",
            Self::Tasks => "tasks",
            Self::Cpu => "cpu",
            Self::SessionMemory => "session_memory",
            Self::SessionProcesses => "session_processes",
            Self::TotalMemory => "total_memory",
            Self::TotalProcesses => "total_processes",
            Self::Unmeasured => "unmeasured",
        }
    }

    fn is_memory(self) -> bool {
        matches!(self, Self::Memory | Self::SessionMemory | Self::TotalMemory)
    }
}

/// How this host enforces caps (`imperium limits status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mechanism {
    Job,
    Cgroup,
    RlimitPoll,
    Poll,
}

impl Mechanism {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Job => "job",
            Self::Cgroup => "cgroup",
            Self::RlimitPoll => "rlimit + poll",
            Self::Poll => "poll",
        }
    }
}

/// How a unit's main process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// It exited on its own (or was killed by something other than a cap or [`Unit::stop`]).
    Exited(ExitStatus),
    /// A cap stopped the whole unit. `value` is the cap; `peak` the unit's peak of the same
    /// measure (bytes for memory limits, a count for process and task limits).
    Limited { limit: Limit, value: u64, peak: u64 },
    /// [`Unit::stop`] stopped it.
    Stopped(ExitStatus),
}

/// A unit's use of its resources.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub memory_bytes: u64,
    pub peak_memory_bytes: u64,
    pub processes: u32,
    pub peak_processes: u32,
    /// Linux only: threads and processes, as `pids.current` counts them.
    pub tasks: Option<u32>,
    pub peak_tasks: Option<u32>,
    /// CPU time of the whole tree, where the mechanism accounts it (a job, `cpu.stat`).
    pub cpu_time: Option<Duration>,
}

/// Why a unit could not be set up or started; the process, if any, was ended before running.
#[derive(Debug)]
pub struct LimitError {
    /// The step that failed (`job`, `assign`, `resume`, `cgroup`, `spawn`, ...).
    pub stage: &'static str,
    pub message: String,
}

impl LimitError {
    pub(crate) fn new(stage: &'static str, message: impl fmt::Display) -> Self {
        Self {
            stage,
            message: message.to_string(),
        }
    }
}

impl fmt::Display for LimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "refused_start: {}: {}", self.stage, self.message)
    }
}

impl std::error::Error for LimitError {}

/// The program that puts a process in its unit on Linux before `exec`ing the real one: the
/// daemon's hidden `limit` subcommand, or the test probe's `launch`.
#[derive(Clone, Debug)]
pub struct Launcher {
    pub program: PathBuf,
    /// Arguments before the launcher's own options (the subcommand's name).
    pub args: Vec<OsString>,
}

/// How a [`Limits`] is set up.
#[derive(Clone, Debug, Default)]
pub struct Config {
    /// Caps of the total: every capped unit except models and terminals.
    pub total: Caps,
    /// Linux: the delegated cgroup v2 subtree units live in. `None` uses rlimits and the poll.
    pub cgroup_root: Option<PathBuf>,
    /// Linux: the launcher (required there; ignored elsewhere).
    pub launcher: Option<Launcher>,
}

/// Which kinds of group cap (session and total) a mechanism enforces.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GroupSupport {
    pub(crate) memory: bool,
    pub(crate) processes: bool,
    pub(crate) tasks: bool,
    pub(crate) cpu: bool,
}

/// The cap units of one daemon.
pub struct Limits {
    inner: backend::Limits,
    /// The caps of the total (`total`) and each session (`session:<id>`), for
    /// [`Limits::not_enforced_groups`].
    groups: Mutex<std::collections::BTreeMap<String, Caps>>,
    /// The adopted units (terminals), which no session job or cgroup holds: the daemon counts
    /// them itself ([`Limits::adopted_session_memory`]).
    adopted: Mutex<Vec<std::sync::Weak<adopted::Inner>>>,
    /// Every unit started here that may still run ([`Limits::live_units`]).
    registry: Arc<registry::Registry>,
}

impl fmt::Debug for Limits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Limits")
            .field("mechanism", &self.mechanism())
            .finish_non_exhaustive()
    }
}

impl Limits {
    /// Sets up the total (and, on Linux with a `cgroup_root`, checks and prepares the subtree).
    ///
    /// # Errors
    /// When the total cannot be created or the cgroup root is not usable.
    pub fn new(config: Config) -> Result<Self, LimitError> {
        let total = config.total;
        Ok(Self {
            inner: backend::Limits::new(config)?,
            groups: Mutex::new(std::collections::BTreeMap::from([(
                "total".to_owned(),
                total,
            )])),
            adopted: Mutex::new(Vec::new()),
            registry: Arc::default(),
        })
    }

    /// The group caps (`total` or `session:<id>`, and the kind of cap) that this host's mechanism
    /// does not enforce. The units' own caps are still enforced; these aggregates are not.
    #[must_use]
    pub fn not_enforced_groups(&self) -> Vec<(String, Limit)> {
        let support = self.inner.group_support();
        let groups = self
            .groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut missing = Vec::new();
        for (name, caps) in groups.iter() {
            let checks = [
                (caps.memory_bytes.is_some(), support.memory, Limit::Memory),
                (
                    caps.processes.is_some(),
                    support.processes,
                    Limit::Processes,
                ),
                (caps.tasks.is_some(), support.tasks, Limit::Tasks),
                (caps.cpu_percent.is_some(), support.cpu, Limit::Cpu),
            ];
            for (set, enforced, limit) in checks {
                if set && !enforced {
                    missing.push((name.clone(), limit));
                }
            }
        }
        missing
    }

    #[must_use]
    pub fn mechanism(&self) -> Mechanism {
        self.inner.mechanism()
    }

    /// Creates or updates a session's aggregate. Units naming an unknown session get one with no
    /// caps. Caps the mechanism cannot enforce for a group are listed by
    /// [`Limits::not_enforced_groups`].
    ///
    /// # Errors
    /// When the session's job or cgroup cannot be set up.
    pub fn set_session(&self, session: &str, caps: Caps) -> Result<(), LimitError> {
        self.inner.set_session(session, caps)?;
        self.groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(format!("session:{session}"), caps);
        Ok(())
    }

    /// A command for `program` that [`UnitCommand::spawn`] starts inside a new unit. Arguments,
    /// environment, working folder and stdio are set on it as on any [`Command`]; its creation
    /// flags (Windows: `CREATE_SUSPENDED | CREATE_NO_WINDOW`, so no unit opens a console window)
    /// and process group (Unix) belong to the unit.
    ///
    /// # Errors
    /// When the unit's job or cgroup cannot be created.
    pub fn command(
        &self,
        spec: UnitSpec,
        program: impl AsRef<OsStr>,
    ) -> Result<UnitCommand, LimitError> {
        let tracked = self.track(&spec);
        #[cfg(target_os = "linux")]
        let (command, prepared) = self.inner.command(spec, program.as_ref(), None)?;
        #[cfg(not(target_os = "linux"))]
        let (command, prepared) = self.inner.command(spec, program.as_ref())?;
        Ok(UnitCommand {
            command,
            prepared,
            tracked,
        })
    }

    /// Sets the total's caps again (`limits.mode` changed, or the settings did). Running units
    /// are held to the new caps at once where the mechanism allows it.
    ///
    /// # Errors
    /// When the total's job or cgroup refuses the caps.
    pub fn set_total(&self, caps: Caps) -> Result<(), LimitError> {
        self.inner.set_total(caps)?;
        self.groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert("total".to_owned(), caps);
        Ok(())
    }

    /// Forgets a session's aggregate once the session has ended: what is left in it is stopped
    /// and its job or cgroup goes away (a cgroup once its last unit has cleaned up).
    pub fn remove_session(&self, session: &str) {
        self.inner.remove_session(session);
        self.groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&format!("session:{session}"));
    }

    /// The memory a session's units use now, where the mechanism measures a session as one
    /// (a cgroup's charge, a job's committed memory); `None` elsewhere or for an unknown session.
    #[must_use]
    pub fn session_memory(&self, session: &str) -> Option<u64> {
        self.inner.session_memory(session)
    }

    /// The caps a group (`total` or `session:<id>`) was last given.
    #[must_use]
    pub fn group_caps(&self, group: &str) -> Option<Caps> {
        self.groups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(group)
            .copied()
    }
}

impl Limits {
    /// Adopts a process another mechanism started (a terminal's shell on ConPTY, or its Linux
    /// supervisor), as soon as possible after its spawn, into a unit of `spec`'s class. A
    /// `terminal` unit with no caps gives the stop and the usage reading only (S2).
    ///
    /// Descendants the process started before the call are moved in on Linux; on Windows they
    /// stay outside the job, which is why the terminal still walks its tree when it ends.
    ///
    /// # Errors
    /// `refused_start`: the process could not be placed in the unit. The caller ends it.
    pub fn adopt(&self, spec: UnitSpec, pid: u32) -> Result<Adopted, LimitError> {
        let (class, session, label, caps) = (
            spec.class,
            spec.session.clone(),
            spec.label.clone(),
            spec.caps,
        );
        let os = self.inner.adopt(spec, pid)?;
        let inner = adopted::Inner::new(pid, class, session, label, caps, os);
        let mut list = self
            .adopted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.retain(|unit| unit.strong_count() > 0);
        list.push(Arc::downgrade(&inner));
        Ok(Adopted { inner })
    }

    /// The adopted units of `session` that have caps (a terminal switched to `command` caps by
    /// L13). Gated terminals are never listed: the session aggregate and the watchdog do not
    /// count them.
    #[must_use]
    pub fn adopted_capped(&self, session: &str) -> Vec<AdoptedHandle> {
        self.adopted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .filter(|unit| unit.is_capped() && unit.session() == Some(session))
            .map(AdoptedHandle)
            .collect()
    }

    /// The memory of the session's capped adopted units, which the OS does not add to the
    /// session's job or cgroup: the daemon adds it to [`Limits::session_memory`].
    #[must_use]
    pub fn adopted_session_memory(&self, session: &str) -> u64 {
        self.adopted_capped(session)
            .iter()
            .map(|unit| unit.usage().memory_bytes)
            .sum()
    }

    /// Like [`Limits::command`], for a command built elsewhere (a sandbox's or a container
    /// runtime's), which keeps its program, arguments, environment, working folder and (off
    /// Linux) its pre-exec hooks and raw arguments.
    ///
    /// On Linux the unit starts through the launcher, so the command is rebuilt behind it from
    /// its program, arguments, environment changes and working folder; a hook set on `command`
    /// with `pre_exec` does not carry over. A Landlock confinement therefore travels as
    /// `confinement`, which the launcher applies itself after joining the unit; it is Linux
    /// only, and elsewhere a confinement is refused rather than dropped.
    ///
    /// # Errors
    /// When the unit's job or cgroup cannot be created, or a confinement is asked for off Linux.
    pub fn wrap(
        &self,
        spec: UnitSpec,
        command: Command,
        confinement: Option<&confine::Confinement>,
    ) -> Result<UnitCommand, LimitError> {
        let tracked = self.track(&spec);
        #[cfg(target_os = "linux")]
        {
            let std = command.as_std();
            let (mut unit, prepared) = self.inner.command(spec, std.get_program(), confinement)?;
            unit.args(std.get_args());
            for (name, value) in std.get_envs() {
                match value {
                    Some(value) => unit.env(name, value),
                    None => unit.env_remove(name),
                };
            }
            if let Some(dir) = std.get_current_dir() {
                unit.current_dir(dir);
            }
            Ok(UnitCommand {
                command: unit,
                prepared,
                tracked,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            if confinement.is_some() {
                return Err(LimitError::new(
                    "confine",
                    "a Landlock confinement needs Linux",
                ));
            }
            let (_, prepared) = self.inner.command(spec, command.as_std().get_program())?;
            Ok(UnitCommand {
                command,
                prepared,
                tracked,
            })
        }
    }
}

/// A command that starts in its own unit.
pub struct UnitCommand {
    command: Command,
    prepared: backend::Prepared,
    tracked: registry::Pending,
}

impl fmt::Debug for UnitCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnitCommand")
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

impl Deref for UnitCommand {
    type Target = Command;
    fn deref(&self) -> &Command {
        &self.command
    }
}

impl DerefMut for UnitCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.command
    }
}

impl UnitCommand {
    /// Starts the process inside its unit. Must be called within a Tokio runtime.
    ///
    /// # Errors
    /// `refused_start`: the process could not be started inside the unit, and nothing of it ran.
    pub fn spawn(self) -> Result<Unit, LimitError> {
        let Self {
            mut command,
            prepared,
            tracked,
        } = self;
        #[cfg(unix)]
        command.process_group(0);
        let (child, os) = prepared.spawn(&mut command)?;
        Ok(Unit::own(child, os, Some(tracked)))
    }
}

impl Unit {
    /// Starts an uncapped Unix browser in its own tracked process tree.
    /// Call inside the runtime that will supervise it throughout its lifetime.
    #[cfg(unix)]
    pub fn start_browser_tree(mut command: Command) -> Result<Self, LimitError> {
        command.process_group(0);
        let (child, os) = backend::Prepared::browser_tree().spawn(&mut command)?;
        Ok(Self::own(child, os, None))
    }

    fn own(mut child: Child, os: Arc<backend::UnitOs>, tracked: Option<registry::Pending>) -> Self {
        let pid = child.id().unwrap_or_default();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (stop_tx, stop_rx) = mpsc::unbounded_channel();
        let (ended_tx, ended_rx) = watch::channel(None);
        let (finished_tx, finished_rx) = watch::channel(None);
        let monitor = os.monitor();
        let tree_exit = TreeExit::default();
        tokio::spawn(supervise(
            child,
            Arc::clone(&os),
            monitor,
            tree_exit.clone(),
            stop_rx,
            ended_tx,
            finished_tx,
        ));
        let background = tracked.map_or_else(Arc::default, |tracked| {
            tracked.register(&os, &stop_tx, &ended_rx, &finished_rx)
        });
        Unit {
            pid,
            os,
            tree_exit,
            background,
            stop_tx,
            ended: ended_rx,
            finished: finished_rx,
            stdin,
            stdout,
            stderr,
        }
    }
}

/// The longest a freeze waits to be confirmed.
#[cfg(unix)]
const FREEZE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// A running unit. Dropping it stops everything left in it.
pub struct Unit {
    pid: u32,
    os: Arc<backend::UnitOs>,
    tree_exit: TreeExit,
    background: Arc<AtomicBool>,
    stop_tx: mpsc::UnboundedSender<()>,
    ended: watch::Receiver<Option<Ending>>,
    finished: watch::Receiver<Option<Ending>>,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

impl fmt::Debug for Unit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unit")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl Unit {
    /// The main process's id.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Current and peak use.
    #[must_use]
    pub fn usage(&self) -> Usage {
        self.os.usage()
    }

    /// The names of the processes in the unit now (for a lingering tree's notice).
    #[must_use]
    pub fn process_names(&self) -> Vec<String> {
        self.os.process_names()
    }

    /// Caps this unit was given that this host's mechanism does not enforce (the CPU cap on macOS
    /// and in the Linux fallback, for example). They are reported, not silently dropped.
    #[must_use]
    pub fn not_enforced(&self) -> Vec<Limit> {
        self.os.not_enforced()
    }

    /// A cheap copy that can stop the unit and read its use from another task while this value
    /// waits on it. Unlike dropping the [`Unit`], dropping a handle stops nothing.
    #[must_use]
    pub fn handle(&self) -> UnitHandle {
        UnitHandle {
            os: Arc::clone(&self.os),
            background: Arc::clone(&self.background),
            stop_tx: self.stop_tx.clone(),
            finished: self.finished.clone(),
        }
    }

    /// Stops the whole tree. [`Unit::ended`] then reports [`Ending::Stopped`] unless a cap got
    /// there first.
    pub fn stop(&self) {
        let _ = self.stop_tx.send(());
    }

    /// Waits for the main process to end and says why it did.
    pub async fn ended(&mut self) -> Ending {
        wait(&mut self.ended).await
    }

    /// Waits until nothing of the unit runs: the main process and every descendant, which stay
    /// capped after the main process exits. A cap that stopped what was left shows here as
    /// [`Ending::Limited`]; otherwise this is the main process's ending.
    pub async fn finished(&mut self) -> Ending {
        wait(&mut self.finished).await
    }

    /// Whether the owned tree is positively confirmed empty, once [`Unit::finished`] returned.
    #[must_use]
    pub fn tree_exited(&self) -> bool {
        self.tree_exit.confirmed()
    }

    /// The same question, for an owner that has to ask it after the unit is dropped.
    #[must_use]
    pub fn tree_exit(&self) -> TreeExit {
        self.tree_exit.clone()
    }

    /// The unit's job (Windows).
    #[cfg(windows)]
    #[must_use]
    pub fn job(&self) -> &windows::Job {
        self.os.job()
    }

    /// How long the thread snapshot that found the suspended main thread took (Windows).
    #[cfg(windows)]
    #[must_use]
    pub fn snapshot_time(&self) -> Duration {
        self.os.snapshot_time()
    }
}

/// A copy of a [`Unit`]'s controls: stop it, read its use, ask whether anything of it runs.
#[derive(Clone)]
pub struct UnitHandle {
    os: Arc<backend::UnitOs>,
    background: Arc<AtomicBool>,
    stop_tx: mpsc::UnboundedSender<()>,
    finished: watch::Receiver<Option<Ending>>,
}

impl fmt::Debug for UnitHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnitHandle").finish_non_exhaustive()
    }
}

impl UnitHandle {
    /// Suspends every process of the unit and waits until the OS confirms it. `false` when it
    /// cannot (Windows) or is not confirmed within [`FREEZE_WAIT`]: stop the unit instead.
    #[must_use]
    pub fn freeze(&self) -> bool {
        #[cfg(unix)]
        {
            self.os.freeze(FREEZE_WAIT)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Lets a frozen unit run again. Harmless on one that was never frozen.
    pub fn thaw(&self) {
        #[cfg(unix)]
        self.os.thaw();
    }

    /// Says the unit is a background command's, which the watchdog stops before a command the
    /// agent is waiting on ([`LiveUnit::background`]).
    pub fn mark_background(&self) {
        self.background.store(true, Ordering::SeqCst);
    }

    /// Stops the whole tree (see [`Unit::stop`]).
    pub fn stop(&self) {
        let _ = self.stop_tx.send(());
    }

    /// Current and peak use.
    #[must_use]
    pub fn usage(&self) -> Usage {
        self.os.usage()
    }

    /// Whether the unit's main process or anything it started may still run.
    #[must_use]
    pub fn alive(&self) -> bool {
        self.finished.borrow().is_none()
    }
}

async fn wait(ending: &mut watch::Receiver<Option<Ending>>) -> Ending {
    match ending.wait_for(Option::is_some).await {
        Ok(ending) => (*ending).unwrap_or_else(|| Ending::Stopped(exit_status_unknown())),
        // The supervisor is gone without a word; only a runtime shutting down does that.
        Err(_) => Ending::Stopped(exit_status_unknown()),
    }
}

#[cfg(unix)]
fn exit_status_unknown() -> ExitStatus {
    use std::os::unix::process::ExitStatusExt as _;
    ExitStatus::from_raw(9)
}

#[cfg(windows)]
fn exit_status_unknown() -> ExitStatus {
    use std::os::windows::process::ExitStatusExt as _;
    ExitStatus::from_raw(1)
}

/// Locks `mutex`, also after a thread panicked while holding it: a unit must still be stopped.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poisoned_lock_is_still_taken() {
        let mutex = Mutex::new(7);
        let panicked = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _held = lock(&mutex);
                    panic!("poison the lock");
                })
                .join()
        });
        assert!(panicked.is_err() && mutex.is_poisoned());
        assert_eq!(*lock(&mutex), 7);
    }
}
