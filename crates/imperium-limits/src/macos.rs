//! macOS: a daemon-side poll of each unit's tree. Darwin has no hard memory or CPU
//! limit a third-party program can set (jetsam limits need entitlements, `RLIMIT_AS` and
//! `RLIMIT_DATA` are not enforced), so every 100 ms (50 ms for the small CAS, script and hook
//! classes) the poll sums the physical footprint of the unit's process group and its
//! descendants, counts them, and past a cap stops the group (`SIGSTOP`, then `SIGKILL`).
//! Overshoot is bounded by the allocation rate times the interval. CPU caps are reported as not
//! enforced.
//!
//! Also here: [`Watchdog`], the code-mode worker's single-process RSS poll (#328).
//!
//! Reading another process's memory and listing processes are C calls, so this module, and only
//! this one on macOS, allows `unsafe`. Each block says why it is sound.
#![allow(unsafe_code)]

use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    mem::size_of,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use rustix::process::{Pid, Signal};
use tokio::{
    process::{Child, Command},
    task::JoinHandle,
};

use crate::{
    Caps, Class, Config, Limit, LimitError, Mechanism, Shared, UnitSpec, Usage,
    process_identity::{Observation, retain_known, unmeasured_usage},
};

/// How often a unit's tree is polled.
const POLL: Duration = Duration::from_millis(100);
/// The interval for the small, short classes.
const FAST_POLL: Duration = Duration::from_millis(50);
/// How many process ids one listing reads.
const MAX_PIDS: usize = 4096;

pub(crate) struct Limits;

impl Limits {
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn new(_config: Config) -> Result<Self, LimitError> {
        Ok(Self)
    }

    pub(crate) fn mechanism(&self) -> Mechanism {
        Mechanism::Poll
    }

    /// The poll enforces per-unit caps only; session and total aggregates on macOS are the
    /// daemon's own accounting (a later stage), so no group cap is enforced here.
    pub(crate) fn group_support(&self) -> crate::GroupSupport {
        crate::GroupSupport {
            memory: false,
            processes: false,
            tasks: false,
            cpu: false,
        }
    }

    /// Session aggregates on macOS are the daemon's own accounting (a later stage); the poll
    /// enforces per-unit caps.
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn set_session(&self, _session: &str, _caps: Caps) -> Result<(), LimitError> {
        Ok(())
    }

    /// No total is enforced here (see [`Limits::group_support`]).
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn set_total(&self, _caps: Caps) -> Result<(), LimitError> {
        Ok(())
    }

    pub(crate) fn remove_session(&self, _session: &str) {}

    /// The poll measures units, not sessions.
    pub(crate) fn session_memory(&self, _session: &str) -> Option<u64> {
        None
    }

    /// Puts the running process `pid` (a terminal's shell, the leader of its session and
    /// group) in a new unit: the poll covers its group and descendants from now on.
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn adopt(&self, spec: UnitSpec, pid: u32) -> Result<Arc<UnitOs>, LimitError> {
        let pgid = i32::try_from(pid).map_err(|err| LimitError::new("adopt", err))?;
        Ok(Arc::new(UnitOs {
            shared: Shared::default(),
            caps: std::sync::Mutex::new(spec.caps),
            pgid,
            interval: POLL,
        }))
    }

    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn command(
        &self,
        spec: UnitSpec,
        program: &OsStr,
    ) -> Result<(Command, Prepared), LimitError> {
        Ok((Command::new(program), Prepared { spec }))
    }
}

pub(crate) struct Prepared {
    spec: UnitSpec,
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
        }
    }

    pub(crate) fn spawn(self, command: &mut Command) -> Result<(Child, Arc<UnitOs>), LimitError> {
        let child = command
            .spawn()
            .map_err(|err| LimitError::new("spawn", err))?;
        let pgid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .unwrap_or_default();
        crate::lower_priority(self.spec.class, pgid);
        let interval = match self.spec.class {
            Class::Cas | Class::Script | Class::Hook | Class::Lookup | Class::Lsp => FAST_POLL,
            _ => POLL,
        };
        Ok((
            child,
            Arc::new(UnitOs {
                shared: Shared::default(),
                caps: std::sync::Mutex::new(self.spec.caps),
                pgid,
                interval,
            }),
        ))
    }
}

pub(crate) struct UnitOs {
    pub(crate) shared: Shared,
    /// Changed in place by [`UnitOs::set_caps`] (an adopted terminal switching to `command`).
    caps: std::sync::Mutex<Caps>,
    /// The unit's process group, led by its main process.
    pgid: i32,
    interval: Duration,
}

