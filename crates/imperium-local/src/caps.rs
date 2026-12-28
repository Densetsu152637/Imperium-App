//! Resource caps on local model servers: the `model` class of `imperium-limits`.
//!
//! A server (llama.cpp, `cursus-server`, whisper, vLLM natively, in Docker or in WSL2) starts inside
//! a cap unit whose memory cap comes from the residency planner's own estimate: one and a half
//! times the estimate plus a margin, at most what the machine can give. The daemon decides the
//! mode and holds the units ([`ModelCapSource`], installed at start); this module asks it per
//! launch and reports what a cap did.
//!
//! - `enforce`: the unit carries the caps, a container gets `--memory`, `--memory-swap` and
//!   `--pids-limit`, and vLLM in WSL2 runs under `systemd-run --user --scope -p MemoryMax=` when
//!   its distribution runs systemd (otherwise only the VM's own bound applies, and the notice
//!   says so). A container or WSL2 server the cap cannot be put on is polled against it, and a
//!   crossing is reported `warned`. A server stopped at its cap is reported to the residency controller as crashed,
//!   with the cap in the detail, so its reload backoff applies. **Enforce fails closed**: with no
//!   cap units to put the server in, or no estimate to size the cap from, it does not start.
//! - `warn` (the default for models): nothing is enforced anywhere, no job or cgroup limit, no
//!   container flag, no `MemoryMax`. The server runs in a unit with no caps where there is one
//!   (a container and a WSL2 server are polled with `docker stats` and the VM's `vmmemWSL`
//!   instead), and a crossing gives one `warned` notice. Without units it starts as before and
//!   says so once.
//! - `off`: no unit, no notice.
//!
//! Without a source (a library user, a test) servers start as they always did.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use imperium_config::LimitMode;
use imperium_limits::{
    Caps, Class, Ending, Limit, Limits, Unit, UnitCommand, UnitHandle, UnitSpec,
};
use tokio::process::{Child, Command};

/// Processes a model's unit may hold (Windows' active-process limit, macOS' poll).
pub const MODEL_PROCESSES: u32 = 128;
/// Linux tasks (`pids.max`, threads included) a model's unit may hold.
pub const MODEL_TASKS: u32 = 8192;
/// How often a unit's use is compared with its cap.
const WATCH_POLL: Duration = Duration::from_millis(500);
/// How often a container or the WSL2 VM is read.
const STATS_POLL: Duration = Duration::from_secs(10);
/// Longest wait for a stopped unit's main process to end.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// Longest wait for a runtime's `info`, `stats` or `wsl.exe` probe.
const PROBE_WAIT: Duration = Duration::from_secs(10);
/// The share of a cap, in percent, at which `near_limit` is reported.
const NEAR_PERCENT: u64 = 80;
/// Longest label a notice carries, in characters.
const LABEL_CHARS: usize = 200;
const GIB: u64 = 1 << 30;

/// What the daemon decided for model servers right now.
#[derive(Clone)]
pub struct ModelPlan {
    /// `limits.models.mode`.
    pub mode: LimitMode,
    /// The daemon's units; `None` when it could not set them up.
    pub limits: Option<Arc<Limits>>,
    /// Bytes added above the planner's estimate before a model is stopped
    /// (`limits.models.margin_mb`).
    pub margin_bytes: u64,
    /// The most a model's cap may be: the machine's memory less the watchdog's reserve; 0 for no
    /// ceiling.
    pub ceiling_bytes: u64,
}

impl std::fmt::Debug for ModelPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelPlan")
            .field("mode", &self.mode)
            .field("units", &self.limits.is_some())
            .field("margin_bytes", &self.margin_bytes)
            .field("ceiling_bytes", &self.ceiling_bytes)
            .finish()
    }
}

/// One thing a model's cap did, for the interface (`resource.limited`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelNotice {
    /// The model's server, as the notice names it (cut and cleaned).
    pub unit: String,
    pub limit: &'static str,
    pub value: u64,
    pub peak: u64,
    /// `stopped`, `refused_start`, `near_limit` or `warned`.
    pub action: &'static str,
    pub setting: String,
    pub message: String,
}

/// Where the daemon's decisions come from.
pub trait ModelCapSource: Send + Sync {
    /// The plan for the next model server.
    fn plan(&self) -> ModelPlan;
    /// Reports what a cap did.
    fn notice(&self, notice: ModelNotice);
}

static SOURCE: OnceLock<Arc<dyn ModelCapSource>> = OnceLock::new();

/// Installs the daemon's source. Only the first call counts.
pub fn install(source: Arc<dyn ModelCapSource>) {
    let _ = SOURCE.set(source);
}

/// The memory cap of a model whose planner estimate is `estimate` bytes: one and a half times
/// the estimate plus `margin`, at most `ceiling` (0 is no ceiling).
#[must_use]
pub fn model_cap(estimate: u64, margin: u64, ceiling: u64) -> u64 {
    let cap = (estimate / 2)
        .saturating_add(estimate)
        .saturating_add(margin);
    if ceiling > 0 { cap.min(ceiling) } else { cap }
}

