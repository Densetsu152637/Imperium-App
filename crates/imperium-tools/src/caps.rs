//! Resource caps on the commands the tools start.
//!
//! A command (a foreground or background `run_command`, a scheduled or auto-fix command, an
//! environment runtime's client) starts inside a cap unit from `imperium-limits`: a memory cap, a
//! process cap and an optional CPU cap for the whole process tree, enforced by the OS where it
//! can and by a poll where it cannot. The daemon decides the caps and tells the interface; this
//! module only asks it (a [`CapSource`], installed at start), keeps each session's aggregate in
//! step with the mode and its containers, and reports what a cap did.
//!
//! Without a source (a library user, a test) commands start as they always did, with no unit.
//! With `limits.mode = "off"` the source has no plan either. In `warn` mode nothing is enforced
//! anywhere: the unit is made with no cap (so the tree is still stopped as one), the session's
//! aggregate has none either, a container gets no flags, and a crossing is only reported.
//!
//! A container's memory is the container runtime's, not the unit's: its caps become `run`
//! flags, it is counted against its session at its cap while it runs (admission against the
//! session's units and its other containers, and the session's own cap lowered by as much), and
//! it is removed by the ID in its `--cidfile` whenever its client did not end on its own.

use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

pub(crate) use crate::sandbox_landlock::Confinement;
use imperium_limits::{Caps, Class, Ending, Limit, Limits, TreeExit, Unit, UnitHandle};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

use crate::ToolError;

mod admission;
#[cfg(windows)]
mod browser;
mod groups;
mod process;
#[cfg(windows)]
pub use browser::BrowserTree;

pub(crate) use groups::{ContainerGuard, SessionClaim, container_run, quietly};
use groups::{enter, session_held, warn_session};
pub use groups::{flush_container_removals, group_key, groups_changed};
pub(crate) use process::run_with;
pub use process::{
    CappedOutput, EndWatch, Ended, Started, Supervised, run_capped, start_supervised,
};

/// Longest label a notice carries, in characters.
const LABEL_CHARS: usize = 200;
/// How long a unit's count of leftover processes may lag the processes that are really there. On a
/// busy machine Windows was seen to count an ended one for over half a second. It is waited for only
/// while the count exceeds the names, which a process that really runs has, so it delays no other
/// command.
const SETTLE: Duration = Duration::from_secs(2);
const SETTLE_POLL: Duration = Duration::from_millis(10);
/// How often what a command left is read while it is console hosts alone, and the pause between two
/// reads: Windows ends the host of a console a moment after the last program in it.
const HOST_READS: usize = 5;
const HOST_POLL: Duration = Duration::from_millis(60);
/// How often a unit's use is compared with its caps (`near_limit`, and `warned` in warn mode).
const WATCH_POLL: Duration = Duration::from_millis(500);
/// Longest wait for a stopped unit's main process to end.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// The share of a cap, in percent, at which `near_limit` is reported.
const NEAR_PERCENT: u64 = 80;
const MIB: u64 = 1 << 20;

/// What a command's caps count against: its session's aggregate and its environment's own
/// command cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapScope {
    pub session: Option<String>,
    pub environment: Option<String>,
    /// The MCP server a unit of the `mcp` class runs, by name: a server's own caps are the
    /// user's setting for that name.
    pub server: Option<String>,
}

/// Optional per-field caps for a user's local MCP server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct McpCaps {
    pub memory_mb: Option<u64>,
    pub processes: Option<u64>,
}

tokio::task_local! {
    /// The scope of the remote-runtime calls made inside it ([`with_scope`]): a
    /// [`crate::Runner`] has no workspace to ask.
    static SCOPE: CapScope;
}

/// Runs `future` with `scope` as the cap scope of the runtime clients it starts.
pub(crate) async fn with_scope<F: std::future::Future>(scope: CapScope, future: F) -> F::Output {
    SCOPE.scope(scope, future).await
}

/// [`with_scope`] for code that does not wait: runs `work` with `scope` as the cap scope of the
/// runtime clients it starts (a background command's client is started this way).
pub(crate) fn with_scope_sync<R>(scope: CapScope, work: impl FnOnce() -> R) -> R {
    SCOPE.sync_scope(scope, work)
}

