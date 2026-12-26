//! Whether a process runs for one of the daemon's agents, or is the user's own: one rule for the
//! command line (this process) and the daemon (a connection's peer, `imperium_core::peer`).
//!
//! **A caller is an agent only on evidence.** The climb goes up the process's ancestors and
//! looks for any of these:
//!
//! * the mark the daemon puts in the environment of every command it runs for an agent
//!   ([`SPAWNED_MARK`], the same as `imperium_tools::SPAWNED_MARK`), on the process or a living
//!   ancestor;
//! * a living ancestor that is a daemon;
//! * membership in an agent's unit (on Windows the agent job of any daemon whose job can be read,
//!   on Linux a daemon's cgroups);
//! * the WMI provider host above it, or a start by the Task Scheduler.
//!
//! Any of them is [`Verdict::Agent`]. Without one the call goes on: [`Verdict::User`] when the
//! climb reached the top (a process with no parent, or on Windows `services.exe`, `wininit.exe` or `winlogon.exe` run from
//! the system folder, elsewhere process 1) with every question on the way answered and every
//! daemon's agent job readable, and [`Verdict::Unknown`] otherwise. Unknown is recorded as such,
//! never as the user.
//!
//! **A guard, not a boundary.** An orphan that dropped the mark is not caught where no unit holds
//! it: on macOS, and on Linux without cgroups.

#[cfg(windows)]
use std::cell::OnceCell;

use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

/// Set in the environment of every command the daemon runs for an agent.
pub const SPAWNED_MARK: &str = "IMPERIUM_SPAWNED_BY_DAEMON";

/// How many ancestors are read at most.
const MAX_DEPTH: usize = 128;

/// The daemon's program name (the extension is ignored), which every command it runs for an
/// agent descends from.
const DAEMON_NAME: &str = "imperium-core";

/// What the ancestor walk found.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Something shows that an agent is behind it.
    Agent,
    /// Nothing shows an agent, and every question was answered.
    User,
    /// Nothing shows an agent, but not every question was answered. Also what a record with no
    /// caller in it reads as: never [`Self::User`].
    #[default]
    Unknown,
}

/// What the ancestor walk found. An [`Verdict::Agent`] caller is to be refused; any other goes on.
pub fn verdict() -> Verdict {
    walk().0
}

/// [`verdict`], and whether an `sshd` is above this process on Windows, where such a command is
/// not at the machine.
pub fn verdict_and_ssh() -> (Verdict, bool) {
    walk()
}

/// Whether an imperium-core runs on this machine, whichever data folder it serves. Read from the
/// process list, so neither a moved data folder nor a daemon that does not answer makes it look
/// absent.
pub fn daemon_running() -> bool {
    // A list that cannot be read may hide one, so a caller that cannot be placed stays refused.
    let Ok(mut system) = System::new() else {
        return true;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    system
        .processes()
        .values()
        .any(|process| is_daemon(process.name(), process.exe()))
}

fn is_daemon(name: &std::ffi::OsStr, exe: Option<&std::path::Path>) -> bool {
    let stem = |text: &std::ffi::OsStr| {
        std::path::Path::new(text)
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
    };
    let wanted = Some(DAEMON_NAME.to_owned());
    stem(name) == wanted || exe.and_then(|exe| stem(exe.as_os_str())) == wanted
}

/// One process as the climb needs it.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// Its environment carries [`SPAWNED_MARK`].
    pub marked: bool,
    /// Its program is the daemon's.
    pub daemon: bool,
    /// It is in an agent's cgroup (Linux).
    pub agent_unit: bool,
    /// The WMI provider host, or a process the Task Scheduler started.
    pub brokered: bool,
    /// A question about it could not be answered.
    pub unanswered: bool,
    /// It is `sshd` or a part of it.
    pub sshd: bool,
    /// A system root: nothing above it matters.
    pub root: bool,
    /// Neither a zombie nor dead.
    pub alive: bool,
    /// Its environment could be read and is not empty.
    pub environment_known: bool,
    pub parent: Option<u32>,
    /// When it started, in seconds since the epoch; 0 when it could not be read.
    pub started: u64,
}

/// What [`climb`] found.
#[derive(Debug, Default)]
pub struct Climbed {
    /// A mark, a daemon above or an agent's unit.
    pub agent: bool,
    /// A system service started it, or something above it, for somebody.
    pub brokered: bool,
    /// It reached the top and every question on the way was answered.
    pub complete: bool,
    /// The `sshd` processes passed, nearest first.
    pub sshd: Vec<u32>,
}