/// What a launch does about caps.
#[derive(Debug)]
pub enum Decision {
    /// Start as before, with no unit.
    Uncapped,
    /// A unit with no caps and a crossing reported (`warn`).
    Warn { limits: Arc<Limits>, cap: u64 },
    /// A unit with the caps (`enforce`).
    Enforce { limits: Arc<Limits>, cap: u64 },
    /// `enforce` with nothing to enforce with: the server does not start.
    Refuse(String),
}

/// Decides one launch. `plan` is `None` without a source.
#[must_use]
pub fn decide(plan: Option<&ModelPlan>, estimate: u64) -> Decision {
    let Some(plan) = plan else {
        once(
            &NO_SOURCE,
            "resource caps: no cap source is installed; model servers start without caps",
        );
        return Decision::Uncapped;
    };
    match plan.mode {
        LimitMode::Off => Decision::Uncapped,
        LimitMode::Warn => match &plan.limits {
            Some(limits) => Decision::Warn {
                limits: Arc::clone(limits),
                cap: model_cap(estimate, plan.margin_bytes, plan.ceiling_bytes),
            },
            None => {
                once(
                    &NO_UNITS,
                    "resource caps: limits.models.mode is \"warn\" but the daemon has no cap units; model servers start unmeasured",
                );
                Decision::Uncapped
            }
        },
        LimitMode::Enforce => {
            let Some(limits) = &plan.limits else {
                return Decision::Refuse(
                    "limits.models.mode is \"enforce\" but the daemon has no cap units to start the server in, so it was not started; set limits.models.mode to \"warn\" or \"off\" to run it uncapped"
                        .into(),
                );
            };
            if estimate == 0 {
                return Decision::Refuse(
                    "limits.models.mode is \"enforce\" but this model has no memory estimate to size its cap from, so the server was not started; set limits.models.mode to \"warn\" or \"off\" to run it uncapped"
                        .into(),
                );
            }
            Decision::Enforce {
                limits: Arc::clone(limits),
                cap: model_cap(estimate, plan.margin_bytes, plan.ceiling_bytes),
            }
        }
    }
}

static NO_SOURCE: AtomicBool = AtomicBool::new(false);
static NO_UNITS: AtomicBool = AtomicBool::new(false);