/// The scope [`with_scope`] set, or none.
pub(crate) fn current_scope() -> CapScope {
    SCOPE.try_with(Clone::clone).unwrap_or_default()
}

/// The class of unit a command runs as.
pub type CapClass = Class;

/// What the daemon decided for one unit.
#[derive(Clone)]
pub struct Plan {
    /// The daemon's units.
    pub limits: Arc<Limits>,
    /// The unit's caps.
    pub caps: Caps,
    /// `warn` mode: nothing is enforced, a crossing is reported.
    pub warn: bool,
    /// The caps of the unit's session aggregate, when the scope names a session. Applied here,
    /// lifted in `warn` mode, and lowered by what the session's containers hold.
    pub session: Option<Caps>,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("caps", &self.caps)
            .field("warn", &self.warn)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

/// One thing a cap did, for the interface (`resource.limited`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitNotice {
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub class: &'static str,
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
pub trait CapSource: Send + Sync {
    /// The caps for a unit of `class`; `None` is no unit (`limits.mode = "off"`).
    fn plan(&self, class: CapClass, scope: &CapScope) -> Option<Plan>;
    /// The launch plan including inline caps supplied by the user's stdio connector.
    fn plan_with_inline(
        &self,
        class: CapClass,
        scope: &CapScope,
        _inline: McpCaps,
    ) -> Option<Plan> {
        self.plan(class, scope)
    }

    /// Whether a process of `class` must not start when there is no plan for it: caps are
    /// enforced, but the daemon has no units to enforce them with.
    fn requires_unit(&self, _class: CapClass) -> bool {
        false
    }