/// Climbs from `pid` through `lookup`, as far as the processes above it can be followed.
pub fn climb(mut pid: u32, lookup: impl Fn(u32) -> Option<Entry>) -> Climbed {
    let mut climbed = Climbed::default();
    let mut unanswered = false;
    let mut below = 0;
    for depth in 0..MAX_DEPTH {
        let Some(entry) = lookup(pid) else {
            break;
        };
        // Started after its child: the parent exited and its id was taken again.
        if below != 0 && entry.started > below {
            break;
        }
        // This process itself is never the daemon; only its ancestors are.
        climbed.agent |= entry.marked || entry.agent_unit || (depth > 0 && entry.daemon);
        climbed.brokered |= entry.brokered;
        unanswered |= entry.unanswered || (entry.started == 0 && !entry.root);
        if entry.sshd {
            climbed.sshd.push(pid);
        }
        if entry.root {
            climbed.complete = !unanswered;
            break;
        }
        match entry.parent {
            Some(parent) if parent != pid => {
                below = entry.started;
                pid = parent;
            }
            // No parent at all: the top.
            _ => {
                climbed.complete = !unanswered;
                break;
            }
        }
    }
    climbed
}

/// The process table as it was when this was made.
pub struct Table {
    /// `None` when the system could not be opened: the table is then empty.
    system: Option<System>,
    /// The process of the Task Scheduler; `None` when it could not be asked.
    #[cfg(windows)]
    scheduler: OnceCell<Option<Option<u32>>>,
}

impl Table {
    #[must_use]
    pub fn now() -> Self {
        let mut system = System::new().ok();
        if let Some(system) = &mut system {
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing()
                    .with_environ(UpdateKind::Always)
                    .with_exe(UpdateKind::Always),
            );
        }
        Table {
            system,
            #[cfg(windows)]
            scheduler: OnceCell::new(),
        }
    }

    /// The running daemons, whichever data folder each serves.
    #[must_use]
    pub fn daemons(&self) -> Vec<u32> {
        self.system
            .iter()
            .flat_map(System::processes)
            .filter(|(_, process)| is_daemon(process.name(), process.exe()))
            .map(|(pid, _)| pid.as_u32())
            .collect()
    }

    #[must_use]
    pub fn entry(&self, pid: u32) -> Option<Entry> {
        let process = self.system.as_ref()?.process(Pid::from_u32(pid))?;
        let mark = format!("{SPAWNED_MARK}=");
        let name = process.name().to_string_lossy().to_ascii_lowercase();
        let entry = Entry {
            marked: process
                .environ()
                .iter()
                .any(|entry| entry.to_string_lossy().starts_with(&mark)),
            daemon: is_daemon(process.name(), process.exe()),
            sshd: name.starts_with("sshd"),
            alive: !matches!(
                process.status(),
                ProcessStatus::Zombie | ProcessStatus::Dead
            ),
            environment_known: !process.environ().is_empty(),
            parent: process.parent().map(Pid::as_u32),
            started: process.start_time(),
            ..Entry::default()
        };
        #[cfg(windows)]
        let entry = self.of_windows(pid, &name, entry);
        #[cfg(not(windows))]
        let entry = of_unix(pid, entry);
        Some(entry)
    }

    /// What only Windows tells.
    #[cfg(windows)]
    fn of_windows(&self, pid: u32, name: &str, mut entry: Entry) -> Entry {
        use imperium_limits::windows::{is_system_program, process_created, service_process};

        if entry.started == 0 {
            entry.started = process_created(pid).unwrap_or(0);
        }
        entry.root = matches!(name, "services.exe" | "wininit.exe" | "winlogon.exe")
            && is_system_program(pid, name);
        let scheduler = self
            .scheduler
            .get_or_init(|| service_process("Schedule").ok());
        let wmi = name == "wmiprvse.exe";
        entry.brokered =
            wmi || matches!(scheduler, Some(Some(scheduler)) if entry.parent == Some(*scheduler));
        entry.unanswered = scheduler.is_none();
        entry
    }
}

/// What only Linux and macOS tell.
#[cfg(not(windows))]
fn of_unix(pid: u32, mut entry: Entry) -> Entry {
    entry.root = pid == 1;
    #[cfg(target_os = "linux")]
    match std::fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        Ok(text) => entry.agent_unit = in_agents_unit(&text),
        Err(_) => entry.unanswered = true,
    }
    entry
}

