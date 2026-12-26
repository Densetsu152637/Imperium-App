//! Session aggregates and the container reservations that lower them.

use std::collections::HashMap;
use std::path::PathBuf;

use super::*;

const STATS_POLL: Duration = Duration::from_secs(10);
const INFO_WAIT: Duration = Duration::from_secs(10);

/// A session's aggregate as this module keeps it.
struct Group {
    limits: Arc<Limits>,
    /// The name of its job or cgroup in `limits`: the session's id and its owner's claim
    /// ([`SessionClaim`]), so a session loaded again gets a group of its own, which nothing done
    /// to the old one (an asynchronous kill and removal) can reach.
    key: String,
    /// Keys of earlier owners' groups, removed when the session's current owner goes away (or
    /// at once when their own owner does).
    retired: Vec<String>,
    /// The caps the settings give it.
    caps: Caps,
    warn: bool,
    /// What the session's job or cgroup carries now (`None`: not set yet, or it failed).
    applied: Option<Caps>,
    /// Memory the session's running containers hold (their caps).
    reserved: u64,
    /// A warn-mode crossing of the session's memory cap was reported.
    warned: bool,
}

impl Group {
    /// The caps the session's job or cgroup should carry: none in `warn` mode, and the memory
    /// its containers hold taken off its memory cap (their memory is not in it).
    fn wanted(&self) -> Caps {
        if self.warn {
            return Caps::default();
        }
        let mut caps = self.caps;
        caps.memory_bytes = caps
            .memory_bytes
            .map(|bytes| bytes.saturating_sub(self.reserved).max(MIB));
        caps
    }

    /// Applies [`Group::wanted`] when it changed. A failure leaves it to the next command.
    fn sync(&mut self) {
        let wanted = self.wanted();
        if self.applied == Some(wanted) {
            return;
        }
        self.applied = self
            .limits
            .set_session(&self.key, wanted)
            .ok()
            .map(|()| wanted);
    }
}

/// The sessions whose aggregates commands have used.
fn groups() -> &'static Mutex<HashMap<String, Group>> {
    static GROUPS: OnceLock<Mutex<HashMap<String, Group>>> = OnceLock::new();
    GROUPS.get_or_init(Mutex::default)
}

/// The name `session`'s group has in the units' host: the session's id and its current owner's
/// claim, or the bare id when no owner has claimed it (a scheduled command has no session at
/// all; a library user may have no owner).
pub fn group_key(session: &str) -> String {
    match lock(claims()).get(session) {
        Some(token) => format!("{session}-{token}"),
        None => session.to_owned(),
    }
}

/// Brings `session`'s aggregate in line with `plan` (its caps and the mode) before a unit of it
/// starts, and returns the name its group has in the units' host.
pub(super) fn enter(plan: &Plan, session: &str) -> String {
    // Lock order: claims, then groups (released before groups is taken here).
    let key = group_key(session);
    let mut table = lock(groups());
    let group = table.entry(session.to_owned()).or_insert_with(|| Group {
        limits: Arc::clone(&plan.limits),
        key: key.clone(),
        retired: Vec::new(),
        caps: Caps::default(),
        warn: plan.warn,
        applied: None,
        reserved: 0,
        warned: false,
    });
    if !Arc::ptr_eq(&group.limits, &plan.limits) {
        group.limits = Arc::clone(&plan.limits);
        group.applied = None;
    }
    if group.key != key {
        // Loaded again: a group of its own; the old one goes with its owner.
        let old = std::mem::replace(&mut group.key, key.clone());
        group.retired.push(old);
        group.applied = None;
        group.warned = false;
    }
    group.caps = plan.session.unwrap_or_default();
    group.warn = plan.warn;
    group.sync();
    key
}

/// `limits.mode` or the session caps changed while the daemon ran: every session's aggregate
/// is set again at once (lifted in `warn` mode, restored when it ends), not only at its next
/// command.
pub fn groups_changed(warn: bool, session: Caps) {
    let mut table = lock(groups());
    for group in table.values_mut() {
        group.warn = warn;
        group.caps = session;
        if !warn {
            group.warned = false;
        }
        group.sync();
    }
}