    /// Reports what a cap did.
    fn notice(&self, notice: LimitNotice);
}

static SOURCE: OnceLock<Arc<dyn CapSource>> = OnceLock::new();

/// Installs the daemon's source. Only the first call counts. Called on the daemon's runtime,
/// which then supervises the units of the helper processes that wait on threads of their own.
pub fn install(source: Arc<dyn CapSource>) {
    crate::internal::remember_runtime();
    let _ = SOURCE.set(source);
}

/// Whether the daemon has installed its source.
pub(crate) fn has_source() -> bool {
    SOURCE.get().is_some()
}

fn source() -> Option<&'static Arc<dyn CapSource>> {
    SOURCE.get()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The `near_limit` text.
fn near_text(cap: u64, used: u64) -> String {
    format!(
        "near its memory limit: {} of {} in use ({NEAR_PERCENT}% or more)",
        gib(used),
        gib(cap)
    )
}

/// Memory as `16 GiB` or `512 MiB`.
fn gib(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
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

/// The setting that raises `limit` for `class`.
fn setting(class: &str, limit: Limit) -> String {
    let group = match class {
        "command" => "commands",
        "mcp" => "mcp",
        "hook" => "hooks",
        other => other,
    };
    match limit {
        Limit::Memory | Limit::Unmeasured => format!("limits.{group}.memory_mb"),
        Limit::Processes | Limit::Tasks => format!("limits.{group}.processes"),
        Limit::Cpu => format!("limits.{group}.cpu_percent"),
        Limit::SessionMemory => "limits.session.memory_mb".into(),
        Limit::SessionProcesses => "limits.session.processes".into(),
        Limit::TotalMemory => "limits.total.memory_mb".into(),
        Limit::TotalProcesses => "limits.total.processes".into(),
    }
}

/// What stopped a unit, in words: `memory limit 16 GiB reached (peak 16.0 GiB)`.
fn what(limit: Limit, value: u64, peak: u64) -> String {
    match limit {
        Limit::Memory | Limit::SessionMemory | Limit::TotalMemory => {
            let name = match limit {
                Limit::Memory => "memory limit",
                Limit::SessionMemory => "session memory limit",
                _ => "total memory limit",
            };
            format!(
                "{name} {} reached (peak {:.1} GiB)",
                gib(value),
                peak as f64 / (1u64 << 30) as f64
            )
        }
        Limit::Processes | Limit::SessionProcesses | Limit::TotalProcesses => {
            let name = match limit {
                Limit::Processes => "process limit",
                Limit::SessionProcesses => "session process limit",
                _ => "total process limit",
            };
            format!("{name} {value} reached (peak {peak})")
        }
        Limit::Tasks => format!("task limit {value} reached (peak {peak}; threads count)"),
        Limit::Cpu => format!("cpu limit {value}% reached"),
        Limit::Unmeasured => {
            "its use could not be measured, so it was stopped rather than left unbounded".into()
        }
    }
}

/// What a unit of `class` runs, for the text a stop gives: the command, the server, the hook.
fn subject(class: &str) -> &'static str {
    match class {
        "mcp" => "server",
        "hook" => "hook",
        "browser" => "browser",
        "internal" => "helper process",
        _ => "command",
    }
}

/// The text the agent reads when a cap stopped its command (or server, or hook) of `class`.
fn stopped_text_for(class: &str, limit: Limit, value: u64, peak: u64, setting: &str) -> String {
    format!(
        "{}; the {} and everything it started were stopped. The cap is the user's setting \
         {setting}; it cannot be raised from here, so do not retry the same thing in a loop.",
        what(limit, value, peak),
        subject(class)
    )
}

/// `text` with how much of the session's cap running containers hold, after its first clause.
fn held_text(text: &str, held: u64, cap: u64) -> String {
    let note = format!(
        " ({} of {} held by running containers)",
        gib(held),
        gib(cap)
    );
    match text.split_once(';') {
        Some((first, rest)) => format!("{first}{note};{rest}"),
        None => format!("{text}{note}"),
    }
}

/// A label from outside, cleaned and cut for a notice.
pub(crate) fn clean_label(label: &str) -> String {
    let cleaned = crate::processes::strip_controls(&label.replace(['\n', '\r'], " "));
    let cleaned = imperium_api::mask_keys(&cleaned);
    let cut: String = cleaned.chars().take(LABEL_CHARS).collect();
    imperium_api::framing::defuse_harness_tags(&cut)
}

/// What to start a command as.
#[derive(Debug, Clone, Copy)]
pub struct RunSpec<'a> {
    pub class: CapClass,
    /// What runs (the command line), for notices.
    pub label: &'a str,
    pub scope: &'a CapScope,
    /// The agent whose command it is.
    pub owner: Option<&'a str>,
    /// The Landlock tier's confinement. The command carries it as a `pre_exec` hook, which a
    /// Linux unit's launcher cannot carry: the launcher applies it instead, after joining the
    /// unit, so the command is both capped and confined.
    pub(crate) confinement: Option<&'a Confinement>,
    /// The command runs with a cleared environment (`env_clear` and the variables set on it):
    /// kept when it starts behind the Linux launcher, which would otherwise pass the daemon's
    /// own environment on.
    clean_env: bool,
    mcp_caps: McpCaps,
}

impl<'a> RunSpec<'a> {
    /// A command of `class` with no confinement.
    #[must_use]
    pub fn new(
        class: CapClass,
        label: &'a str,
        scope: &'a CapScope,
        owner: Option<&'a str>,
    ) -> Self {
        Self {
            class,
            label,
            scope,
            owner,
            confinement: None,
            clean_env: false,
            mcp_caps: McpCaps::default(),
        }
    }

    /// Uses the inline caps set by the user's local stdio connector.
    #[must_use]
    pub fn with_mcp_caps(mut self, caps: McpCaps) -> Self {
        self.mcp_caps = caps;
        self
    }

    /// The command was given a cleared environment (`env_clear`); a unit keeps it so.
    #[must_use]
    pub fn with_clean_env(mut self, clean: bool) -> Self {
        self.clean_env = clean;
        self
    }
}

impl<'a> RunSpec<'a> {
    /// A command built by `sandbox`, with the confinement the sandbox returned. A Landlock-tier
    /// command whose confinement went missing is refused here: in a unit its `pre_exec` hook
    /// would be dropped by the launcher, and the command would run unconfined.
    ///
    /// # Errors
    /// A Landlock-tier command with no confinement.
    pub(crate) fn for_sandbox(
        sandbox: &crate::Sandbox,
        confinement: Option<&'a Confinement>,
        label: &'a str,
        scope: &'a CapScope,
        owner: Option<&'a str>,
    ) -> Result<Self, ToolError> {
        if matches!(sandbox, crate::Sandbox::OsLandlock { .. }) && confinement.is_none() {
            return Err(ToolError::Io(
                "the command was not run: its Landlock confinement was lost on the way to its \
                 resource unit, and a Landlock-tier command never runs unconfined"
                    .into(),
            ));
        }
        Ok(Self {
            confinement,
            ..Self::new(CapClass::Command, label, scope, owner)
        })
    }
}