/// Whether the text of `/proc/<pid>/cgroup` puts the process in an agent's cgroup: a daemon's
/// unit below `total`, or a code-mode worker's.
#[cfg(any(target_os = "linux", test))]
fn in_agents_unit(cgroup: &str) -> bool {
    cgroup.lines().any(|line| {
        let mut total = false;
        line.rsplit(':')
            .next()
            .unwrap_or_default()
            .split('/')
            .any(|part| {
                let unit = total && part.starts_with("u-");
                total |= part == "total";
                unit || part.starts_with("imperium-script-")
            })
    })
}

fn walk() -> (Verdict, bool) {
    if std::env::var_os(SPAWNED_MARK).is_some() {
        return (Verdict::Agent, false);
    }
    let pid = std::process::id();
    let table = Table::now();
    let climbed = climb(pid, |pid| table.entry(pid));
    // Over SSH on Windows the command is not at the machine, as for the daemon.
    let ssh = cfg!(windows) && !climbed.sshd.is_empty();
    if ssh && !(climbed.agent || climbed.brokered) {
        return (Verdict::Unknown, ssh);
    }
    #[cfg(windows)]
    let membership = membership(
        pid,
        &table.daemons(),
        imperium_limits::windows::in_agent_job,
    );
    #[cfg(not(windows))]
    let membership = Membership::Outside;
    (settle(&climbed, membership), ssh)
}

/// Where a process stands to the agent jobs of the running daemons (Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
    /// In the job of one of them.
    Inside,
    /// In none, and every command a daemon starts for an agent would be in one.
    Outside,
    /// In none that can be read, and an agent's process could be in none either: no daemon
    /// runs, or one of them has no job.
    NotEnforced,
}

/// Asks `in_job(daemon, process)` for every daemon. A process that bears the daemon's name but has
/// no job of its own (a helper the daemon starts from its own program) is covered when it is in
/// another daemon's job: whatever it starts is in that job too.
pub fn membership(
    process: u32,
    daemons: &[u32],
    in_job: impl Fn(u32, u32) -> std::io::Result<bool>,
) -> Membership {
    let inside = |daemon: u32, process: u32| in_job(daemon, process).unwrap_or(false);
    if daemons.iter().any(|&daemon| inside(daemon, process)) {
        return Membership::Inside;
    }
    let enforced = |daemon: u32| {
        in_job(daemon, process).is_ok()
            || daemons
                .iter()
                .any(|&other| other != daemon && inside(other, daemon))
    };
    if !daemons.is_empty() && daemons.iter().all(|&daemon| enforced(daemon)) {
        Membership::Outside
    } else {
        Membership::NotEnforced
    }
}

