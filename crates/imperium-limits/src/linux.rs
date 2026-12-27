//! Linux: a cgroup per unit in a delegated subtree, or rlimits and a tree poll.
//!
//! Every unit starts through the launcher ([`crate::launcher`]), in its own process group. With
//! a subtree the launcher joins the unit's cgroup before `exec`: the kernel enforces
//! `memory.max` (with `memory.oom.group`, so the whole unit goes), `pids.max` and `cpu.max`, and
//! inotify on `memory.events` and `pids.events` reports what happened. Without one, the launcher
//! sets `RLIMIT_DATA` (per process) and raises its OOM score, and a 250 ms poll of the process
//! group sums PSS and counts processes and threads, stopping the group past a cap.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

mod monitor;
pub(crate) use monitor::Monitor;
use tokio::process::{Child, Command};

use crate::{
    Caps, Class, Config, Launcher, Limit, LimitError, Mechanism, Shared, UnitSpec, Usage,
    cgroup::{Tree, UnitCgroup, field},
};

/// How often a cgroup unit is sampled for its peaks.
const CGROUP_SAMPLE: Duration = Duration::from_millis(100);
/// How often the fallback polls a unit's tree.
const POLL: Duration = Duration::from_millis(250);
/// How much an unconfined unit's OOM score is raised in the fallback.
const OOM_ADJ: i32 = 500;

enum Mode {
    Cgroup(Arc<Tree>),
    Fallback,
}

pub(crate) struct Limits {
    mode: Mode,
    launcher: Launcher,
    sessions: Mutex<HashSet<String>>,
}

/// A session's cgroup name: its id with anything but `[A-Za-z0-9_-]` replaced.
fn session_dir(session: &str) -> String {
    let clean: String = session
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    format!("total/s-{clean}")
}

impl Limits {
    pub(crate) fn new(config: Config) -> Result<Self, LimitError> {
        let launcher = config
            .launcher
            .ok_or_else(|| LimitError::new("launcher", "Linux units need a launcher"))?;
        let mode = match &config.cgroup_root {
            Some(root) => Mode::Cgroup(Arc::new(
                Tree::open(root, &config.total).map_err(|err| LimitError::new("cgroup", err))?,
            )),
            None => Mode::Fallback,
        };
        Ok(Self {
            mode,
            launcher,
            sessions: Mutex::new(HashSet::new()),
        })
    }

    pub(crate) fn mechanism(&self) -> Mechanism {
        match self.mode {
            Mode::Cgroup(_) => Mechanism::Cgroup,
            Mode::Fallback => Mechanism::RlimitPoll,
        }
    }

    /// A subtree's session and total cgroups carry `memory.max`, `pids.max` and (with the `cpu`
    /// controller) `cpu.max`; they count tasks, not processes. The fallback has no group at all.
    pub(crate) fn group_support(&self) -> crate::GroupSupport {
        match &self.mode {
            Mode::Cgroup(tree) => crate::GroupSupport {
                memory: true,
                processes: false,
                tasks: true,
                cpu: tree.cpu,
            },
            Mode::Fallback => crate::GroupSupport {
                memory: false,
                processes: false,
                tasks: false,
                cpu: false,
            },
        }
    }