/// Which owner (a session's background-process table) holds each session's aggregate. A
/// session that is unloaded and loaded again gets a new table, which claims the aggregate anew:
/// the old table going away later must not tear down the group the new one uses.
fn claims() -> &'static Mutex<HashMap<String, u64>> {
    static CLAIMS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    CLAIMS.get_or_init(Mutex::default)
}

/// One owner's hold on a session's aggregate. Dropping it ends the session's aggregate (its
/// job or cgroup is removed, and what is left in it stopped), unless a newer owner has claimed
/// the session since.
#[derive(Debug)]
pub(crate) struct SessionClaim {
    session: String,
    token: u64,
}

impl SessionClaim {
    /// Claims `session`'s aggregate for a new owner, superseding any earlier claim.
    pub(crate) fn new(session: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lock(claims()).insert(session.to_owned(), token);
        Self {
            session: session.to_owned(),
            token,
        }
    }

    pub(crate) fn session(&self) -> &str {
        &self.session
    }
}

impl Drop for SessionClaim {
    fn drop(&mut self) {
        // Held throughout, so no new claim (and no new group key) can come between the check
        // and the removal. Lock order: claims, then groups.
        let mut claims = lock(claims());
        let current = claims.get(&self.session) == Some(&self.token);
        let mine = format!("{}-{}", self.session, self.token);
        let mut groups = lock(groups());
        if current {
            claims.remove(&self.session);
            if let Some(group) = groups.remove(&self.session) {
                group.limits.remove_session(&group.key);
                for old in &group.retired {
                    group.limits.remove_session(old);
                }
            }
        } else if let Some(group) = groups.get_mut(&self.session)
            && let Some(at) = group.retired.iter().position(|old| *old == mine)
        {
            // A newer owner holds the session: only this owner's own old group goes.
            group.retired.remove(at);
            group.limits.remove_session(&mine);
        }
    }
}

/// A running container's share of its session's memory, released when it is dropped.
#[derive(Debug)]
pub(crate) struct Reservation {
    session: String,
    bytes: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut table = lock(groups());
        if let Some(group) = table.get_mut(&self.session) {
            group.reserved = group.reserved.saturating_sub(self.bytes);
            group.sync();
        }
    }
}

/// One container run: its `run` flags (the caps, unless they are not enforced, and the
/// `--cidfile`) and what removes it afterwards.
#[derive(Debug)]
pub(crate) struct ContainerRun {
    pub(crate) flags: Vec<String>,
    /// The runtime cannot enforce the caps (a rootless runtime without a delegated cgroup): the
    /// flags were dropped and the container is polled instead.
    pub(crate) unenforced: bool,
    pub(crate) guard: ContainerGuard,
}

/// Removes a container by the ID its run wrote, unless its client ended on its own (`--rm` then
/// removed it), and only then gives back its session's memory. Dropping it does both, in the
/// background.
#[derive(Debug)]
pub(crate) struct ContainerGuard {
    runtime: String,
    cidfile: PathBuf,
    /// Its client did not end on its own (a timeout, a cap, a stop): remove the container.
    remove: bool,
    reservation: Option<Reservation>,
    poll: Option<tokio::task::JoinHandle<()>>,
}

impl ContainerGuard {
    /// The file its run writes the container's ID to.
    pub(crate) fn cidfile(&self) -> &std::path::Path {
        &self.cidfile
    }

    /// The client exited 0: `--rm` removed the container.
    pub(crate) fn ended_on_its_own(&mut self) {
        self.remove = false;
    }

    /// The container's ID, once its run has written it.
    fn id(cidfile: &std::path::Path) -> Option<String> {
        let id = std::fs::read_to_string(cidfile).ok()?;
        let id = id.trim();
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then(|| id.to_owned())
    }
}