/// Logs `message` the first time `flag` is seen.
fn once(flag: &AtomicBool, message: &str) {
    if !flag.swap(true, Ordering::Relaxed) {
        tracing::warn!("{message}");
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Memory as `16 GiB` or `512 MiB`.
#[must_use]
pub fn gib(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    if bytes >= GIB {
        if bytes.is_multiple_of(GIB) {
            format!("{} GiB", bytes / GIB)
        } else {
            format!("{:.1} GiB", bytes as f64 / GIB as f64)
        }
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

/// What stopped a unit, in words: `memory limit 12 GiB reached (peak 12.4 GiB)`.
fn what(limit: Limit, value: u64, peak: u64) -> String {
    match limit {
        Limit::Memory | Limit::SessionMemory | Limit::TotalMemory => format!(
            "memory limit {} reached (peak {:.1} GiB)",
            gib(value),
            peak as f64 / GIB as f64
        ),
        Limit::Processes | Limit::SessionProcesses | Limit::TotalProcesses => {
            format!("process limit {value} reached (peak {peak})")
        }
        Limit::Tasks => format!("task limit {value} reached (peak {peak}; threads count)"),
        Limit::Cpu => format!("cpu limit {value}% reached"),
        Limit::Unmeasured => {
            "its use could not be measured, so it was stopped rather than left unbounded".into()
        }
    }
}

fn setting(limit: Limit) -> String {
    match limit {
        Limit::Processes | Limit::Tasks => "limits.models.mode".into(),
        _ => "limits.models.margin_mb".into(),
    }
}

/// A label cut and cleaned the way notices carry labels: control characters become spaces.
fn clean(label: &str) -> String {
    label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(LABEL_CHARS)
        .collect()
}

/// Where a launch's notices go.
#[derive(Clone)]
struct Report {
    source: Option<Arc<dyn ModelCapSource>>,
    label: String,
}

impl Report {
    fn notice(&self, limit: Limit, value: u64, peak: u64, action: &'static str, message: String) {
        tracing::warn!(model = %self.label, limit = limit.as_str(), action, "resource caps: {message}");
        if let Some(source) = &self.source {
            source.notice(ModelNotice {
                unit: self.label.clone(),
                limit: limit.as_str(),
                value,
                peak,
                action,
                setting: setting(limit),
                message,
            });
        }
    }
}

enum Kind {
    Plain(Box<Command>),
    Unit(Box<UnitCommand>),
}

/// A server's command, about to start: plain, or in its unit.
pub(crate) struct Setup {
    kind: Kind,
    /// The memory cap, in `enforce` and `warn` modes.
    cap: Option<u64>,
    enforce: bool,
    /// `enforce` could not put the cap on what holds the server's memory ([`Setup::gap`]).
    unenforced: bool,
    report: Report,
}

impl Setup {
    /// Prepares `program` for the daemon's caps. `label` names the server in notices and
    /// `estimate` is the planner's memory estimate for it.
    ///
    /// # Errors
    /// `refused_start`: `enforce` with nothing to enforce with, or the unit could not be made.
    pub(crate) fn new(program: &Path, label: &str, estimate: u64) -> Result<Self, String> {
        Self::with(SOURCE.get(), program, label, estimate)
    }

    /// [`Setup::new`] for an explicit source.
    pub(crate) fn with(
        source: Option<&Arc<dyn ModelCapSource>>,
        program: &Path,
        label: &str,
        estimate: u64,
    ) -> Result<Self, String> {
        let report = Report {
            source: source.cloned(),
            label: clean(label),
        };
        let plan = source.map(|source| source.plan());
        let plain = |cap| Self {
            kind: Kind::Plain(Box::new(Command::new(program))),
            cap,
            enforce: false,
            unenforced: false,
            report: report.clone(),
        };
        let refuse = |message: String| {
            report.notice(Limit::Memory, 0, 0, "refused_start", message.clone());
            message
        };
        match decide(plan.as_ref(), estimate) {
            Decision::Uncapped => Ok(plain(None)),
            Decision::Refuse(message) => Err(refuse(message)),
            Decision::Warn { limits, cap } => {
                let spec = UnitSpec {
                    class: Class::Model,
                    // Warn mode sets no enforced limit anywhere (B3).
                    caps: Caps::default(),
                    session: None,
                    label: report.label.clone(),
                };
                match limits.command(spec, program) {
                    Ok(command) => Ok(Self {
                        kind: Kind::Unit(Box::new(command)),
                        cap: Some(cap),
                        enforce: false,
                        unenforced: false,
                        report,
                    }),
                    Err(error) => {
                        tracing::warn!(%error, "resource caps: the model's unit could not be made; it starts unmeasured");
                        Ok(plain(None))
                    }
                }
            }
            Decision::Enforce { limits, cap } => {
                let spec = UnitSpec {
                    class: Class::Model,
                    caps: Caps {
                        memory_bytes: Some(cap),
                        processes: Some(MODEL_PROCESSES),
                        tasks: Some(MODEL_TASKS),
                        cpu_percent: None,
                    },
                    session: None,
                    label: report.label.clone(),
                };
                match limits.command(spec, program) {
                    Ok(command) => Ok(Self {
                        kind: Kind::Unit(Box::new(command)),
                        cap: Some(cap),
                        enforce: true,
                        unenforced: false,
                        report,
                    }),
                    Err(error) => Err(refuse(format!(
                        "the server's cap unit could not be made ({error}), so it was not started; set limits.models.mode to \"warn\" or \"off\" to run it uncapped"
                    ))),
                }
            }
        }
    }

    /// The command to set arguments, environment and stdio on.
    pub(crate) fn command(&mut self) -> &mut Command {
        match &mut self.kind {
            Kind::Plain(command) => command,
            Kind::Unit(command) => command,
        }
    }

    /// The memory cap `enforce` mode puts on this server; `None` otherwise.
    pub(crate) fn enforced_cap(&self) -> Option<u64> {
        self.cap.filter(|_| self.enforce)
    }

    /// Reports `message` as something the cap cannot cover for this server, which is then
    /// polled against it ([`Process::poll`]) in `enforce` mode too.
    pub(crate) fn gap(&mut self, message: String) {
        self.unenforced = true;
        self.report
            .notice(Limit::Memory, self.cap.unwrap_or(0), 0, "warned", message);
    }

    /// Starts the server.
    ///
    /// # Errors
    /// The process could not be started.
    pub(crate) fn spawn(self) -> Result<Process, std::io::Error> {
        let Self {
            kind,
            cap,
            enforce,
            unenforced,
            report,
        } = self;
        match kind {
            Kind::Plain(mut command) => Ok(Process {
                kind: ProcessKind::Plain(Box::new(command.spawn()?)),
                cap: None,
                enforce,
                report,
                watchers: Vec::new(),
            }),
            Kind::Unit(command) => {
                let unit = command
                    .spawn()
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                let id = unit.id();
                let handle = unit.handle();
                let end = Arc::new(Mutex::new(None));
                let task = tokio::spawn(supervise(
                    unit,
                    Arc::clone(&end),
                    cap,
                    !enforce,
                    report.clone(),
                ));
                Ok(Process {
                    kind: ProcessKind::Unit(Capped {
                        id,
                        handle,
                        end,
                        _task: AbortOnDrop(task),
                    }),
                    cap: cap.filter(|_| !enforce || unenforced),
                    enforce,
                    report,
                    watchers: Vec::new(),
                })
            }
        }
    }
}

/// Aborts a task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Capped {
    id: u32,
    handle: UnitHandle,
    /// How the main process ended, once it has.
    end: Arc<Mutex<Option<String>>>,
    /// Owns the unit: aborting it drops the unit, which stops what is left in it.
    _task: AbortOnDrop,
}

enum ProcessKind {
    Plain(Box<Child>),
    Unit(Capped),
}

/// A running model server: a plain child, or a unit's main process.
pub(crate) struct Process {
    kind: ProcessKind,
    /// The cap a container or the WSL2 VM is compared with: in `warn` mode, and in `enforce`
    /// mode when the cap could not be put on it.
    cap: Option<u64>,
    enforce: bool,
    report: Report,
    watchers: Vec<AbortOnDrop>,
}

impl Process {
    pub(crate) fn id(&self) -> Option<u32> {
        match &self.kind {
            ProcessKind::Plain(child) => child.id(),
            ProcessKind::Unit(unit) => Some(unit.id),
        }
    }

    /// How it was started, for [`crate::ledger::record`].
    pub(crate) fn started(&self) -> crate::ledger::Started {
        match &self.kind {
            ProcessKind::Plain(_) => crate::ledger::Started::Directly,
            ProcessKind::Unit(_) => crate::ledger::Started::InUnit,
        }
    }

    /// How the process ended, once it has; `None` while it runs or when the OS cannot say.
    pub(crate) fn exit(&mut self) -> Option<String> {
        match &mut self.kind {
            ProcessKind::Plain(child) => match child.try_wait() {
                Ok(Some(status)) => Some(status.to_string()),
                Ok(None) | Err(_) => None,
            },
            ProcessKind::Unit(unit) => lock(&unit.end).clone(),
        }
    }

    /// Stops the server (and, in a unit, everything it started).
    pub(crate) async fn kill(&mut self) {
        match &mut self.kind {
            ProcessKind::Plain(child) => {
                if !matches!(child.try_wait(), Ok(Some(_)))
                    && let Err(error) = child.kill().await
                {
                    tracing::warn!(%error, "could not stop a model server");
                }
            }
            ProcessKind::Unit(unit) => {
                unit.handle.stop();
                let deadline = tokio::time::Instant::now() + STOP_WAIT;
                while lock(&unit.end).is_none() && tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
    }

    /// Polls what a container or the WSL2 VM holds (`read`, every 10 s) against the cap and
    /// reports one `warned` notice past it; nothing is stopped. Only in `warn` mode, or in
    /// `enforce` mode after [`Setup::gap`].
    pub(crate) fn poll<F>(&mut self, what_is_read: &'static str, read: F)
    where
        F: Fn() -> Pin<Box<dyn Future<Output = Option<u64>> + Send>> + Send + 'static,
    {
        let Some(cap) = self.cap else { return };
        let report = self.report.clone();
        let why = if self.enforce {
            "the cap could not be enforced on it"
        } else {
            "limits.models.mode is \"warn\""
        };
        self.watchers.push(AbortOnDrop(tokio::spawn(async move {
            loop {
                tokio::time::sleep(STATS_POLL).await;
                let Some(used) = read().await else { continue };
                if used > cap {
                    report.notice(
                        Limit::Memory,
                        cap,
                        used,
                        "warned",
                        format!(
                            "{}; {why}, so nothing was stopped ({what_is_read}).",
                            what(Limit::Memory, cap, used)
                        ),
                    );
                    return;
                }
            }
        })));
    }
}

/// Watches a unit while it lives (`near_limit` once at 80% of its memory cap; in `warn` mode
/// `warned` once past it) and records how it ended, reporting a cap that stopped it.
async fn supervise(
    mut unit: Unit,
    end: Arc<Mutex<Option<String>>>,
    cap: Option<u64>,
    warn: bool,
    report: Report,
) {
    let handle = unit.handle();
    let mut near = false;
    let mut crossed = false;
    let ending = {
        let ended = unit.ended();
        tokio::pin!(ended);
        let mut tick = tokio::time::interval(WATCH_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                ending = &mut ended => break ending,
                _ = tick.tick() => watch(&handle, cap, warn, &mut near, &mut crossed, &report),
            }
        }
    };
    let text = match ending {
        Ending::Exited(status) => status.to_string(),
        Ending::Stopped(_) => "stopped".to_owned(),
        Ending::Limited { limit, value, peak } => {
            let why = what(limit, value, peak);
            report.notice(
                limit,
                value,
                peak,
                "stopped",
                format!(
                    "the model server was stopped: {why}. The cap is sized from the planner's estimate plus limits.models.margin_mb; the model is loaded again at its next call."
                ),
            );
            format!("stopped at its cap: {why}")
        }
    };
    *lock(&end) = Some(text);
}

fn watch(
    handle: &UnitHandle,
    cap: Option<u64>,
    warn: bool,
    near: &mut bool,
    crossed: &mut bool,
    report: &Report,
) {
    let Some(cap) = cap else { return };
    let usage = handle.usage();
    let peak = usage.peak_memory_bytes.max(usage.memory_bytes);
    if warn && !*crossed && peak > cap {
        *crossed = true;
        report.notice(
            Limit::Memory,
            cap,
            peak,
            "warned",
            format!(
                "{}; limits.models.mode is \"warn\", so nothing was stopped.",
                what(Limit::Memory, cap, peak)
            ),
        );
    } else if !*near
        && !*crossed
        && usage.memory_bytes.saturating_mul(100) >= cap.saturating_mul(NEAR_PERCENT)
    {
        *near = true;
        report.notice(
            Limit::Memory,
            cap,
            usage.memory_bytes,
            "near_limit",
            format!(
                "the model server is near its memory limit: {} of {} in use ({NEAR_PERCENT}% or more)",
                gib(usage.memory_bytes),
                gib(cap)
            ),
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Containers
// ---------------------------------------------------------------------------------------------

/// The `run` flags that cap a container at `cap` bytes of memory, with no swap, and the task
/// limit.
#[must_use]
pub fn container_flags(cap: u64) -> Vec<String> {
    vec![
        format!("--memory={cap}"),
        format!("--memory-swap={cap}"),
        format!("--pids-limit={MODEL_TASKS}"),
    ]
}

/// `args` (a `docker run` command line, starting with `run`) with `flags` right after `run`.
#[must_use]
pub fn with_container_flags(args: Vec<String>, flags: &[String]) -> Vec<String> {
    let mut args = args;
    let at = usize::from(args.first().is_some_and(|arg| arg == "run"));
    args.splice(at..at, flags.iter().cloned());
    args
}

/// Whether a runtime's `info` (as JSON) says it enforces memory and process caps: Docker's
/// `MemoryLimit` and `PidsLimit`, Podman's delegated `cgroupControllers`. An answer it does not
/// give counts as yes.
#[must_use]
pub fn info_enforces(info: &serde_json::Value) -> bool {
    let flag = |key: &str| info.get(key).and_then(serde_json::Value::as_bool);
    if let (Some(memory), Some(pids)) = (flag("MemoryLimit"), flag("PidsLimit")) {
        return memory && pids;
    }
    if let Some(controllers) = info
        .pointer("/host/cgroupControllers")
        .and_then(serde_json::Value::as_array)
    {
        let has = |name: &str| controllers.iter().any(|item| item.as_str() == Some(name));
        return has("memory") && has("pids");
    }
    true
}

/// Whether `docker` (or `podman`) enforces `--memory` and `--pids-limit`: a rootless one may not.
/// One that does not answer in time is taken to.
pub(crate) async fn runtime_enforces(docker: &Path) -> bool {
    let mut command = Command::new(docker);
    command
        .args(["info", "--format", "{{json .}}"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let Ok(Ok(output)) = tokio::time::timeout(PROBE_WAIT, command.output()).await else {
        return true;
    };
    if !output.status.success() {
        return true;
    }
    serde_json::from_slice(&output.stdout).map_or(true, |info| info_enforces(&info))
}

/// Bytes from a `stats` memory figure (`12.5MiB`, `1.2GB`, `512kB`).
#[must_use]
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim() {
        "B" | "" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// A reader of what container `name` holds, for [`Process::poll`] (`docker stats`).
pub(crate) fn container_reader(
    docker: PathBuf,
    name: String,
) -> impl Fn() -> Pin<Box<dyn Future<Output = Option<u64>> + Send>> + Send + 'static {
    move || {
        let docker = docker.clone();
        let name = name.clone();
        Box::pin(async move {
            let mut command = Command::new(&docker);
            command
                .args(["stats", "--no-stream", "--format", "{{.MemUsage}}", &name])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            #[cfg(windows)]
            command.creation_flags(0x0800_0000);
            let output = tokio::time::timeout(PROBE_WAIT, command.output())
                .await
                .ok()?
                .ok()?;
            String::from_utf8_lossy(&output.stdout)
                .split('/')
                .next()
                .and_then(parse_size)
        })
    }
}

// ---------------------------------------------------------------------------------------------
// WSL2
// ---------------------------------------------------------------------------------------------

/// The memory WSL2's VM may use, from the text of a `.wslconfig` (`memory=` under `[wsl2]`), or
/// half of `host_ram` (WSL2's default) when it says nothing usable.
#[must_use]
pub fn wsl_vm_bound(wslconfig: &str, host_ram: u64) -> u64 {
    let mut in_wsl2 = false;
    for line in wslconfig.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_wsl2 = section.trim().eq_ignore_ascii_case("wsl2");
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if in_wsl2 && key.trim().eq_ignore_ascii_case("memory") {
            let value = value.split(['#', ';']).next().unwrap_or("").trim();
            if let Some(bytes) = wsl_size(value) {
                return bytes;
            }
        }
    }
    host_ram / 2
}

/// `8GB`, `8192MB`, `512M` and the like, as `.wslconfig` writes sizes (binary multiples).
fn wsl_size(text: &str) -> Option<u64> {
    let upper = text.trim().to_ascii_uppercase();
    let split = upper.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (number, unit) = upper.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim() {
        "B" => 1.0,
        "K" | "KB" => 1024.0,
        "M" | "MB" => 1024.0 * 1024.0,
        "G" | "GB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * scale) as u64)
}

/// The VM bound on this machine: its `.wslconfig` (Windows only) against the host's memory.
#[must_use]
pub fn wsl_vm_bound_here() -> Option<u64> {
    #[cfg(windows)]
    {
        let home = std::env::var_os("USERPROFILE");
        let text = home
            .and_then(|home| std::fs::read(Path::new(&home).join(".wslconfig")).ok())
            .map(|bytes| crate::wsl::decode_output(&bytes))
            .unwrap_or_default();
        let mut system = sysinfo::System::new().ok()?;
        system.refresh_memory();
        Some(wsl_vm_bound(&text, system.total_memory()))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// `args` (`-d <distro> --exec <command...>`) with the command run under `systemd-run --user
/// --scope -p MemoryMax=<cap>`.
#[must_use]
pub fn wsl_scope_args(args: Vec<String>, cap: u64) -> Vec<String> {
    let mut args = args;
    let at = args
        .iter()
        .position(|arg| arg == "--exec")
        .map_or(args.len(), |at| at + 1);
    args.splice(
        at..at,
        [
            "systemd-run".to_owned(),
            "--user".to_owned(),
            "--scope".to_owned(),
            "--quiet".to_owned(),
            "-p".to_owned(),
            format!("MemoryMax={cap}"),
        ],
    );
    args
}

/// The status text of a WSL2 server's memory: the VM's bound where no per-model cap applies.
#[must_use]
pub fn wsl_status(systemd: bool, bound: Option<u64>) -> String {
    let vm = bound.map_or_else(
        || {
            "the WSL2 VM's own memory bound (.wslconfig `memory=`, half the host's RAM by default)"
                .to_owned()
        },
        |bound| {
            format!(
                "the WSL2 VM's memory bound of {} (.wslconfig `memory=`)",
                gib(bound)
            )
        },
    );
    if systemd {
        format!("vLLM in WSL2 runs under MemoryMax inside {vm}")
    } else {
        format!(
            "this WSL2 distribution does not run systemd, so no per-model cap applies; only {vm} bounds vLLM"
        )
    }
}

/// Whether the distribution runs systemd (`/proc/1/comm`). One that does not answer counts as no.
pub(crate) async fn wsl_has_systemd(wsl: &Path, distro: &str) -> bool {
    let mut command = Command::new(wsl);
    command
        .args(["-d", distro, "--exec", "cat", "/proc/1/comm"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let Ok(Ok(output)) = tokio::time::timeout(PROBE_WAIT, command.output()).await else {
        return false;
    };
    String::from_utf8_lossy(&output.stdout).trim() == "systemd"
}

/// A reader of what the WSL2 VM holds on the host (the `vmmemWSL` process), for
/// [`Process::poll`].
pub(crate) fn vm_reader()
-> impl Fn() -> Pin<Box<dyn Future<Output = Option<u64>> + Send>> + Send + 'static {
    || {
        Box::pin(async {
            tokio::task::spawn_blocking(|| {
                let mut system = sysinfo::System::new().ok()?;
                system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
                system
                    .processes()
                    .values()
                    .filter(|process| {
                        let name = process.name().to_string_lossy().to_ascii_lowercase();
                        name == "vmmemwsl" || name == "vmmem"
                    })
                    .map(sysinfo::Process::memory)
                    .max()
            })
            .await
            .ok()
            .flatten()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    struct Fixed {
        plan: ModelPlan,
        notices: Mutex<Vec<ModelNotice>>,
    }

    impl ModelCapSource for Fixed {
        fn plan(&self) -> ModelPlan {
            self.plan.clone()
        }
        fn notice(&self, notice: ModelNotice) {
            lock(&self.notices).push(notice);
        }
    }

    fn source(mode: LimitMode, limits: Option<Arc<Limits>>) -> Arc<Fixed> {
        Arc::new(Fixed {
            plan: ModelPlan {
                mode,
                limits,
                margin_bytes: 2 * GIB,
                ceiling_bytes: 0,
            },
            notices: Mutex::default(),
        })
    }

    /// Cap units for the tests that spawn nothing. Linux needs a launcher to make them (other
    /// systems ignore it); these tests never launch through it.
    fn units() -> Arc<Limits> {
        Arc::new(
            Limits::new(imperium_limits::Config {
                launcher: Some(imperium_limits::Launcher {
                    program: "/bin/false".into(),
                    args: Vec::new(),
                }),
                ..imperium_limits::Config::default()
            })
            .expect("units"),
        )
    }

    #[test]
    fn the_cap_is_one_and_a_half_times_the_estimate_plus_the_margin() {
        assert_eq!(model_cap(8 * GIB, 2 * GIB, 0), 14 * GIB);
        assert_eq!(model_cap(8 * GIB, 2 * GIB, 10 * GIB), 10 * GIB);
        assert_eq!(model_cap(0, 2 * GIB, 0), 2 * GIB);
    }

    #[test]
    fn without_a_source_a_server_starts_uncapped() {
        assert!(matches!(decide(None, 4 * GIB), Decision::Uncapped));
    }

    #[test]
    fn off_sets_nothing_whatever_the_units() {
        let source = source(LimitMode::Off, Some(units()));
        assert!(matches!(
            decide(Some(&source.plan()), 4 * GIB),
            Decision::Uncapped
        ));
    }

    #[test]
    fn warn_measures_where_there_are_units_and_starts_unmeasured_where_there_are_none() {
        let with = source(LimitMode::Warn, Some(units()));
        let Decision::Warn { cap, .. } = decide(Some(&with.plan()), 4 * GIB) else {
            panic!("warn with units measures");
        };
        assert_eq!(cap, 8 * GIB);
        let without = source(LimitMode::Warn, None);
        assert!(matches!(
            decide(Some(&without.plan()), 4 * GIB),
            Decision::Uncapped
        ));
    }

    #[test]
    fn enforce_fails_closed_without_units_or_an_estimate() {
        let without = source(LimitMode::Enforce, None);
        let Decision::Refuse(message) = decide(Some(&without.plan()), 4 * GIB) else {
            panic!("no units must refuse");
        };
        assert!(message.contains("no cap units"), "{message}");
        let with = source(LimitMode::Enforce, Some(units()));
        let Decision::Refuse(message) = decide(Some(&with.plan()), 0) else {
            panic!("no estimate must refuse");
        };
        assert!(message.contains("no memory estimate"), "{message}");
        assert!(matches!(
            decide(Some(&with.plan()), 4 * GIB),
            Decision::Enforce { .. }
        ));
    }

    #[test]
    fn a_refused_start_is_told_and_does_not_prepare_a_command() {
        let source = source(LimitMode::Enforce, None);
        let dyn_source: Arc<dyn ModelCapSource> = source.clone();
        let error = Setup::with(Some(&dyn_source), Path::new("server"), "m", 4 * GIB)
            .err()
            .expect("refused");
        assert!(error.contains("not started"), "{error}");
        let notices = lock(&source.notices);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].action, "refused_start");
    }

    #[test]
    fn the_container_gets_its_flags_right_after_run() {
        let args: Vec<String> = ["run", "--rm", "image"].map(String::from).to_vec();
        let flags = container_flags(4 * GIB);
        let args = with_container_flags(args, &flags);
        assert_eq!(args[0], "run");
        assert_eq!(args[1], format!("--memory={}", 4 * GIB));
        assert_eq!(args[2], format!("--memory-swap={}", 4 * GIB));
        assert_eq!(args[3], format!("--pids-limit={MODEL_TASKS}"));
        assert_eq!(args[4], "--rm");
    }

    #[test]
    fn a_runtime_that_cannot_enforce_is_told_from_its_info() {
        assert!(!info_enforces(
            &serde_json::json!({"MemoryLimit": false, "PidsLimit": true})
        ));
        assert!(info_enforces(
            &serde_json::json!({"MemoryLimit": true, "PidsLimit": true})
        ));
        assert!(!info_enforces(
            &serde_json::json!({"host": {"cgroupControllers": ["cpu"]}})
        ));
        assert!(info_enforces(&serde_json::json!({})));
    }

    #[test]
    fn stats_figures_are_read() {
        assert_eq!(parse_size("1.5GiB"), Some(3 * GIB / 2));
        assert_eq!(parse_size("512MiB"), Some(512 * MIB));
        assert_eq!(parse_size("2GB"), Some(2_000_000_000));
        assert_eq!(parse_size("junk"), None);
    }

    #[test]
    fn the_wsl_vm_bound_is_read_or_half_the_host() {
        let text = "[wsl2]\nmemory=12GB\nprocessors=4\n";
        assert_eq!(wsl_vm_bound(text, 64 * GIB), 12 * GIB);
        assert_eq!(wsl_vm_bound("[wsl2]\nswap=0\n", 64 * GIB), 32 * GIB);
        assert_eq!(
            wsl_vm_bound("[experimental]\nmemory=1GB\n", 64 * GIB),
            32 * GIB
        );
        assert_eq!(
            wsl_vm_bound("[wsl2]\nmemory=4096MB # cap\n", 64 * GIB),
            4 * GIB
        );
    }

    #[test]
    fn the_wsl_status_says_which_bound_applies() {
        let with = wsl_status(true, Some(12 * GIB));
        assert!(
            with.contains("MemoryMax") && with.contains("12 GiB"),
            "{with}"
        );
        let without = wsl_status(false, Some(12 * GIB));
        assert!(
            without.contains("does not run systemd") && without.contains("12 GiB"),
            "{without}"
        );
    }

    #[test]
    fn the_wsl_serve_command_runs_in_a_scope_in_enforce_mode() {
        let args: Vec<String> = ["-d", "Ubuntu", "--exec", "env", "vllm"]
            .map(String::from)
            .to_vec();
        let wrapped = wsl_scope_args(args, 8 * GIB);
        assert_eq!(&wrapped[..3], ["-d", "Ubuntu", "--exec"]);
        assert_eq!(wrapped[3], "systemd-run");
        assert!(wrapped.contains(&format!("MemoryMax={}", 8 * GIB)));
        assert_eq!(wrapped.last().map(String::as_str), Some("vllm"));
    }

    // The runs below start real processes in units. Linux units start through the daemon's
    // launcher, which a library test does not have, so these run on Windows and macOS (the
    // decisions above, and the limits crate's own tests, cover Linux).

    /// The "model server" of the runs below: this test binary, asked to hold memory.
    #[test]
    fn hog_child() {
        let Ok(ceiling) = std::env::var("IMPERIUM_CAPS_HOG_MIB") else {
            return;
        };
        let ceiling = ceiling.parse::<usize>().unwrap_or(0) * MIB as usize;
        if ceiling == 0 {
            // Nothing to hold: end at once, as a server that exits on its own does.
            return;
        }
        let step = 16 * MIB as usize;
        let mut kept: Vec<Vec<u8>> = Vec::new();
        let mut total = 0;
        // A holding child outlives the deadline of `until`, so it is still there when checked.
        let end = std::time::Instant::now() + Duration::from_secs(180);
        while std::time::Instant::now() < end {
            if total < ceiling {
                let mut chunk = Vec::new();
                if chunk.try_reserve_exact(step).is_ok() {
                    // Nonzero bytes: every page is touched.
                    chunk.resize(step, 1);
                    kept.push(chunk);
                    total += step;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn hogging(setup: &mut Setup, mib: u64) {
        setup
            .command()
            .args([
                "--exact",
                "caps::tests::hog_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("IMPERIUM_CAPS_HOG_MIB", mib.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }

    #[cfg(not(target_os = "linux"))]
    async fn until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(value) = ready() {
                return value;
            }
            assert!(tokio::time::Instant::now() < deadline, "never happened");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn small(mode: LimitMode) -> Arc<Fixed> {
        // An estimate of 64 MiB with no margin caps the server at 96 MiB.
        let source = source(mode, Some(units()));
        Arc::new(Fixed {
            plan: ModelPlan {
                margin_bytes: 0,
                ..source.plan.clone()
            },
            notices: Mutex::default(),
        })
    }

    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn a_plain_server_is_started_and_stopped_without_a_source() {
        let exe = std::env::current_exe().expect("test binary");
        let mut setup = Setup::with(None, &exe, "m", 4 * GIB).expect("setup");
        hogging(&mut setup, 0);
        let mut process = setup.spawn().expect("spawn");
        assert!(process.id().is_some());
        process.kill().await;
        assert!(process.exit().is_some());
    }

    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn a_server_in_a_unit_ends_with_its_exit_status() {
        let source = small(LimitMode::Warn);
        let dyn_source: Arc<dyn ModelCapSource> = source.clone();
        let exe = std::env::current_exe().expect("test binary");
        let mut setup = Setup::with(Some(&dyn_source), &exe, "m", 64 * MIB).expect("setup");
        hogging(&mut setup, 0);
        let mut process = setup.spawn().expect("spawn");
        let exit = until(|| process.exit()).await;
        assert!(exit.contains('0'), "{exit}");
        assert!(lock(&source.notices).is_empty());
    }

    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn warn_reports_a_server_past_its_cap_and_stops_nothing() {
        let source = small(LimitMode::Warn);
        let dyn_source: Arc<dyn ModelCapSource> = source.clone();
        let exe = std::env::current_exe().expect("test binary");
        let mut setup = Setup::with(Some(&dyn_source), &exe, "m", 64 * MIB).expect("setup");
        // Warn mode sets no enforced limit, so the unit has no cap and the notice says so.
        assert_eq!(setup.enforced_cap(), None);
        hogging(&mut setup, 320);
        let mut process = setup.spawn().expect("spawn");
        let notice = until(|| {
            lock(&source.notices)
                .iter()
                .find(|notice| notice.action == "warned")
                .cloned()
        })
        .await;
        assert_eq!(notice.value, 96 * MIB);
        assert!(
            notice.message.contains("nothing was stopped"),
            "{}",
            notice.message
        );
        assert!(process.exit().is_none(), "warn mode stops nothing");
        process.kill().await;
    }

    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn enforce_stops_a_server_past_its_cap_and_says_why() {
        let source = small(LimitMode::Enforce);
        let dyn_source: Arc<dyn ModelCapSource> = source.clone();
        let exe = std::env::current_exe().expect("test binary");
        let mut setup = Setup::with(Some(&dyn_source), &exe, "m", 64 * MIB).expect("setup");
        assert_eq!(setup.enforced_cap(), Some(96 * MIB));
        hogging(&mut setup, 320);
        let mut process = setup.spawn().expect("spawn");
        let exit = until(|| process.exit()).await;
        assert!(
            exit.contains("stopped at its cap") && exit.contains("memory limit"),
            "{exit}"
        );
        let notices = lock(&source.notices);
        let stopped = notices
            .iter()
            .find(|notice| notice.action == "stopped")
            .expect("a stopped notice");
        assert_eq!(stopped.limit, "memory");
        assert_eq!(stopped.value, 96 * MIB);
    }

    /// What `process.rs` does for a runtime that does not enforce limits: `gap`, then `poll`.
    #[tokio::test(start_paused = true)]
    async fn enforce_still_polls_a_server_its_cap_could_not_be_put_on() {
        let source = source(LimitMode::Enforce, Some(units()));
        let dyn_source: Arc<dyn ModelCapSource> = source.clone();
        let exe = std::env::current_exe().expect("test binary");
        let mut setup = Setup::with(Some(&dyn_source), &exe, "m", 4 * GIB).expect("setup");
        setup.gap("the runtime does not enforce limits".into());
        // The test binary only lists its tests: the reader below is what is measured.
        setup.command().arg("--list").stdout(Stdio::null());
        let mut process = setup.spawn().expect("spawn");
        process.poll("docker stats", || Box::pin(async { Some(64 * GIB) }));
        tokio::time::sleep(STATS_POLL * 2).await;
        let notices = lock(&source.notices).clone();
        assert!(
            notices.iter().any(|notice| notice.action == "warned"
                && notice.peak == 64 * GIB
                && notice.message.contains("could not be enforced")),
            "{notices:?}"
        );
        process.kill().await;
    }
}