    pub(crate) fn set_session(&self, session: &str, caps: Caps) -> Result<(), LimitError> {
        if let Mode::Cgroup(tree) = &self.mode {
            tree.group(&session_dir(session), &caps)
                .map_err(|err| LimitError::new("session", err))?;
        }
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session.to_owned());
        Ok(())
    }

    pub(crate) fn set_total(&self, caps: Caps) -> Result<(), LimitError> {
        if let Mode::Cgroup(tree) = &self.mode {
            tree.group("total", &caps)
                .map_err(|err| LimitError::new("total", err))?;
        }
        Ok(())
    }

    /// Stops what is left in the session's cgroup and removes it once its units have cleaned
    /// up (each removes its own cgroup when it ends), in the background.
    pub(crate) fn remove_session(&self, session: &str) {
        let known = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session);
        if let (Mode::Cgroup(tree), true) = (&self.mode, known) {
            let tree = Arc::clone(tree);
            let rel = session_dir(session);
            let _ = std::thread::Builder::new()
                .name("imperium-limits-session-end".to_owned())
                .spawn(move || tree.remove_group(&rel));
        }
    }

    pub(crate) fn session_memory(&self, session: &str) -> Option<u64> {
        let Mode::Cgroup(tree) = &self.mode else {
            return None;
        };
        if !self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(session)
        {
            return None;
        }
        tree.group_memory(&session_dir(session))
    }

    /// Puts the running process `pid` (a terminal's supervisor or shell) in a new unit: its
    /// cgroup (it and the descendants it has started so far are moved in; later children join
    /// it by inheritance), or, in the fallback, the group the process leads.
    pub(crate) fn adopt(&self, spec: UnitSpec, pid: u32) -> Result<Arc<UnitOs>, LimitError> {
        self.adopt_within(spec, pid, ADOPT_PASSES)
    }

    /// [`Limits::adopt`] with the walk's pass cap given (a test shortens it).
    fn adopt_within(
        &self,
        spec: UnitSpec,
        pid: u32,
        passes: usize,
    ) -> Result<Arc<UnitOs>, LimitError> {
        let raw = i32::try_from(pid).map_err(|err| LimitError::new("adopt", err))?;
        let in_total = !matches!(spec.class, Class::Terminal | Class::Model);
        let kind = match &self.mode {
            Mode::Cgroup(tree) => {
                let parent = match (&spec.session, in_total) {
                    (Some(session), true) => {
                        let known = self
                            .sessions
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains(session);
                        if !known {
                            self.set_session(session, Caps::default())?;
                        }
                        session_dir(session)
                    }
                    (None, true) => "total".to_owned(),
                    (_, false) => ".".to_owned(),
                };
                let unit = tree
                    .unit(&parent, spec.class.as_str(), &spec.caps)
                    .map_err(|err| LimitError::new("cgroup", err))?;
                walk_into(&unit, raw, passes)?;
                Kind::Cgroup(unit)
            }
            Mode::Fallback => Kind::Fallback { pgid: raw },
        };
        Ok(Arc::new(UnitOs {
            shared: Shared::default(),
            caps: Mutex::new(spec.caps),
            in_session: in_total && spec.session.is_some(),
            cpu: matches!(&self.mode, Mode::Cgroup(tree) if tree.cpu),
            kind,
            // The process already runs: nothing can be told apart from what it started.
            unreadable_before: HashSet::new(),
        }))
    }

    pub(crate) fn command(
        &self,
        spec: UnitSpec,
        program: &OsStr,
        confinement: Option<&crate::confine::Confinement>,
    ) -> Result<(Command, Prepared), LimitError> {
        let mut command = Command::new(&self.launcher.program);
        command
            .args(&self.launcher.args)
            .arg("--class")
            .arg(spec.class.as_str());
        // Terminal and model units sit outside the total.
        let in_total = !matches!(spec.class, Class::Terminal | Class::Model);
        let cgroup = match &self.mode {
            Mode::Cgroup(tree) => {
                let parent = match (&spec.session, in_total) {
                    (Some(session), true) => {
                        let known = self
                            .sessions
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .contains(session);
                        if !known {
                            self.set_session(session, Caps::default())?;
                        }
                        session_dir(session)
                    }
                    (None, true) => "total".to_owned(),
                    (_, false) => ".".to_owned(),
                };
                let unit = tree
                    .unit(&parent, spec.class.as_str(), &spec.caps)
                    .map_err(|err| LimitError::new("cgroup", err))?;
                command.arg("--cgroup").arg(&unit.path);
                Some(unit)
            }
            Mode::Fallback => {
                if let Some(bytes) = spec.caps.memory_bytes {
                    command.arg("--rlimit-data").arg(bytes.to_string());
                }
                if spec.class != Class::Terminal {
                    command.arg("--oom-adj").arg(OOM_ADJ.to_string());
                }
                None
            }
        };
        if let Some(confinement) = confinement {
            command.args(confinement.args());
        }
        command.arg("--").arg(program);
        let cpu = matches!(&self.mode, Mode::Cgroup(tree) if tree.cpu);
        Ok((
            command,
            Prepared {
                spec,
                cgroup,
                cpu,
                in_session: in_total,
            },
        ))
    }
}

pub(crate) struct Prepared {
    spec: UnitSpec,
    cgroup: Option<UnitCgroup>,
    cpu: bool,
    in_session: bool,
}

impl Prepared {
    pub(crate) fn browser_tree() -> Self {
        Self {
            spec: UnitSpec {
                class: Class::Browser,
                caps: Caps::default(),
                session: None,
                label: "the browser".into(),
            },
            cgroup: None,
            cpu: false,
            in_session: false,
        }
    }