impl Drop for ContainerGuard {
    fn drop(&mut self) {
        if let Some(poll) = self.poll.take() {
            poll.abort();
        }
        let runtime = std::mem::take(&mut self.runtime);
        let cidfile = std::mem::take(&mut self.cidfile);
        let remove = self.remove;
        let reservation = self.reservation.take();
        let clean = move || {
            if remove && let Some(id) = Self::id(&cidfile) {
                quietly(&runtime, &["rm", "-f", &id]);
            }
            let _ = std::fs::remove_file(&cidfile);
            // Held until the container is gone.
            drop(reservation);
        };
        // Without a thread nothing is removed, and the memory is given back now.
        if let Ok(handle) = std::thread::Builder::new()
            .name("imperium-container-rm".into())
            .spawn(clean)
        {
            let mut pending = lock(pending_removals());
            pending.retain(|handle| !handle.is_finished());
            pending.push(handle);
        }
    }
}

/// Container removals still running in the background.
fn pending_removals() -> &'static Mutex<Vec<std::thread::JoinHandle<()>>> {
    static PENDING: OnceLock<Mutex<Vec<std::thread::JoinHandle<()>>>> = OnceLock::new();
    PENDING.get_or_init(Mutex::default)
}

/// Waits up to `bound` for the container removals still running (the daemon shutting down), and
/// then removes this daemon's container ID folder. Returns how many were still running.
pub fn flush_container_removals(bound: Duration) -> usize {
    let deadline = std::time::Instant::now() + bound;
    let mut pending = std::mem::take(&mut *lock(pending_removals()));
    while !pending.is_empty() && std::time::Instant::now() < deadline {
        pending.retain(|handle| !handle.is_finished());
        std::thread::sleep(Duration::from_millis(20));
    }
    pending.retain(|handle| !handle.is_finished());
    if pending.is_empty()
        && let Some(folder) = lock(&CID_FOLDER).take()
    {
        let _ = std::fs::remove_dir_all(folder);
    }
    pending.len()
}

/// Runs a short helper program and waits for it, ignoring its output.
pub(crate) fn quietly(program: &str, args: &[&str]) -> bool {
    std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// This daemon's folder for container ID files, once made.
static CID_FOLDER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// This daemon's folder for container ID files: a fresh one with a random name, private to the
/// user (0700 on Unix), under `$XDG_RUNTIME_DIR` or the temporary folder. A failure is not kept:
/// the next container run tries again.
fn cid_folder() -> Result<PathBuf, ToolError> {
    let mut folder = lock(&CID_FOLDER);
    if let Some(path) = folder.as_ref() {
        return Ok(path.clone());
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let made = tempfile::Builder::new()
        .prefix("imperium-cid-")
        .tempdir_in(&base)
        .map_err(|error| {
            ToolError::Io(format!(
                "cannot make the container ID folder in {}: {error}",
                base.display()
            ))
        })?
        .keep();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&made, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| ToolError::Io(format!("cannot make {} private: {error}", made.display())),
        )?;
    }
    *folder = Some(made.clone());
    Ok(made)
}

/// A fresh `--cidfile` path in [`cid_folder`]: the runtime refuses one that exists.
fn cidfile() -> Result<PathBuf, ToolError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(cid_folder()?.join(format!("run-{serial}.cid")))
}