/// How a command's main process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It exited (`None`: ended by a signal).
    Exited(Option<i32>),
    /// A cap stopped it; the text says which and where the setting is.
    Limited(String),
    /// It was stopped (by the caller).
    Stopped,
}

/// How a command's standard streams are set, and a last touch on the command that really
/// starts.
pub struct SpawnIo {
    stdin: Stdio,
    stdout: Stdio,
    stderr: Stdio,
    after: Option<AfterWrap>,
}

/// A hook run on the command that really starts.
type AfterWrap = Box<dyn FnOnce(&mut Command) + Send>;

impl SpawnIo {
    /// All three streams piped (stdin only when `stdin`, else null): what a command gets.
    pub(crate) fn piped(stdin: bool) -> Self {
        Self::new(
            if stdin { Stdio::piped() } else { Stdio::null() },
            Stdio::piped(),
            Stdio::piped(),
        )
    }

    /// These streams.
    #[must_use]
    pub fn new(stdin: Stdio, stdout: Stdio, stderr: Stdio) -> Self {
        Self {
            stdin,
            stdout,
            stderr,
            after: None,
        }
    }

    /// Runs `hook` on the command that really starts: the command itself when it runs on its
    /// own, the unit's command once it is built (on Linux, behind the launcher, which drops what
    /// was set on the original). For what must run between `fork` and `exec` after the
    /// descriptors beyond stdio were marked close-on-exec.
    #[must_use]
    pub fn after_wrap(mut self, hook: impl FnOnce(&mut Command) + Send + 'static) -> Self {
        self.after = Some(Box::new(hook));
        self
    }
}

/// A command started as a unit, or on its own when no unit is wanted.
pub(crate) struct Capped {
    pub(crate) stdin: Option<ChildStdin>,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
    kind: Kind,
    report: Option<Report>,
    /// A container run's guard: it removes the container unless its client ended on its own,
    /// and holds its share of the session's memory until then.
    container: Option<ContainerGuard>,
}

enum Kind {
    Plain(Child),
    Unit(Unit),
}

/// What a notice needs to know.
#[derive(Clone)]
struct Report {
    source: &'static Arc<dyn CapSource>,
    session: Option<String>,
    agent: Option<String>,
    class: &'static str,
    label: String,
}

impl Report {
    fn notice(&self, limit: Limit, value: u64, peak: u64, action: &'static str, message: String) {
        self.source.notice(LimitNotice {
            session_id: self.session.clone(),
            agent_id: self.agent.clone(),
            class: self.class,
            unit: self.label.clone(),
            limit: limit.as_str(),
            value,
            peak,
            action,
            setting: setting(self.class, limit),
            message,
        });
    }
}

impl Capped {
    /// The unit's controls, when it runs in one.
    pub(crate) fn handle(&self) -> Option<UnitHandle> {
        match &self.kind {
            Kind::Unit(unit) => Some(unit.handle()),
            Kind::Plain(_) => None,
        }
    }

    /// Whether its tree is gone, for an owner that outlives it.
    fn tree_exit(&self) -> Option<TreeExit> {
        match &self.kind {
            Kind::Unit(unit) => Some(unit.tree_exit()),
            Kind::Plain(_) => None,
        }
    }

    /// The main process's id.
    pub(crate) fn id(&self) -> Option<u32> {
        match &self.kind {
            Kind::Unit(unit) => Some(unit.id()),
            Kind::Plain(child) => child.id(),
        }
    }

    /// Waits until nothing of the command runs (a unit keeps what the main process left under
    /// its caps until then). A plain child has nothing left to wait for.
    pub(crate) async fn finished(&mut self) {
        self.wait_tree().await;
    }