/// The verdict from the climb and the agent jobs.
#[must_use]
pub fn settle(climbed: &Climbed, membership: Membership) -> Verdict {
    if climbed.agent || climbed.brokered || membership == Membership::Inside {
        Verdict::Agent
    } else if climbed.complete && membership == Membership::Outside {
        Verdict::User
    } else {
        Verdict::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn the_daemon_is_known_by_name_or_program_whatever_the_case_or_extension() {
        assert!(is_daemon(OsStr::new("imperium-core"), None));
        assert!(is_daemon(OsStr::new("Imperium-Core.EXE"), None));
        assert!(is_daemon(
            OsStr::new("x"),
            Some(Path::new("/opt/imperium-core"))
        ));
        assert!(!is_daemon(
            OsStr::new("imperium"),
            Some(Path::new("/opt/imperium"))
        ));
        assert!(!is_daemon(OsStr::new("imperium-core-helper"), None));
    }

    /// A process table for [`climb`]: `(pid, parent, started, name)`. `services.exe` and pid 1
    /// are system roots, `marked` carries the mark.
    fn table(rows: &[(u32, Option<u32>, u64, &str)]) -> impl Fn(u32) -> Option<Entry> {
        let rows: Vec<_> = rows
            .iter()
            .map(|&(pid, parent, started, name)| (pid, parent, started, name.to_owned()))
            .collect();
        move |pid| {
            rows.iter()
                .find(|row| row.0 == pid)
                .map(|(pid, parent, started, name)| Entry {
                    marked: name == "marked",
                    daemon: is_daemon(OsStr::new(name), None),
                    brokered: name == "WmiPrvSE.exe",
                    root: *pid == 1 || name == "services.exe",
                    parent: *parent,
                    started: *started,
                    ..Entry::default()
                })
        }
    }

    fn found(rows: &[(u32, Option<u32>, u64, &str)]) -> Verdict {
        settle(&climb(30, table(rows)), Membership::Outside)
    }

    #[test]
    fn a_chain_to_a_system_root_is_the_users_whatever_is_gone_above_it() {
        let packaged = [
            (30, Some(20), 500, "imperium.exe"),
            (20, Some(15), 400, "app.exe"),
            (15, Some(12), 300, "sihost.exe"),
            (12, Some(10), 200, "svchost.exe"),
            (10, Some(4), 0, "services.exe"),
        ];
        assert_eq!(found(&packaged), Verdict::User);
        let unix = [(30, Some(1), 300, "imperium"), (1, Some(0), 0, "init")];
        assert_eq!(found(&unix), Verdict::User);
    }

    #[test]
    fn a_mark_a_daemon_above_or_a_service_start_is_an_agent() {
        for above in ["marked", "imperium-core", "WmiPrvSE.exe"] {
            let rows = [(30, Some(20), 300, "imperium"), (20, None, 200, above)];
            assert_eq!(found(&rows), Verdict::Agent, "{above}");
        }
        // The process itself bearing the daemon's name is not the daemon above it.
        let itself = [(30, None, 300, "imperium-core")];
        assert_eq!(found(&itself), Verdict::User);
    }

    #[test]
    fn what_cannot_be_answered_is_unknown_and_no_evidence() {
        let deep: Vec<_> = (30..=30 + MAX_DEPTH as u32)
            .map(|pid| (pid, Some(pid + 1), 10_000 - u64::from(pid), "sh"))
            .collect();
        for rows in [
            // A parent that exited, and one whose id a newer process has.
            &[(30, Some(20), 300, "cmd.exe")][..],
            &[(30, Some(20), 300, "cmd.exe"), (20, None, 350, "marked")],
            // No parent and no start time, as of another user's process.
            &[(30, Some(20), 300, "zsh"), (20, None, 0, "login")],
            &deep,
        ] {
            assert_eq!(found(rows), Verdict::Unknown, "{}", rows[0].3);
        }
        assert_eq!(
            settle(&climb(99, table(&[])), Membership::Outside),
            Verdict::Unknown
        );
        // A parent started in the same second as its child is still the parent.
        let same_second = [(30, Some(1), 200, "cmd"), (1, None, 200, "init")];
        assert_eq!(found(&same_second), Verdict::User);
    }

    #[test]
    fn an_agents_cgroup_is_told_from_a_desktops() {
        let unit = "0::/user.slice/x/imperium-core-7-a.scope/total/s-1/u-4\n";
        assert!(in_agents_unit(unit));
        assert!(in_agents_unit("0::/a/imperium-script-7-1\n"));
        let desktop = "0::/user.slice/user@1000.service/app.slice/app-gnome-t-9.scope\n";
        assert!(!in_agents_unit(desktop));
        assert!(!in_agents_unit("0::/user.slice/a/run-u12.service\n"));
    }

    /// The agent jobs of a machine for [`membership`]: `(daemon, the processes in its job)`; a
    /// daemon not listed has no job.
    fn jobs(rows: &[(u32, &[u32])]) -> impl Fn(u32, u32) -> std::io::Result<bool> {
        move |daemon, process| {
            rows.iter()
                .find(|row| row.0 == daemon)
                .map(|row| row.1.contains(&process))
                .ok_or_else(|| std::io::ErrorKind::NotFound.into())
        }
    }

    fn whole() -> Climbed {
        Climbed {
            complete: true,
            ..Climbed::default()
        }
    }

    #[test]
    fn a_process_in_a_daemons_job_is_an_agents_whatever_the_walk_found() {
        let one = membership(30, &[8], jobs(&[(8, &[30])]));
        assert_eq!(one, Membership::Inside);
        // Another daemon without a job does not hide it.
        let beside = membership(30, &[4, 8], jobs(&[(8, &[30])]));
        assert_eq!(beside, Membership::Inside);
        assert_eq!(settle(&whole(), Membership::Inside), Verdict::Agent);
    }

    #[test]
    fn a_job_that_cannot_be_asked_leaves_the_caller_unknown() {
        let outside = membership(30, &[4, 8], jobs(&[(4, &[]), (8, &[31])]));
        assert_eq!(settle(&whole(), outside), Verdict::User);
        for unasked in [
            membership(30, &[], jobs(&[])),
            membership(30, &[4, 8], jobs(&[(8, &[31])])),
        ] {
            assert_eq!(unasked, Membership::NotEnforced);
            assert_eq!(settle(&whole(), unasked), Verdict::Unknown);
        }
    }

    #[test]
    fn a_daemons_helper_in_its_job_needs_no_job_of_its_own() {
        // 12 runs the daemon's program and has no job, but is in the job of 8.
        let helper = membership(30, &[8, 12], jobs(&[(8, &[12])]));
        assert_eq!(helper, Membership::Outside);
    }
}