impl UnitOs {
    /// Stops the process group (the kernel signals all of it at once, a forking child included)
    /// and every descendant that left it, and waits until each shows stopped. A stopped process
    /// cannot fork, so a walk that finds nothing running has seen them all.
    pub(crate) fn freeze(&self, within: Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        loop {
            self.signal_group(Signal::STOP);
            let mut all = true;
            for pid in self.tree() {
                if gone(pid) || bsd_info(pid).is_some_and(|info| info.pbi_status == STOPPED) {
                    continue;
                }
                all = false;
                if let Some(start) = started(pid) {
                    signal_checked(pid, start, Signal::STOP);
                }
            }
            if all && bsd_info(self.pgid).is_some_and(|info| info.pbi_status == STOPPED) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(crate) fn thaw(&self) {
        for pid in self.tree() {
            if let Some(start) = started(pid) {
                signal_checked(pid, start, Signal::CONT);
            }
        }
        self.signal_group(Signal::CONT);
    }

    /// The group and the descendants of its members.
    fn tree(&self) -> BTreeSet<i32> {
        let mut queue = group_pids(self.pgid);
        let mut set: BTreeSet<i32> = queue.iter().copied().collect();
        while let Some(parent) = queue.pop() {
            for child in child_pids(parent) {
                if set.len() <= MAX_PIDS && set.insert(child) {
                    queue.push(child);
                }
            }
        }
        set
    }

    fn signal_group(&self, signal: Signal) {
        if let Some(pgid) = Pid::from_raw(self.pgid) {
            let _ = rustix::process::kill_process_group(pgid, signal);
        }
    }

    pub(crate) fn caps(&self) -> Caps {
        *self
            .caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The poll reads the caps each sample, so this is the whole switch.
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn set_caps(&self, caps: Caps) -> Result<(), LimitError> {
        *self
            .caps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = caps;
        Ok(())
    }

    /// The names of the processes in the unit's group now.
    pub(crate) fn process_names(&self) -> Vec<String> {
        group_pids(self.pgid)
            .into_iter()
            .filter_map(|pid| {
                let mut name = [0u8; 256];
                let size = u32::try_from(name.len()).unwrap_or(0);
                // SAFETY: the buffer is `size` bytes long and writable; the call writes at most
                // that much and returns how many bytes it wrote.
                let written = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), size) };
                let written = usize::try_from(written).ok().filter(|&n| n > 0)?;
                Some(String::from_utf8_lossy(&name[..written.min(name.len())]).into_owned())
            })
            .collect()
    }

    pub(crate) fn usage(&self) -> Usage {
        use std::sync::atomic::Ordering::Relaxed;
        Usage {
            memory_bytes: self.shared.memory.load(Relaxed),
            peak_memory_bytes: self.shared.peak_memory.load(Relaxed),
            processes: self.shared.processes.load(Relaxed),
            peak_processes: self.shared.peak_processes.load(Relaxed),
            tasks: None,
            peak_tasks: None,
            cpu_time: None,
        }
    }

    pub(crate) fn not_enforced(&self) -> Vec<Limit> {
        let caps = self.caps();
        let mut missing = Vec::new();
        if caps.cpu_percent.is_some() {
            missing.push(Limit::Cpu);
        }
        if caps.tasks.is_some() {
            missing.push(Limit::Tasks);
        }
        missing
    }

    pub(crate) fn monitor(self: &Arc<Self>) -> Monitor {
        Monitor {
            os: Arc::clone(self),
            leader_start: started(self.pgid),
            known: HashMap::new(),
        }
    }
}

pub(crate) struct Monitor {
    os: Arc<UnitOs>,
    leader_start: Option<u64>,
    /// Every process seen in the unit, with its start time: a descendant that left the group
    /// (`setsid`) or outlived its parent stays tracked, and a reused id is not mistaken for it.
    known: HashMap<i32, u64>,
}

impl Monitor {
    pub(crate) fn interval(&self) -> Duration {
        self.os.interval
    }