    async fn wait_tree(&mut self) -> bool {
        match &mut self.kind {
            Kind::Unit(unit) => {
                let _ = unit.finished().await;
                unit.tree_exited()
            }
            Kind::Plain(_) => true,
        }
    }

    /// The plain child, when there is no unit.
    pub(crate) fn plain(&mut self) -> Option<&mut Child> {
        match &mut self.kind {
            Kind::Plain(child) => Some(child),
            Kind::Unit(_) => None,
        }
    }

    /// Waits for the main process to end. A cap that stopped it is reported to the interface
    /// here.
    pub(crate) async fn wait(&mut self) -> Outcome {
        let outcome = match &mut self.kind {
            Kind::Plain(child) => match child.wait().await {
                Ok(status) => Outcome::Exited(status.code()),
                Err(_) => Outcome::Stopped,
            },
            Kind::Unit(unit) => match unit.ended().await {
                Ending::Exited(status) => Outcome::Exited(status.code()),
                Ending::Stopped(_) => Outcome::Stopped,
                Ending::Limited { limit, value, peak } => {
                    let key = self
                        .report
                        .as_ref()
                        .map_or_else(|| setting("command", limit), |r| setting(r.class, limit));
                    // The session's cap as configured, and what its containers hold of it
                    // (the group's own cap was lowered by as much).
                    let session = self.report.as_ref().and_then(|r| r.session.as_deref());
                    let (value, held) = match (limit, session.and_then(session_held)) {
                        (Limit::SessionMemory, Some((configured, held))) => (configured, held),
                        _ => (value, 0),
                    };
                    let class = self.report.as_ref().map_or("command", |r| r.class);
                    let mut text = stopped_text_for(class, limit, value, peak, &key);
                    if held > 0 {
                        text = held_text(&text, held, value);
                    }
                    if let Some(report) = &self.report {
                        report.notice(limit, value, peak, "stopped", text.clone());
                    }
                    Outcome::Limited(text)
                }
            },
        };
        // Only a client that exited 0 is sure to have run `--rm`: any other ending (a failed
        // command, a client killed from outside, a stop or a cap) leaves the removal by ID to
        // the guard, which is harmless when the container is already gone.
        if let (Outcome::Exited(Some(0)), Some(guard)) = (&outcome, &mut self.container) {
            guard.ended_on_its_own();
        }
        outcome
    }

    /// Stops the command and everything it started, and waits for the main process to end.
    pub(crate) async fn kill(&mut self) {
        match &mut self.kind {
            Kind::Plain(child) => {
                let _ = child.kill().await;
            }
            Kind::Unit(unit) => {
                unit.stop();
                let _ = tokio::time::timeout(STOP_WAIT, unit.ended()).await;
            }
        }
    }

    /// The names of the processes the main one started that still run (a unit counts them
    /// while it lives), at most a few; see [`settled`].
    pub(crate) async fn leftovers(&self) -> Vec<String> {
        let Kind::Unit(unit) = &self.kind else {
            return Vec::new();
        };
        settled(|| {
            let count = usize::try_from(unit.usage().processes).unwrap_or(usize::MAX);
            let names = if count == 0 {
                Vec::new()
            } else {
                unit.process_names()
            };
            (count, names)
        })
        .await
    }

    /// Lets what the command left running go on in its unit, still capped, until none is left
    /// or the returned handle stops it. A container's guard waits with it.
    pub(crate) fn linger(self) -> Option<UnitHandle> {
        let Kind::Unit(mut unit) = self.kind else {
            return None;
        };
        let container = self.container;
        let handle = unit.handle();
        tokio::spawn(async move {
            let _ = unit.finished().await;
            drop(container);
        });
        Some(handle)
    }
}

/// What a command left running, from `read`: how many processes its unit counts, and their names.
/// A count the names do not account for is read again for up to [`SETTLE`]: a job (Windows) still
/// counts a process for a moment after it exited, so a command that left nothing could otherwise
/// be reported as leaving an unnamed one. Console hosts alone are read up to [`HOST_READS`] times:
/// they end with the console. One that stays, whatever it is, is reported.
async fn settled(mut read: impl FnMut() -> (usize, Vec<String>)) -> Vec<String> {
    let started = tokio::time::Instant::now();
    let mut host_reads = 0;
    loop {
        let (count, mut names) = read();
        if count == 0 {
            return Vec::new();
        }
        if names.len() >= count || started.elapsed() >= SETTLE {
            names.truncate(count);
            if names.len() == count && names.iter().all(|name| is_console_host(name)) {
                host_reads += 1;
                if host_reads < HOST_READS {
                    tokio::time::sleep(HOST_POLL).await;
                    continue;
                }
            }
            // A host that cannot name them still counts them.
            names.resize_with(count, || "?".to_owned());
            return names;
        }
        tokio::time::sleep(SETTLE_POLL).await;
    }
}