    pub(crate) fn spawn(self, command: &mut Command) -> Result<(Child, Arc<UnitOs>), LimitError> {
        // Only a browser's exit has to be proven (its profile is released on it).
        let unreadable_before = if self.cgroup.is_none() && self.spec.class == Class::Browser {
            proc_census().unreadable
        } else {
            HashSet::new()
        };
        let child = command
            .spawn()
            .map_err(|err| LimitError::new("spawn", err))?;
        let pid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .unwrap_or_default();
        crate::lower_priority(self.spec.class, pid);
        let kind = match self.cgroup {
            Some(cgroup) => Kind::Cgroup(cgroup),
            None => Kind::Fallback { pgid: pid },
        };
        Ok((
            child,
            Arc::new(UnitOs {
                shared: Shared::default(),
                caps: Mutex::new(self.spec.caps),
                in_session: self.in_session && self.spec.session.is_some(),
                cpu: self.cpu,
                kind,
                unreadable_before,
            }),
        ))
    }
}

enum Kind {
    Cgroup(UnitCgroup),
    /// The launcher's process group, whose leader is the unit's main process.
    Fallback {
        pgid: i32,
    },
}

pub(crate) struct UnitOs {
    pub(crate) shared: Shared,
    /// Changed in place by [`UnitOs::set_caps`] (an adopted terminal switching to `command`).
    caps: Mutex<Caps>,
    in_session: bool,
    cpu: bool,
    kind: Kind,
    /// The fallback: processes whose metadata could not be read just before the unit started, so
    /// they are not its own.
    unreadable_before: HashSet<i32>,
}