/// Whether a container runtime's `info` (as JSON) says it enforces memory and process caps:
/// Docker's `MemoryLimit` and `PidsLimit`, Podman's delegated `cgroupControllers`. An answer it
/// does not give counts as yes.
fn info_enforces(info: &serde_json::Value) -> bool {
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

/// Whether `runtime` enforces `--memory` and `--pids-limit` (a rootless one may not), asked once
/// per runtime. A runtime that does not answer in time is assumed to, and asked again next time.
fn runtime_enforces(runtime: &str) -> bool {
    static KNOWN: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Mutex::default);
    if let Some(&answer) = lock(known).get(runtime) {
        return answer;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let program = runtime.to_owned();
    let asked = std::thread::Builder::new()
        .name("imperium-runtime-info".into())
        .spawn(move || {
            let output = std::process::Command::new(&program)
                .args(["info", "--format", "{{json .}}"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            let _ = tx.send(output);
        });
    if asked.is_err() {
        return true;
    }
    let answer = match rx.recv_timeout(INFO_WAIT) {
        Ok(Ok(output)) if output.status.success() => match serde_json::from_slice(&output.stdout) {
            Ok(info) => info_enforces(&info),
            Err(_) => true,
        },
        // It ran and failed (no daemon, say): the run fails on its own.
        Ok(_) => true,
        Err(_) => return true,
    };
    lock(known).insert(runtime.to_owned(), answer);
    answer
}

/// The container tier's run for a command in `scope` on `runtime`: its flags and its guard.
///
/// # Errors
/// `refused_start`: the container's cap does not fit in what its session has left (its units'
/// use and its other containers' caps).
pub(crate) fn container_run(
    runtime: &str,
    scope: &CapScope,
    owner: Option<&str>,
    label: &str,
) -> Result<ContainerRun, ToolError> {
    let cidfile = cidfile()?;
    let mut run = ContainerRun {
        flags: vec![format!("--cidfile={}", cidfile.display())],
        unenforced: false,
        guard: ContainerGuard {
            runtime: runtime.to_owned(),
            cidfile,
            remove: true,
            reservation: None,
            poll: None,
        },
    };
    let Some(source) = source() else {
        return Ok(run);
    };
    let Some(plan) = source.plan(Class::Command, scope) else {
        return Ok(run);
    };
    let report = Report {
        source,
        session: scope.session.clone(),
        agent: owner.map(str::to_owned),
        class: "command",
        label: clean_label(label),
    };
    if let Some(session) = &scope.session {
        enter(&plan, session);
    }
    let enforced = !plan.warn && runtime_enforces(runtime);
    if enforced {
        run.flags.extend(cap_flags(&plan.caps));
    } else {
        run.unenforced = !plan.warn;
        // Warn mode, or caps the runtime cannot hold: the container is polled instead.
        if let Some(cap) = plan.caps.memory_bytes {
            run.guard.poll = Some(tokio::spawn(poll_stats(
                runtime.to_owned(),
                run.guard.cidfile.clone(),
                cap,
                plan.warn,
                report.clone(),
            )));
        }
    }
    // Admission (enforced caps only: warn mode refuses nothing).
    let (Some(session), Some(bytes), true) = (&scope.session, plan.caps.memory_bytes, !plan.warn)
    else {
        return Ok(run);
    };
    let Some(allowed) = plan.session.and_then(|caps| caps.memory_bytes) else {
        return Ok(run);
    };
    let mut table = lock(groups());
    let Some(group) = table.get_mut(session) else {
        return Ok(run);
    };
    let used = group.limits.session_memory(&group.key).unwrap_or(0);
    let held = group.reserved;
    if used.saturating_add(held).saturating_add(bytes) > allowed {
        drop(table);
        let message = format!(
            "refused_start: the container's memory cap ({}) does not fit in what this session's \
             memory cap ({}) has left ({} used by its commands, {} held by its other \
             containers). The caps are the user's settings (limits.commands.memory_mb, \
             limits.session.memory_mb); they cannot be raised from here.",
            gib(bytes),
            gib(allowed),
            gib(used),
            gib(held)
        );
        report.notice(
            Limit::SessionMemory,
            allowed,
            used.saturating_add(held).saturating_add(bytes),
            "refused_start",
            message.clone(),
        );
        // Nothing ran: there is no container to remove.
        run.guard.remove = false;
        return Err(ToolError::Io(message));
    }
    group.reserved = held.saturating_add(bytes);
    // Its memory is not in the session's units: what they may use shrinks by as much.
    group.sync();
    drop(table);
    run.guard.reservation = Some(Reservation {
        session: session.clone(),
        bytes,
    });
    Ok(run)
}

/// The `run` flags for `caps`: `--memory` with no swap, `--pids-limit`, `--cpus`.
fn cap_flags(caps: &Caps) -> Vec<String> {
    let mut flags = Vec::new();
    if let Some(bytes) = caps.memory_bytes {
        // A swap limit equal to the memory limit means no swap.
        flags.push(format!("--memory={bytes}"));
        flags.push(format!("--memory-swap={bytes}"));
    }
    if let Some(tasks) = caps.tasks.or(caps.processes) {
        flags.push(format!("--pids-limit={tasks}"));
    }
    if let Some(percent) = caps.cpu_percent {
        // The percentage is of the whole machine; `--cpus` counts cores.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        flags.push(format!(
            "--cpus={:.2}",
            cores as f64 * f64::from(percent) / 100.0
        ));
    }
    flags
}

/// Bytes from a `stats` memory figure (`12.5MiB`, `1.2GB`, `512kB`).
fn parse_size(text: &str) -> Option<u64> {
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

/// Polls a container whose caps are not enforced (`warn` mode, or a runtime that cannot) with
/// `stats` every 10 s: `near_limit` at 80% of its memory cap and, past it, `warned`.
async fn poll_stats(runtime: String, cidfile: PathBuf, cap: u64, warn: bool, report: Report) {
    let mut near = false;
    loop {
        tokio::time::sleep(STATS_POLL).await;
        let Some(id) = ContainerGuard::id(&cidfile) else {
            continue;
        };
        let output = tokio::time::timeout(
            STATS_POLL,
            Command::new(&runtime)
                .args(["stats", "--no-stream", "--format", "{{.MemUsage}}", &id])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await;
        let Ok(Ok(output)) = output else { continue };
        let text = String::from_utf8_lossy(&output.stdout);
        let Some(used) = text.split('/').next().and_then(parse_size) else {
            continue;
        };
        if used > cap {
            let why = if warn {
                "limits.mode is \"warn\""
            } else {
                "the container runtime does not enforce limits"
            };
            report.notice(
                Limit::Memory,
                cap,
                used,
                "warned",
                format!(
                    "{}; {why}, so nothing was stopped.",
                    what(Limit::Memory, cap, used)
                ),
            );
            return;
        }
        if !near && used.saturating_mul(100) >= cap.saturating_mul(NEAR_PERCENT) {
            near = true;
            report.notice(Limit::Memory, cap, used, "near_limit", near_text(cap, used));
        }
    }
}

/// A session's configured memory cap and the memory its running containers hold of it.
pub(super) fn session_held(session: &str) -> Option<(u64, u64)> {
    let table = lock(groups());
    let group = table.get(session)?;
    Some((group.caps.memory_bytes?, group.reserved))
}

/// In `warn` mode, reports once when a session's units together pass its memory cap.
pub(super) fn warn_session(session: &str, report: &Report) {
    let mut table = lock(groups());
    let Some(group) = table.get_mut(session) else {
        return;
    };
    let (Some(cap), false, true) = (group.caps.memory_bytes, group.warned, group.warn) else {
        return;
    };
    let Some(used) = group.limits.session_memory(&group.key) else {
        return;
    };
    if used <= cap {
        return;
    }
    group.warned = true;
    drop(table);
    let message = format!(
        "{}; limits.mode is \"warn\", so nothing was stopped.",
        what(Limit::SessionMemory, cap, used)
    );
    report.notice(Limit::SessionMemory, cap, used, "warned", message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_sizes_read_in_both_unit_systems() {
        assert_eq!(parse_size("512B"), Some(512));
        assert_eq!(parse_size("1.5KiB"), Some(1536));
        assert_eq!(parse_size(" 12MiB "), Some(12 << 20));
        assert_eq!(parse_size("2GiB"), Some(2 << 30));
        assert_eq!(parse_size("1.2GB"), Some(1_200_000_000));
        assert_eq!(parse_size("300kB"), Some(300_000));
        assert_eq!(parse_size("--"), None);
        assert_eq!(parse_size("3 parsecs"), None);
    }

    #[test]
    fn a_runtime_without_memory_or_pids_limits_does_not_enforce_the_caps() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert!(info_enforces(&json(
            r#"{"MemoryLimit":true,"PidsLimit":true}"#
        )));
        // Rootless Docker on cgroup v1, or without delegated controllers.
        assert!(!info_enforces(&json(
            r#"{"MemoryLimit":false,"PidsLimit":true}"#
        )));
        assert!(info_enforces(&json(
            r#"{"host":{"cgroupControllers":["cpu","memory","pids"]}}"#
        )));
        // Rootless Podman with only `cpu` delegated.
        assert!(!info_enforces(&json(
            r#"{"host":{"cgroupControllers":["cpu"]}}"#
        )));
        assert!(info_enforces(&json("{}")));
    }

    fn test_limits() -> Arc<Limits> {
        let config = imperium_limits::Config {
            #[cfg(target_os = "linux")]
            launcher: Some(imperium_limits::Launcher {
                program: "/bin/true".into(),
                args: Vec::new(),
            }),
            ..imperium_limits::Config::default()
        };
        Arc::new(Limits::new(config).unwrap())
    }

    #[test]
    fn a_session_aggregate_is_lifted_in_warn_mode_and_lowered_by_its_containers() {
        let mut group = Group {
            limits: test_limits(),
            key: "lowered".into(),
            retired: Vec::new(),
            caps: Caps {
                memory_bytes: Some(1 << 30),
                tasks: Some(100),
                ..Caps::default()
            },
            warn: false,
            applied: None,
            reserved: 256 << 20,
            warned: false,
        };
        assert_eq!(group.wanted().memory_bytes, Some(768 << 20));
        assert_eq!(group.wanted().tasks, Some(100));
        group.sync();
        assert_eq!(group.applied, Some(group.wanted()));
        assert_eq!(
            group.limits.group_caps("session:lowered"),
            Some(group.wanted())
        );
        group.reserved = 2 << 30;
        assert_eq!(group.wanted().memory_bytes, Some(MIB), "never zero");
        group.warn = true;
        assert_eq!(group.wanted(), Caps::default());
        group.sync();
        assert_eq!(
            group.limits.group_caps("session:lowered"),
            Some(Caps::default()),
            "warn mode leaves the session no enforced cap"
        );
    }

    fn resumed_plan(limits: &Arc<Limits>) -> Plan {
        Plan {
            limits: Arc::clone(limits),
            caps: Caps::default(),
            warn: false,
            session: Some(Caps {
                memory_bytes: Some(1 << 30),
                ..Caps::default()
            }),
        }
    }

    #[test]
    fn an_older_owner_going_away_leaves_a_resumed_sessions_aggregate() {
        let limits = test_limits();
        let plan = resumed_plan(&limits);
        let old = SessionClaim::new("resumed");
        let old_key = enter(&plan, "resumed");
        // The session is loaded again while the old table is still alive.
        let new = SessionClaim::new("resumed");
        let new_key = enter(&plan, "resumed");
        assert_ne!(old_key, new_key, "each owner's group has a name of its own");
        drop(old);
        assert!(
            lock(groups()).contains_key("resumed"),
            "the new owner's group stays"
        );
        assert_eq!(
            limits.group_caps(&format!("session:{new_key}")),
            plan.session,
            "its job or cgroup is still there"
        );
        assert_eq!(
            limits.group_caps(&format!("session:{old_key}")),
            None,
            "the old owner's own group went with it"
        );
        drop(new);
        assert!(!lock(groups()).contains_key("resumed"));
        assert_eq!(limits.group_caps(&format!("session:{new_key}")), None);
    }

    #[test]
    fn a_session_claimed_again_after_its_old_owner_went_gets_a_fresh_group() {
        let limits = test_limits();
        let plan = resumed_plan(&limits);
        let old = SessionClaim::new("again");
        let old_key = enter(&plan, "again");
        // The old owner goes (its removal may still be running in the background) ...
        drop(old);
        // ... and the session is claimed again at once.
        let new = SessionClaim::new("again");
        let new_key = enter(&plan, "again");
        assert_ne!(
            old_key, new_key,
            "the old remover cannot reach the new group"
        );
        assert_eq!(limits.group_caps(&format!("session:{old_key}")), None);
        assert_eq!(
            limits.group_caps(&format!("session:{new_key}")),
            plan.session
        );
        assert_eq!(group_key("again"), new_key);
        drop(new);
    }
}