    /// The unit's processes: its group, every process seen in it before that still runs (same
    /// start time), and the descendants of all of them. A process whose start time cannot be read
    /// (one owned by another user, say) is still a member, with no start time: it is counted and
    /// its memory must be read, but it is not tracked across polls or signalled on its own, since
    /// a reused id could not be told from it.
    fn members(&mut self) -> TreeSample {
        let mut seeds = self.original_group();
        let retained = retain_known(&mut self.known, |pid| {
            if gone(pid) {
                Observation::Exited
            } else if let Some(start) = started(pid) {
                Observation::Running(start)
            } else {
                Observation::Unreadable
            }
        });
        let mut unresolved = retained.unresolved;
        seeds.extend(retained.verified);
        let mut set: BTreeSet<i32> = seeds.iter().copied().collect();
        let mut queue = seeds;
        while let Some(parent) = queue.pop() {
            for child in child_pids(parent) {
                if set.insert(child) {
                    queue.push(child);
                }
            }
            if set.len() > MAX_PIDS {
                break;
            }
        }
        let members: Vec<(i32, Option<u64>)> = set
            .into_iter()
            .filter_map(|pid| member(pid, started, gone))
            .filter(|(pid, start)| {
                self.known.get(pid).is_none_or(|known| match start {
                    Some(start) => start == known,
                    None => {
                        // A member verified for traversal can become unreadable before sampling.
                        unresolved = true;
                        true
                    }
                })
            })
            .collect();
        self.known.extend(
            members
                .iter()
                .filter_map(|&(pid, start)| Some((pid, start?))),
        );
        TreeSample {
            members,
            unresolved,
        }
    }

    fn replaced_leader(&self) -> bool {
        started(self.os.pgid).is_some_and(|start| Some(start) != self.leader_start)
    }

    fn original_group(&self) -> Vec<i32> {
        let group = group_pids(self.os.pgid);
        let matches = started(self.os.pgid).map_or_else(
            || pid_absent(self.os.pgid),
            |start| Some(start) == self.leader_start,
        );
        if matches { group } else { Vec::new() }
    }

    pub(crate) fn confirmed_empty(&mut self) -> bool {
        if !self.members().members.is_empty() || !self.known.is_empty() {
            return false;
        }
        if self.replaced_leader() {
            return true;
        }
        let group = self.original_group();
        if group.is_empty() {
            return Pid::from_raw(self.os.pgid).is_some_and(|group| {
                rustix::process::test_kill_process_group(group) == Err(rustix::io::Errno::SRCH)
            });
        }
        group.into_iter().all(gone)
    }

    pub(crate) fn check(&mut self) -> Option<(Limit, u64)> {
        let sample = self.members();
        let caps = self.os.caps();
        let has_polled_caps = caps.memory_bytes.is_some() || caps.processes.is_some();
        if let Some(limit) = unmeasured_usage(sample.unresolved, has_polled_caps) {
            return Some(limit);
        }
        let members = sample.members;
        let Some(memory) = total_memory(&members, caps.memory_bytes.is_some(), footprint, gone)
        else {
            return Some((Limit::Unmeasured, 0));
        };
        let processes = u32::try_from(members.len()).unwrap_or(u32::MAX);
        self.os.shared.sample(memory, processes, 0);
        if let Some(cap) = caps.memory_bytes.filter(|&cap| memory > cap) {
            return Some((Limit::Memory, cap));
        }
        if let Some(cap) = caps.processes.filter(|&cap| processes > cap) {
            return Some((Limit::Processes, u64::from(cap)));
        }
        None
    }

    pub(crate) async fn changed(&mut self) {
        std::future::pending::<()>().await;
    }

    /// Freezes the group and every member, then kills them. Called while the leader is
    /// unreaped, so the group id is still its own; each other member is signalled only while its
    /// start time still matches.
    pub(crate) fn kill(&mut self) {
        let members = self.members().members;
        for signal in [Signal::STOP, Signal::KILL] {
            if let Some(pgid) = Pid::from_raw(self.os.pgid) {
                let _ = rustix::process::kill_process_group(pgid, signal);
            }
            for &(pid, start) in &members {
                if let Some(start) = start {
                    signal_checked(pid, start, signal);
                }
            }
        }
    }

    pub(crate) fn after_exit(&mut self) -> Option<(Limit, u64)> {
        None
    }

    /// Whether any process of the unit is left. A live member that cannot be read or signalled
    /// (another user's process, say) keeps this true until the unit is stopped or a cap trips:
    /// the unit is not finished while it runs.
    ///
    /// It also refreshes the unit's process count: after the main process exits the last
    /// poll's count (which still included it) is otherwise never replaced, and a command that
    /// left nothing would be reported as leaving a process behind.
    pub(crate) fn alive(&mut self) -> bool {
        let members = self.members().members;
        let count = u32::try_from(members.len()).unwrap_or(u32::MAX);
        self.os
            .shared
            .processes
            .store(count, std::sync::atomic::Ordering::Relaxed);
        !members.is_empty() || !self.known.is_empty()
    }