impl UnitOs {
    pub(crate) fn freeze(&self, within: Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        loop {
            let frozen = match &self.kind {
                Kind::Cgroup(cgroup) => {
                    cgroup.set_frozen(true).is_ok()
                        && cgroup
                            .read("cgroup.events")
                            .is_ok_and(|events| field(&events, "frozen") == Some(1))
                }
                // No cgroup: stop the group and every descendant, and look again until one
                // pass finds nothing running, so a child forked meanwhile is stopped too.
                Kind::Fallback { pgid } => stop_tree(*pgid),
            };
            if frozen {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn thaw(&self) {
        match &self.kind {
            Kind::Cgroup(cgroup) => {
                let _ = cgroup.set_frozen(false);
            }
            Kind::Fallback { pgid } => {
                for pid in tree_of(*pgid, &proc_table()) {
                    signal(pid, rustix::process::Signal::CONT);
                }
            }
        }
    }

    pub(crate) fn caps(&self) -> Caps {
        *self
            .caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sets the caps where the unit is (R7): `memory.max` and `pids.max` on its own cgroup, or,
    /// in the fallback, the poll's view. Nothing is moved.
    pub(crate) fn set_caps(&self, caps: Caps) -> Result<(), LimitError> {
        if let Kind::Cgroup(cgroup) = &self.kind {
            cgroup
                .set_caps(&caps, self.cpu)
                .map_err(|err| LimitError::new("caps", err))?;
        }
        *self
            .caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = caps;
        Ok(())
    }

    /// The names (`comm`) of the processes in the unit now.
    pub(crate) fn process_names(&self) -> Vec<String> {
        let pids: Vec<i32> = match &self.kind {
            Kind::Cgroup(cgroup) => cgroup.procs(),
            Kind::Fallback { pgid } => proc_table()
                .into_iter()
                .filter(|(_, stat)| stat.pgrp == *pgid)
                .map(|(pid, _)| pid)
                .collect(),
        };
        pids.into_iter()
            .filter_map(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
            .map(|name| name.trim().to_owned())
            .collect()
    }

    pub(crate) fn usage(&self) -> Usage {
        use std::sync::atomic::Ordering::Relaxed;
        let cpu_time = match &self.kind {
            Kind::Cgroup(cgroup) => {
                let read = |name: &str| cgroup.read(name).ok();
                let memory = read("memory.current")
                    .and_then(|text| text.trim().parse().ok())
                    .unwrap_or(0);
                let tasks = read("pids.current")
                    .and_then(|text| text.trim().parse().ok())
                    .unwrap_or(0);
                let processes = u32::try_from(cgroup.procs().len()).unwrap_or(u32::MAX);
                self.shared.sample(memory, processes, tasks);
                if let Some(peak) = read("memory.peak").and_then(|text| text.trim().parse().ok()) {
                    self.shared.peak_memory.fetch_max(peak, Relaxed);
                }
                if let Some(peak) = read("pids.peak").and_then(|text| text.trim().parse().ok()) {
                    self.shared.peak_tasks.fetch_max(peak, Relaxed);
                }
                read("cpu.stat")
                    .and_then(|text| field(&text, "usage_usec"))
                    .map(Duration::from_micros)
            }
            Kind::Fallback { .. } => None,
        };
        Usage {
            memory_bytes: self.shared.memory.load(Relaxed),
            peak_memory_bytes: self.shared.peak_memory.load(Relaxed),
            processes: self.shared.processes.load(Relaxed),
            peak_processes: self.shared.peak_processes.load(Relaxed),
            tasks: Some(self.shared.tasks.load(Relaxed)),
            peak_tasks: Some(self.shared.peak_tasks.load(Relaxed)),
            cpu_time,
        }
    }

    pub(crate) fn not_enforced(&self) -> Vec<Limit> {
        let mut missing = Vec::new();
        let caps = self.caps();
        if caps.cpu_percent.is_some() && !self.cpu {
            missing.push(Limit::Cpu);
        }
        // A cgroup counts tasks; the process count is the fallback poll's.
        if caps.processes.is_some() && matches!(self.kind, Kind::Cgroup(_)) {
            missing.push(Limit::Processes);
        }
        missing
    }

    pub(crate) fn monitor(self: &Arc<Self>) -> Monitor {
        let watch = match &self.kind {
            Kind::Cgroup(cgroup) => cgroup.watch().ok().and_then(crate::notify::register),
            Kind::Fallback { .. } => None,
        };
        let leader_start = match self.kind {
            Kind::Fallback { pgid } => proc_stat(pgid).map(|stat| stat.start),
            Kind::Cgroup(_) => None,
        };
        Monitor {
            os: Arc::clone(self),
            watch,
            leader_start,
            known: HashMap::new(),
            strangers: self.unreadable_before.clone(),
        }
    }
}

/// The processes of the group `pgid` and their descendants.
fn tree_of(pgid: i32, table: &HashMap<i32, Stat>) -> HashSet<i32> {
    let mut tree: HashSet<i32> = table
        .iter()
        .filter(|(_, stat)| stat.pgrp == pgid)
        .map(|(&pid, _)| pid)
        .collect();
    loop {
        let before = tree.len();
        for (&pid, stat) in table {
            if tree.contains(&stat.ppid) {
                tree.insert(pid);
            }
        }
        if tree.len() == before {
            return tree;
        }
    }
}

fn signal(pid: i32, signal: rustix::process::Signal) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid) {
        let _ = rustix::process::kill_process(pid, signal);
    }
}

/// Sends `SIGSTOP` to the tree of `pgid`; whether every live member was already stopped.
fn stop_tree(pgid: i32) -> bool {
    let table = proc_table();
    let mut all = true;
    for pid in tree_of(pgid, &table) {
        if table
            .get(&pid)
            .is_some_and(|stat| !stat.stopped && !stat.exited)
        {
            all = false;
            signal(pid, rustix::process::Signal::STOP);
        }
    }
    all
}

struct Stat {
    stopped: bool,
    exited: bool,
    ppid: i32,
    pgrp: i32,
    start: u64,
    threads: u32,
}

/// One process's `/proc/<pid>/stat`: parent, group, start time and threads.
fn proc_stat(pid: i32) -> Option<Stat> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the command name (which may hold spaces): state (field 3), ppid, pgrp, ...
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    // `num_threads` is field 20 and `starttime` field 22: the 18th and 20th after the name.
    let threads: u32 = fields.get(17)?.parse().ok()?;
    Some(Stat {
        // A process whose main thread ended shows as a zombie while its other threads still run.
        exited: matches!(*fields.first()?, "Z" | "X") && threads <= 1,
        stopped: matches!(*fields.first()?, "T" | "t"),
        ppid: fields.get(1)?.parse().ok()?,
        pgrp: fields.get(2)?.parse().ok()?,
        threads,
        start: fields.get(19)?.parse().ok()?,
    })
}

/// The most passes of the walk that moves a new unit's running descendants into it.
const ADOPT_PASSES: usize = 8;
/// The longest that walk lasts.
const ADOPT_WALK: Duration = Duration::from_secs(1);
/// The longest a unit that failed to adopt is waited on to empty after its kill.
const ADOPT_KILL_WAIT: Duration = Duration::from_secs(2);

/// Moves the process `raw` and its running descendants into `unit`, parents before children, so
/// a child never runs outside the unit while the walk goes on. A process forked after its
/// parent joined is born in the unit, so only a child still outside it is moved (and followed):
/// a fork loop adds nothing after the first pass, and the pass and time caps are a backstop for
/// a process that keeps leaving the unit.
///
/// Fail closed: descendants left outside would escape the unit's kill and caps. On any error
/// after the first join the unit is killed, and removed once empty, so nothing is left running
/// in a unit nobody holds.
fn walk_into(unit: &UnitCgroup, raw: i32, passes: usize) -> Result<(), LimitError> {
    unit.join(raw)
        .map_err(|err| LimitError::new("adopt", err))?;
    let mut moved = HashSet::from([raw]);
    let converged = converge(passes, ADOPT_WALK, || {
        let mut grew = false;
        for (&child, stat) in &proc_table() {
            if moved.contains(&stat.ppid)
                && !moved.contains(&child)
                && !in_cgroup(child, &unit.path)
            {
                moved.insert(child);
                grew = true;
                // It may have exited since the listing.
                let _ = unit.join(child);
            }
        }
        grew
    });
    if converged {
        return Ok(());
    }
    unit.kill();
    let deadline = std::time::Instant::now() + ADOPT_KILL_WAIT;
    while !unit.procs().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(LimitError {
        stage: "adopt",
        message: format!(
            "the processes of {raw} did not settle into their unit within {passes} passes or              {ADOPT_WALK:?}"
        ),
    })
}

/// Runs `pass` (true when it moved a process) until one moves nothing: `true`. `false` when
/// `passes` or `budget` ran out first, the last pass still having moved something.
fn converge(passes: usize, budget: Duration, mut pass: impl FnMut() -> bool) -> bool {
    let started = std::time::Instant::now();
    for _ in 0..passes {
        if !pass() {
            return true;
        }
        if started.elapsed() > budget {
            return false;
        }
    }
    false
}

/// The cgroup2 mount.
const CGROUP_MOUNT: &str = "/sys/fs/cgroup";

/// Whether `pid` is in the cgroup at `unit` (a process that is gone is not).
fn in_cgroup(pid: i32, unit: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
        return false;
    };
    text.lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(|rel| rel.trim().trim_start_matches('/'))
        .is_some_and(|rel| !rel.is_empty() && Path::new(CGROUP_MOUNT).join(rel) == unit)
}

/// Every readable process on the machine, by id.
fn proc_table() -> HashMap<i32, Stat> {
    proc_census().table
}

/// One read of `/proc`.
struct Census {
    table: HashMap<i32, Stat>,
    /// Whether the listing itself was read to its end.
    listed: bool,
    /// Processes that exist and whose metadata could not be read (another user's under
    /// `hidepid=1`, for example).
    unreadable: HashSet<i32>,
}

/// Every process on the machine, with what could not be read kept apart.
fn proc_census() -> Census {
    let mut census = Census {
        table: HashMap::new(),
        listed: false,
        unreadable: HashSet::new(),
    };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return census;
    };
    census.listed = true;
    for entry in entries {
        let Ok(entry) = entry else {
            census.listed = false;
            continue;
        };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        if let Some(stat) = proc_stat(pid) {
            census.table.insert(pid, stat);
        } else if !pid_absent(pid) {
            census.unreadable.insert(pid);
        }
    }
    census
}