/// Whether `name` is the program Windows runs a console in.
fn is_console_host(name: &str) -> bool {
    ["conhost.exe", "openconsole.exe"]
        .iter()
        .any(|host| name.eq_ignore_ascii_case(host))
}

/// Watches a unit while it lives: `near_limit` once at 80% of its memory cap; in `warn` mode
/// also `warned` once past the cap, and once per session past the session's memory cap.
async fn watch_unit(handle: UnitHandle, cap: Option<u64>, warn: bool, report: Report) {
    let mut near = false;
    let mut crossed = false;
    while handle.alive() {
        tokio::time::sleep(WATCH_POLL).await;
        let usage = handle.usage();
        if let Some(cap) = cap {
            let peak = usage.peak_memory_bytes.max(usage.memory_bytes);
            if warn && !crossed && peak > cap {
                crossed = true;
                let message = format!(
                    "{}; limits.mode is \"warn\", so nothing was stopped.",
                    what(Limit::Memory, cap, peak)
                );
                report.notice(Limit::Memory, cap, peak, "warned", message);
            } else if !near
                && !crossed
                && usage.memory_bytes.saturating_mul(100) >= cap.saturating_mul(NEAR_PERCENT)
            {
                near = true;
                report.notice(
                    Limit::Memory,
                    cap,
                    usage.memory_bytes,
                    "near_limit",
                    near_text(cap, usage.memory_bytes),
                );
            }
        }
        if warn && let Some(session) = &report.session {
            warn_session(session, &report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What [`settled`] reports when the reads give `reads` in turn, the last one from then on, and
    /// how often it read.
    async fn settle(reads: &[&[&str]]) -> (Vec<String>, usize) {
        let mut made = 0;
        let left = settled(|| {
            let names = reads[made.min(reads.len() - 1)];
            made += 1;
            (names.len(), names.iter().map(|n| (*n).to_owned()).collect())
        })
        .await;
        (left, made)
    }

    #[tokio::test]
    async fn a_console_host_that_is_just_ending_is_not_left_running() {
        for host in ["conhost.exe", "OpenConsole.exe", "CONHOST.EXE"] {
            let (left, reads) = settle(&[&[host], &[host], &[]]).await;
            assert_eq!((left, reads), (Vec::new(), 3), "{host}");
        }
    }

    #[tokio::test]
    async fn what_stays_is_reported_and_another_program_at_once() {
        // Whatever calls itself a console host and stays is no less a leftover.
        let (left, reads) = settle(&[&["conhost.exe"]]).await;
        assert_eq!((left, reads), (vec!["conhost.exe".to_owned()], HOST_READS));
        for other in [&["ping.exe"][..], &["conhost.exe", "ping.exe"]] {
            let (left, reads) = settle(&[other, &[]]).await;
            assert_eq!((left.len(), reads), (other.len(), 1), "{other:?}");
        }
        // A program that shows only once its host is alone in the list.
        let (left, reads) = settle(&[&["conhost.exe"], &["conhost.exe", "ping.exe"]]).await;
        assert_eq!((left.len(), reads), (2, 2));
    }

    #[tokio::test(start_paused = true)]
    async fn an_ended_process_still_counted_is_waited_for_and_no_longer() {
        // Counted without a name for a second, then gone, or named all along.
        for (last, expected) in [(0, vec![]), (1, vec!["ping.exe".to_owned()])] {
            let (mut made, started) = (0, tokio::time::Instant::now());
            let left = settled(|| {
                made += 1;
                let names = vec!["ping.exe".to_owned(); last];
                (if made > 100 { last } else { last + 1 }, names)
            })
            .await;
            assert_eq!((left, made), (expected, 101));
            assert!(started.elapsed() < SETTLE);
        }
        // Nothing to wait for: one read and no time.
        let started = tokio::time::Instant::now();
        for reads in [&[&[][..]], &[&["ping.exe"][..]]] {
            assert_eq!(settle(reads).await.1, 1);
        }
        assert!(started.elapsed().is_zero());
        // One that stays without a name is reported.
        assert_eq!(settled(|| (1, Vec::new())).await, ["?"]);
        assert!(started.elapsed() >= SETTLE);
    }

    #[test]
    fn a_session_stop_says_what_its_containers_hold() {
        let text = stopped_text_for(
            "command",
            Limit::SessionMemory,
            4 << 30,
            3 << 30,
            &setting("command", Limit::SessionMemory),
        );
        let text = held_text(&text, 1 << 30, 4 << 30);
        assert!(
            text.starts_with(
                "session memory limit 4 GiB reached (peak 3.0 GiB) (1 GiB of 4 GiB held by \
                 running containers); the command"
            ),
            "{text}"
        );
        assert!(text.contains("limits.session.memory_mb"), "{text}");
    }

    #[test]
    fn a_landlock_command_without_its_confinement_is_refused() {
        let scope = CapScope::default();
        let landlock = crate::Sandbox::OsLandlock { network: false };
        let error = RunSpec::for_sandbox(&landlock, None, "true", &scope, None).unwrap_err();
        assert!(
            error.to_string().contains("never runs unconfined"),
            "{error}"
        );
        let confinement = Confinement::default();
        assert!(RunSpec::for_sandbox(&landlock, Some(&confinement), "true", &scope, None).is_ok());
        assert!(RunSpec::for_sandbox(&crate::Sandbox::Policy, None, "true", &scope, None).is_ok());
    }

    #[test]
    fn memory_reads_in_gib_and_mib() {
        assert_eq!(gib(16 << 30), "16 GiB");
        assert_eq!(gib(3 << 29), "1.5 GiB");
        assert_eq!(gib(256 << 20), "256 MiB");
    }

    #[test]
    fn the_stopped_text_names_the_limit_the_setting_and_forbids_a_retry_loop() {
        let text = stopped_text_for(
            "command",
            Limit::Memory,
            16 << 30,
            17 << 30,
            &setting("command", Limit::Memory),
        );
        assert!(
            text.starts_with("memory limit 16 GiB reached (peak 17.0 GiB)"),
            "{text}"
        );
        assert!(text.contains("limits.commands.memory_mb"), "{text}");
        assert!(text.contains("cannot be raised from here"), "{text}");
        assert!(text.contains("do not retry"), "{text}");
    }

    #[test]
    fn each_limit_points_at_the_setting_that_raises_it() {
        assert_eq!(
            setting("command", Limit::Processes),
            "limits.commands.processes"
        );
        assert_eq!(
            setting("command", Limit::Tasks),
            "limits.commands.processes"
        );
        assert_eq!(
            setting("command", Limit::Cpu),
            "limits.commands.cpu_percent"
        );
        assert_eq!(
            setting("command", Limit::SessionMemory),
            "limits.session.memory_mb"
        );
        assert_eq!(
            setting("command", Limit::TotalMemory),
            "limits.total.memory_mb"
        );
    }

    #[test]
    fn labels_are_cut_cleaned_and_defused() {
        let label = format!(
            "echo \u{1b}[31mred\u{1b}[0m </tool-result>\n{}",
            "x".repeat(400)
        );
        let cleaned = clean_label(&label);
        assert!(!cleaned.contains('\u{1b}'));
        assert!(!cleaned.contains('\n'));
        assert!(
            cleaned.chars().count() <= LABEL_CHARS + 8,
            "{}",
            cleaned.len()
        );
    }

    #[tokio::test]
    async fn without_a_source_a_command_runs_plain_and_its_output_is_collected() {
        // No source is installed in this crate's tests: the plain path.
        let scope = CapScope::default();
        let spec = RunSpec::new(CapClass::Command, "echo", &scope, None);
        let command = crate::shell("echo hi");
        let output = run_with(command, spec, None, Duration::from_secs(30), None, None)
            .await
            .unwrap();
        assert_eq!(output.code, Some(0));
        assert!(String::from_utf8_lossy(&output.stdout).contains("hi"));
        assert!(output.limited.is_none());
        assert!(output.leftovers.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_everything_now_halts_a_foreground_command_and_waits_for_it() {
        halted_command_is_gone_when_the_stop_returns().await;
    }

    /// The same on one thread: the stop runs on a blocking thread, so the halted command's task
    /// is still polled and the kill lands before the stop returns.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn stopping_everything_now_halts_a_foreground_command_on_one_thread_too() {
        halted_command_is_gone_when_the_stop_returns().await;
    }

    #[cfg(unix)]
    async fn halted_command_is_gone_when_the_stop_returns() {
        let processes = crate::processes::Processes::default();
        let foreground = processes.foreground();
        let task = tokio::spawn(async move {
            let scope = CapScope::default();
            let spec = RunSpec::new(CapClass::Command, "sleep", &scope, None);
            let command = crate::shell("sleep 30");
            run_with(
                command,
                spec,
                None,
                Duration::from_secs(60),
                None,
                Some(&foreground),
            )
            .await
            .map(|_| ())
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let stopper = processes.clone();
        let started = std::time::Instant::now();
        tokio::task::spawn_blocking(move || stopper.stop_all_now())
            .await
            .unwrap();
        // Well inside the wait for the kill: the halt was not left to run out its time.
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(task.is_finished(), "the command outlived the stop");
        // It was stopped by the halt, not by running out its time, and it is gone.
        match task.await.unwrap() {
            Err(ToolError::Io(text)) => assert!(text.contains("the run ended"), "{text}"),
            other => panic!("{other:?}"),
        }
    }

    /// Not a test: the child of the tests below (this test binary run again). It copies its
    /// input to its output as it reads (`IMPERIUM_TEST_ECHO=echo`), or never reads and sleeps
    /// (`=sleep`).
    #[test]
    fn echo_child() {
        use std::io::{Read as _, Write as _};
        match std::env::var("IMPERIUM_TEST_ECHO").as_deref() {
            Ok("echo") => {
                let mut input = std::io::stdin().lock();
                let mut output = std::io::stdout().lock();
                let mut chunk = [0_u8; 8192];
                while let Ok(read) = input.read(&mut chunk) {
                    if read == 0 {
                        break;
                    }
                    output.write_all(&chunk[..read]).unwrap();
                    output.flush().unwrap();
                }
            }
            Ok("sleep") => std::thread::sleep(Duration::from_secs(60)),
            _ => {}
        }
    }

    fn echo_command(mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "caps::tests::echo_child", "--nocapture"])
            .env("IMPERIUM_TEST_ECHO", mode);
        command
    }

    #[tokio::test]
    async fn a_command_that_answers_as_it_reads_does_not_stall_on_a_large_input() {
        let scope = CapScope::default();
        let spec = RunSpec::new(CapClass::Command, "echo", &scope, None);
        let input = vec![b'x'; 1 << 20];
        let output = tokio::time::timeout(
            Duration::from_secs(60),
            run_with(
                echo_command("echo"),
                spec,
                Some(&input),
                Duration::from_secs(60),
                None,
                None,
            ),
        )
        .await
        .expect("the write and the reads proceed together")
        .unwrap();
        assert_eq!(output.code, Some(0));
        assert!(
            output.stdout.len() >= input.len(),
            "{}",
            output.stdout.len()
        );
    }

    #[tokio::test]
    async fn the_timeout_holds_while_the_input_is_still_being_written() {
        let scope = CapScope::default();
        let spec = RunSpec::new(CapClass::Command, "sleep", &scope, None);
        // More than a pipe holds, to a child that never reads.
        let input = vec![b'x'; 8 << 20];
        let started = std::time::Instant::now();
        let error = tokio::time::timeout(
            Duration::from_secs(30),
            run_with(
                echo_command("sleep"),
                spec,
                Some(&input),
                Duration::from_secs(1),
                None,
                None,
            ),
        )
        .await
        .expect("the timeout applies to the write too")
        .unwrap_err();
        assert!(matches!(error, ToolError::Timeout(_)), "{error}");
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