    /// After the leader is reaped: kills every member whose start time still matches. Darwin has
    /// no pidfd, so a reuse between the check and the signal is a residual; a process that left
    /// the group and was reparented before a poll saw it escapes. Members with no readable
    /// start time prevent exit confirmation. The reaped leader's numeric id is never signalled.
    pub(crate) async fn kill_remaining(&mut self) {
        for _ in 0..50 {
            let members = self.members().members;
            if members.is_empty() && self.known.is_empty() {
                break;
            }
            for (pid, start) in members {
                if let Some(start) = start {
                    signal_checked(pid, start, Signal::KILL);
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

struct TreeSample {
    members: Vec<(i32, Option<u64>)>,
    unresolved: bool,
}

/// `SSTOP` of `sys/proc.h`.
const STOPPED: u32 = 4;

fn signal_checked(pid: i32, start: u64, signal: Signal) {
    if started(pid) == Some(start)
        && let Some(pid) = Pid::from_raw(pid)
    {
        let _ = rustix::process::kill_process(pid, signal);
    }
}

/// Whether `pid` is certainly gone: probing it says no such process (a process owned by another
/// user answers "not permitted", so it is not gone). A zombie has exited and holds no memory, so
/// it counts as gone.
fn gone(pid: i32) -> bool {
    pid_absent(pid) || bsd_info(pid).is_some_and(|info| info.pbi_status == ZOMBIE)
}

fn pid_absent(pid: i32) -> bool {
    Pid::from_raw(pid)
        .is_none_or(|pid| rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH))
}

/// The memory the members use together, or `None` when a memory cap is set and one member that is
/// not gone cannot be read: the unit is then stopped, not left unmeasured. A member with no start
/// time is such a member whenever its use cannot be read. `read` gives a member's footprint and
/// `gone` whether it has exited.
fn total_memory(
    members: &[(i32, Option<u64>)],
    capped: bool,
    read: impl Fn(i32) -> Option<u64>,
    gone: impl Fn(i32) -> bool,
) -> Option<u64> {
    let mut memory = 0_u64;
    for &(pid, _) in members {
        match read(pid) {
            Some(bytes) => memory += bytes,
            None if capped && !gone(pid) => return None,
            None => {}
        }
    }
    Some(memory)
}

/// `proc_pidinfo`'s BSD info for `pid`, or `None` when it cannot be read. The nonzero argument
/// asks for zombies too: with 0 the call answers "no such process" for a child that exited and
/// is not reaped yet, while a signal probe still finds it, so it would look unreadable.
fn bsd_info(pid: i32) -> Option<libc::proc_bsdinfo> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    // SAFETY: `info` is a buffer of exactly `size` bytes for the structure the call fills in.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            1,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if filled != size {
        return None;
    }
    // SAFETY: the call filled the whole structure.
    Some(unsafe { info.assume_init() })
}

/// When `pid` started (microseconds since the epoch), or `None` when it cannot be read.
fn started(pid: i32) -> Option<u64> {
    let info = bsd_info(pid)?;
    Some(
        info.pbi_start_tvsec
            .saturating_mul(1_000_000)
            .saturating_add(info.pbi_start_tvusec),
    )
}

/// `pbi_status` of a zombie (`SZOMB` in `<sys/proc.h>`): exited, not yet reaped.
const ZOMBIE: u32 = 5;

/// The unit member for `pid` with its start time, or `None` when it is gone: a process whose
/// start time cannot be read stays a member unless it is certainly gone.
fn member(
    pid: i32,
    started: impl Fn(i32) -> Option<u64>,
    gone: impl Fn(i32) -> bool,
) -> Option<(i32, Option<u64>)> {
    (!gone(pid)).then(|| (pid, started(pid)))
}

/// Lists process ids with one of libproc's listing calls into a zeroed buffer. The calls return a
/// count or a byte count depending on the call and release, so the nonzero ids are taken from
/// the buffer itself.
fn list(call: impl FnOnce(*mut libc::c_void, libc::c_int) -> libc::c_int) -> Vec<i32> {
    let mut pids: Vec<libc::pid_t> = vec![0; MAX_PIDS];
    let bytes = libc::c_int::try_from(MAX_PIDS * size_of::<libc::pid_t>()).unwrap_or(0);
    if call(pids.as_mut_ptr().cast(), bytes) <= 0 {
        return Vec::new();
    }
    pids.into_iter().filter(|&pid| pid > 0).collect()
}

fn group_pids(pgid: i32) -> Vec<i32> {
    // SAFETY: the buffer is `size` bytes long and writable; the call writes at most that much.
    list(|buffer, size| unsafe { libc::proc_listpgrppids(pgid, buffer, size) })
}

fn child_pids(parent: i32) -> Vec<i32> {
    // SAFETY: as above.
    list(|buffer, size| unsafe { libc::proc_listchildpids(parent, buffer, size) })
}

/// The physical footprint of `pid` (`ri_phys_footprint`), or `None` when it cannot be read (the
/// process is gone).
#[must_use]
pub fn footprint(pid: i32) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: `info` is a buffer for exactly the structure the `RUSAGE_INFO_V2` flavour fills.
    let filled =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()) };
    if filled != 0 {
        return None;
    }
    // SAFETY: the call succeeded and filled the whole structure.
    Some(unsafe { info.assume_init() }.ri_phys_footprint)
}