/// A failed stat can also mean unreadable metadata. Only ESRCH proves absence.
fn pid_absent(pid: i32) -> bool {
    rustix::process::Pid::from_raw(pid)
        .is_some_and(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
}

/// The memory of `pid`: PSS from `smaps_rollup`, else RSS from `statm`. `None` when neither can
/// be read while the process still exists; a process that is gone counts as 0.
fn memory_of(pid: i32) -> Option<u64> {
    let kib = |text: &str| -> Option<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix("Pss:"))?
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .ok()
    };
    if let Some(pss) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|text| kib(&text))
    {
        return Some(pss * 1024);
    }
    if let Some(pages) = std::fs::read_to_string(format!("/proc/{pid}/statm"))
        .ok()
        .and_then(|text| text.split_whitespace().nth(1)?.parse::<u64>().ok())
    {
        return Some(pages * rustix::param::page_size() as u64);
    }
    if std::path::Path::new(&format!("/proc/{pid}")).exists() {
        None
    } else {
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The freeze used without a cgroup: a child of the group is stopped with its parent.
    #[test]
    fn the_stop_and_list_pass_stops_the_group_and_its_children() {
        use std::os::unix::process::CommandExt;
        let mut leader = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & sleep 30"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pgid = i32::try_from(leader.id()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while tree_of(pgid, &proc_table()).len() < 2 || !stop_tree(pgid) {
            assert!(std::time::Instant::now() < deadline, "not stopped");
            std::thread::sleep(Duration::from_millis(5));
        }
        let table = proc_table();
        let tree = tree_of(pgid, &table);
        assert!(tree.iter().all(|pid| table[pid].stopped));
        for pid in tree {
            signal(pid, rustix::process::Signal::KILL);
        }
        let _ = leader.wait();
    }

    /// A tree three levels deep takes three passes to move and a fourth to see it is done.
    #[test]
    fn a_walk_that_runs_out_of_passes_does_not_converge() {
        let deeper = |levels: &mut u32| {
            let grew = *levels > 0;
            *levels = levels.saturating_sub(1);
            grew
        };
        let mut levels = 3;
        assert!(!converge(1, Duration::from_secs(5), || deeper(&mut levels)));
        let mut levels = 3;
        assert!(converge(4, Duration::from_secs(5), || deeper(&mut levels)));
        // A walk that never stops is cut by its time budget too.
        assert!(!converge(usize::MAX, Duration::ZERO, || true));
    }

    /// A walk cut short fails the adoption and leaves nothing behind: the tree, a `setsid` child
    /// included, is killed, and the unit's directory is removed. Needs a delegated subtree.
    #[test]
    fn a_walk_that_does_not_converge_kills_its_unit_and_removes_it() {
        use std::io::{BufRead as _, BufReader};
        use std::process::{Command, Stdio};

        let Some(parent) = std::env::var_os("IMPERIUM_TEST_CGROUP") else {
            assert!(
                std::env::var("IMPERIUM_REQUIRE_CGROUP").as_deref() != Ok("1"),
                "IMPERIUM_REQUIRE_CGROUP=1 but IMPERIUM_TEST_CGROUP is not set"
            );
            return;
        };
        let root = crate::cgroup::prepare_child(Path::new(&parent), "adopt-walk").unwrap();
        let limits = Limits::new(Config {
            cgroup_root: Some(root.clone()),
            launcher: Some(Launcher {
                program: "/bin/false".into(),
                args: Vec::new(),
            }),
            ..Config::default()
        })
        .unwrap();
        let names = || -> std::collections::BTreeSet<_> {
            std::fs::read_dir(&root)
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name())
                .collect()
        };
        let before = names();
        // A shell with a `setsid` child and a plain child: one pass moves both and has still
        // moved something, so a walk of one pass does not converge.
        let mut shell = Command::new("/bin/sh")
            .args(["-c", "setsid sleep 61 & echo $!; sleep 62 & echo $!; wait"])
            .stdout(Stdio::piped())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(shell.stdout.take().unwrap()).lines();
        let jobs: Vec<i32> = (0..2)
            .map(|_| lines.next().unwrap().unwrap().trim().parse().unwrap())
            .collect();
        let spec = UnitSpec {
            class: Class::Terminal,
            caps: Caps::default(),
            session: None,
            label: "walk".to_owned(),
        };
        let error = limits
            .adopt_within(spec, shell.id(), 1)
            .err()
            .expect("a walk of one pass does not converge");
        assert_eq!(error.stage, "adopt");
        let _ = shell.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let gone = |pid: i32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
                stat.rsplit(')')
                    .next()
                    .is_some_and(|rest| rest.trim_start().starts_with('Z'))
            })
        };
        while !jobs.iter().all(|&pid| gone(pid)) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            jobs.iter().all(|&pid| gone(pid)),
            "a process of the tree survived: {jobs:?}"
        );
        assert_eq!(names(), before, "the unit's directory was left behind");
    }

    #[test]
    fn a_process_is_in_a_cgroup_only_by_its_exact_path() {
        let me = i32::try_from(std::process::id()).unwrap();
        assert!(!in_cgroup(me, Path::new("/sys/fs/cgroup/no/such/unit")));
    }

    #[test]
    fn session_names_are_cleaned() {
        assert_eq!(session_dir("a/../b c"), "total/s-a____b_c");
    }

    #[test]
    fn this_process_is_in_the_table_with_its_memory() {
        let me = i32::try_from(std::process::id()).unwrap();
        let table = proc_table();
        let own = table.get(&me).unwrap();
        assert!(own.threads >= 1);
        assert_eq!(
            own.pgrp,
            rustix::process::getpgid(None)
                .unwrap()
                .as_raw_nonzero()
                .get()
        );
        assert!(memory_of(me).is_some_and(|bytes| bytes > 0));
    }
}