/// How often the code-mode watchdog samples the worker's resident memory.
const WATCHDOG_INTERVAL: Duration = Duration::from_millis(50);

/// The code-mode worker's watchdog (#328): kills one process once its resident memory passes a
/// ceiling. It stops when dropped.
#[derive(Debug)]
pub struct Watchdog {
    tripped: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Watchdog {
    /// Watches process `pid`, a child the daemon has not reaped (so the id cannot be reused while
    /// it is watched), and kills it once its resident memory passes `ceiling` bytes.
    #[must_use]
    pub fn start(pid: u32, ceiling: u64) -> Self {
        let tripped = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&tripped);
        let task = tokio::spawn(async move {
            let Ok(pid) = libc::pid_t::try_from(pid) else {
                return;
            };
            loop {
                match resident_bytes(pid) {
                    Some(bytes) if bytes > ceiling => {
                        flag.store(true, Ordering::SeqCst);
                        if let Some(pid) = Pid::from_raw(pid) {
                            let _ = rustix::process::kill_process(pid, Signal::KILL);
                        }
                        return;
                    }
                    Some(_) => {}
                    // The process is gone.
                    None => return,
                }
                tokio::time::sleep(WATCHDOG_INTERVAL).await;
            }
        });
        Self { tripped, task }
    }

    /// Whether the watchdog killed the worker.
    #[must_use]
    pub fn tripped(&self) -> bool {
        self.tripped.load(Ordering::SeqCst)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The resident memory of `pid`, or `None` when it cannot be read (the process is gone).
#[must_use]
pub fn resident_bytes(pid: libc::pid_t) -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = libc::c_int::try_from(size_of::<libc::proc_taskinfo>()).ok()?;
    // SAFETY: `info` is a buffer of exactly `size` bytes for the structure the call fills in.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if filled != size {
        return None;
    }
    // SAFETY: the call filled the whole structure.
    Some(unsafe { info.assume_init() }.pti_resident_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_footprint_and_a_group() {
        let me = i32::try_from(std::process::id()).unwrap();
        assert!(footprint(me).is_some_and(|bytes| bytes > 0));
        assert!(resident_bytes(me).is_some_and(|bytes| bytes > 0));
        let pgid = rustix::process::getpgid(None).unwrap();
        assert!(group_pids(pgid.as_raw_nonzero().get()).contains(&me));
    }

    #[test]
    fn an_exited_child_that_is_not_reaped_is_gone_and_keeps_its_start_time() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let start = started(pid);
        assert!(start.is_some());
        assert!(!gone(pid));
        child.kill().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !gone(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let (exited, absent, seen) = (gone(pid), pid_absent(pid), started(pid));
        child.wait().unwrap();
        assert!(exited, "an unreaped exit counts as gone");
        assert!(!absent, "it was still a zombie");
        assert_eq!(seen, start);
    }

    #[test]
    fn a_member_with_no_start_time_stays_unless_it_is_gone() {
        let none = |_| None;
        assert_eq!(member(7, |_| Some(3), |_| false), Some((7, Some(3))));
        assert_eq!(member(7, none, |_| false), Some((7, None)));
        assert_eq!(member(7, none, |_| true), None);
    }

    #[test]
    fn a_member_whose_info_cannot_be_read_is_unmeasured_under_a_memory_cap() {
        // Pid 2 has no start time and no readable footprint, as a process of another user.
        let members = [(1, Some(10)), (2, None)];
        let read = |pid| (pid == 1).then_some(4096);
        assert_eq!(total_memory(&members, true, read, |_| false), None);
        // Without a memory cap nothing needs reading.
        assert_eq!(total_memory(&members, false, read, |_| false), Some(4096));
        // One that exited meanwhile is not a failure.
        assert_eq!(
            total_memory(&members, true, read, |pid| pid == 2),
            Some(4096)
        );
        // The readable ones add up.
        assert_eq!(
            total_memory(&[(1, Some(10))], true, read, |_| false),
            Some(4096)
        );
    }
}
