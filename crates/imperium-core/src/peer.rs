//! Whether a local connection comes from a process the daemon did not start.
//!
//! Trust in a mod and "approved at a prompt" are grants only a person at a terminal may make
//! (`mods.install` with `trusted` or `interactive`). The daemon cannot see the terminal, but on
//! the local socket the operating system tells it which process is calling (`SO_PEERCRED`, or
//! `GetNamedPipeClientProcessId`), and every command an agent runs (`run_command`, background
//! commands, hooks, the OS sandbox and container runners) is a descendant of the daemon and
//! carries [`SPAWNED_MARK`]. So a grant is honoured only for a caller on the local socket, and
//! **refused only on evidence that an agent is behind it** (the rule of
//! [`imperium_local::caller`], shared with the command line). What cannot be answered about its
//! ancestors is no evidence. Refused are:
//!
//! * a caller that is not the process that connected: gone, a zombie, or one that started after
//!   the connection was accepted (its id was taken again);
//! * an agent's: the mark, a daemon above, an agent's unit;
//! * one a system service started (WMI, the Task Scheduler), unless it is the installed desktop
//!   app, proven through its process (`app_identity`);
//! * anything through `sshd` (a command run over SSH, including `ssh localhost`, gets no grant:
//!   run it at the machine's own terminal).
//!
//! A daemon that an agent started makes no grant at all ([`note_how_started`]).
//!
//! **Evaluation sessions** have one exception, [`is_remote_ssh`]: their options may also be given
//! by a person logged in over SSH from another machine. The same walk applies (the daemon and the
//! mark refuse as ever), and the client's address must be known from the system and be another
//! machine's (`ssh.rs`), so that `ssh` from this machine to itself gives an agent nothing. A client
//! forwarded over SSH, whose peer is `sshd` itself, stays refused: its process is not known. What
//! the address cannot show is a login that hops through another machine and back.
//!
//! **An administrator's SSH session on Windows** is elevated, so a daemon that is not cannot read
//! its environment, and it stays refused (#687). Being elevated below a remote `sshd` does not show
//! that no agent started the process:
//!
//! * A person may run a second, elevated daemon in such a session. The commands of its agents are
//!   elevated and below the same `sshd`, and the mark they carry is what cannot be read.
//! * Admitting only a chain of known shells up to `sshd` would leave that daemon's commands out
//!   only while every process between them runs. The id of one that has exited may since be that
//!   of a shell of the session, and only the times at which both started tell such a parent from
//!   the real one. `sysinfo` has no start time (0) for a process the daemon may not open, such as
//!   the `sshd` service.
//!
//! Accepting one therefore needs start times that do not depend on opening the process.
//!
//! A guard, not a boundary against an agent that is trying to evade it. It stops the mistake and
//! the plain case, an agent's shell running the CLI.
//!
//! **On a server** (`daemon.server`) no grant is made at all, whatever the peer: [`may_grant`]
//! takes the daemon's state and refuses before any process is looked at, so every caller
//! inherits it. A daemon in a container cannot tell from its own `/proc` that it is in one
//! (Docker, Podman, distrobox and toolbox mount a fresh `/proc`), so server mode is the rule
//! there, set by the image.

use std::net::IpAddr;
use std::sync::OnceLock;

use crate::app_identity::{Identify as _, InstalledApp, Peer};

use imperium_local::caller::{Entry, Membership, Table, climb};

mod ssh;

/// How much later than the accept time a peer may have started, in seconds, for clock rounding.
const START_SLACK_SECS: u64 = 2;

/// Why a grant was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The daemon runs as a server (`daemon.server`): nobody makes grants there.
    Server,
    /// The peer failed the checks of the module documentation.
    NotAPerson,
}

/// What shows that a caller is not the user at this machine, for a refusal to say.
pub(crate) const EVIDENCE: &str = "it, or a process above it, is an agent's (the mark, the \
     daemon or an agent's job), it came through SSH, or a system service (WMI, the Task \
     Scheduler) started it";

/// Whether the process `peer`, whose connection to `daemon` was accepted at `accepted_at` (Unix
/// seconds), may make grants: never on a server, otherwise see the module documentation.
/// `identity` is the same connection's, for the installed desktop app.
pub(crate) fn may_grant(
    daemon: &crate::DaemonState,
    identity: Option<&Peer>,
    peer: u32,
    accepted_at: u64,
) -> Result<(), Refused> {
    if daemon.settings().daemon.server {
        return Err(Refused::Server);
    }
    let app = || is_app(daemon, identity);
    if judged(peer, std::process::id(), Some(accepted_at), app) {
        Ok(())
    } else {
        Err(Refused::NotAPerson)
    }
}

/// Whether the connection's other end is the installed desktop app.
pub(crate) fn is_app(daemon: &crate::DaemonState, identity: Option<&Peer>) -> bool {
    InstalledApp::of(daemon).identify(identity).is_ok()
}

/// The walk of [`may_grant`] for a daemon with process id `daemon`; `accepted_at` of `None`
/// skips the check that the peer did not start after its connection. `app` is asked only where
/// being the desktop app decides.
pub(crate) fn judged(
    peer: u32,
    daemon: u32,
    accepted_at: Option<u64>,
    app: impl FnOnce() -> bool,
) -> bool {
    on_this_machine(|machine| match caller(machine, peer, daemon, accepted_at) {
        Caller::Person => true,
        Caller::Brokered => app(),
        Caller::OverSsh(_) | Caller::NotAPerson => false,
    })
}

/// [`judged`] for a peer that is not the desktop app.
#[cfg(test)]
pub(crate) fn may_grant_from(peer: u32, daemon: u32, accepted_at: Option<u64>) -> bool {
    judged(peer, daemon, accepted_at, || false)
}

/// Whether this daemon was started by an agent: it carries the mark, is below a process that
/// does or below another daemon, or is in an agent's unit or another daemon's agent job. Asked
/// once, when the daemon starts, while what started it is still there. On Windows this also makes
/// the daemon's agent job, so that its agents' processes can be told by it.
pub(crate) fn note_how_started() -> bool {
    static BY_AN_AGENT: OnceLock<bool> = OnceLock::new();
    *BY_AN_AGENT.get_or_init(|| {
        // A daemon that cannot make the job runs no agent commands.
        #[cfg(windows)]
        let _ = imperium_limits::windows::agent_job_unavailable();
        if std::env::var_os(imperium_tools::SPAWNED_MARK).is_some() {
            return true;
        }
        let me = std::process::id();
        let table = Table::now();
        let climbed = climb(me, |pid| table.entry(pid));
        #[cfg(windows)]
        let jobbed = table.daemons().into_iter().any(|other| {
            other != me && imperium_limits::windows::in_agent_job(other, me).unwrap_or(false)
        });
        #[cfg(not(windows))]
        let jobbed = false;
        climbed.agent || jobbed
    })
}

/// Whether the process `peer`, whose connection to `daemon` was accepted at `accepted_at` (Unix
/// seconds), was started by a person logged in over SSH from another machine: see the module
/// documentation. Never on a server. It makes no grant; only the options of an evaluation session
/// ask it.
pub(crate) fn is_remote_ssh(daemon: &crate::DaemonState, peer: u32, accepted_at: u64) -> bool {
    if daemon.settings().daemon.server {
        return false;
    }
    on_this_machine(|machine| {
        let Caller::OverSsh(sshd) = caller(machine, peer, std::process::id(), Some(accepted_at))
        else {
            return false;
        };
        machine.ssh_clients(&sshd).is_some_and(|clients| {
            !clients.is_empty()
                && clients
                    .iter()
                    .all(|client| machine.is_another_machine(*client))
        })
    })
}

/// What the checks ask of the machine: [`ThisMachine`], or a test's own.
trait Machine {
    fn process(&self, pid: u32) -> Option<Entry>;
    /// Where `pid` stands to the agent jobs of the running daemons, `daemon` among them
    /// (Windows; elsewhere the climb reads the units).
    fn jobs(&self, daemon: u32, pid: u32) -> Membership;
    /// Whether the daemon `daemon` was started by an agent.
    fn daemon_is_an_agents(&self, daemon: u32) -> bool;
    /// The clients that a session under the processes `sshd` (nearest first) may come from;
    /// `None` when that cannot be established.
    fn ssh_clients(&self, sshd: &[u32]) -> Option<Vec<IpAddr>>;
    /// Whether `client` is certainly not this machine's.
    fn is_another_machine(&self, client: IpAddr) -> bool;
}

/// The process table as it was when this was made, and the system's own networking.
struct ThisMachine {
    table: Table,
}

impl Machine for ThisMachine {
    fn process(&self, pid: u32) -> Option<Entry> {
        self.table.entry(pid)
    }

    fn jobs(&self, daemon: u32, pid: u32) -> Membership {
        #[cfg(windows)]
        {
            let mut daemons = self.table.daemons();
            if !daemons.contains(&daemon) {
                daemons.push(daemon);
            }
            let in_job = imperium_limits::windows::in_agent_job;
            imperium_local::caller::membership(pid, &daemons, in_job)
        }
        #[cfg(not(windows))]
        {
            let _ = (daemon, pid);
            Membership::Outside
        }
    }

    fn daemon_is_an_agents(&self, daemon: u32) -> bool {
        daemon == std::process::id() && note_how_started()
    }

    fn ssh_clients(&self, sshd: &[u32]) -> Option<Vec<IpAddr>> {
        ssh::clients(sshd)
    }

    fn is_another_machine(&self, client: IpAddr) -> bool {
        ssh::is_another_machine(client)
    }
}

/// Runs `ask` on this machine, or on the one a test put in its place (`testing::pretend`).
fn on_this_machine(ask: impl FnOnce(&dyn Machine) -> bool) -> bool {
    #[cfg(test)]
    if let Some(machine) = testing::pretended() {
        return ask(&machine);
    }
    ask(&ThisMachine {
        table: Table::now(),
    })
}

/// What the walk makes of a caller.
#[derive(Debug, PartialEq, Eq)]
enum Caller {
    /// Nothing shows that it is not the user's on this machine.
    Person,
    /// One that passes every check but for running under these `sshd` processes, nearest first.
    OverSsh(Vec<u32>),
    /// Nothing but a system service having started it: a person only as the desktop app.
    Brokered,
    NotAPerson,
}

fn caller(machine: &dyn Machine, peer: u32, daemon: u32, accepted_at: Option<u64>) -> Caller {
    // PID 0 is what a peer outside the daemon's PID namespace reads as (the host's `sshd`
    // forwarding into a container): nobody to vouch for.
    if peer == 0 || peer == daemon || machine.daemon_is_an_agents(daemon) {
        return Caller::NotAPerson;
    }
    // The peer itself: the process that connected, and not `sshd` forwarding for one elsewhere.
    let Some(process) = machine.process(peer) else {
        return Caller::NotAPerson;
    };
    if !process.alive
        || accepted_at.is_some_and(|at| process.started > at.saturating_add(START_SLACK_SECS))
        || process.sshd
    {
        return Caller::NotAPerson;
    }
    let climbed = climb(peer, |pid| {
        let mut entry = machine.process(pid)?;
        entry.daemon |= pid == daemon;
        Some(entry)
    });
    let jobs = machine.jobs(daemon, peer);
    if climbed.agent || jobs == Membership::Inside {
        Caller::NotAPerson
    } else if climbed.sshd.is_empty() {
        if climbed.brokered {
            Caller::Brokered
        } else {
            Caller::Person
        }
    } else if climbed.complete && jobs == Membership::Outside && process.environment_known {
        // A login from elsewhere opens something, so it is vouched for only in full: the mark is
        // what tells an agent's command in such a session.
        Caller::OverSsh(climbed.sshd)
    } else {
        Caller::NotAPerson
    }
}

#[cfg(feature = "handover")]
/// Whether the local process `peer` is one an agent ran: it carries the spawn mark, runs below a
/// daemon or an agent's unit, or is in the daemon's job. A forwarding `sshd` is not.
pub(crate) fn is_agents(peer: u32) -> bool {
    let daemon = std::process::id();
    on_this_machine(|machine| {
        let climbed = climb(peer, |pid| {
            let mut entry = machine.process(pid)?;
            entry.daemon |= pid == daemon;
            Some(entry)
        });
        climbed.agent || machine.jobs(daemon, peer) == Membership::Inside
    })
}

/// Whether `peer` is the operator's own shell, at this machine or over SSH, for the calls that
/// settle a handed-over session on a server: never `sshd` itself (a forwarded socket), a process
/// an agent ran or one only a system service vouches for.
pub(crate) fn may_operate(peer: u32, accepted_at: u64) -> bool {
    let daemon = std::process::id();
    on_this_machine(|machine| {
        matches!(
            caller(machine, peer, daemon, Some(accepted_at)),
            Caller::Person | Caller::OverSsh(_)
        )
    })
}

/// A machine for tests, in place of the one they run on.
#[cfg(test)]
pub(crate) mod testing {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::net::IpAddr;

    use super::{Entry, Machine, Membership};

    /// The `imperium` command of a [`FakeMachine`].
    pub(crate) const COMMAND: u32 = 4_000_000_010;
    const SHELL: u32 = 4_000_000_009;
    const SSHD_SESSION: u32 = 4_000_000_008;
    const SSHD: u32 = 4_000_000_007;
    /// Another daemon, in the SSH session.
    const ENGINE: u32 = 4_000_000_006;
    /// A process that is in no table.
    const GONE: u32 = 4_000_000_005;
    const TOP: u32 = 4_000_000_004;
    const APP: u32 = 4_000_000_003;
    const SIHOST: u32 = 4_000_000_002;
    const SVCHOST: u32 = 4_000_000_001;
    const SERVICES: u32 = 4_000_000_000;

    /// A daemon that the processes a test starts itself are not below, with an agent job where
    /// there are agent jobs (Windows), so that they can be told to be outside it.
    pub(crate) struct OtherDaemon {
        pub(crate) pid: u32,
        /// What its agent left behind: a process whose parent has exited (Windows).
        #[cfg(windows)]
        pub(crate) orphan: u32,
        #[cfg(windows)]
        pub(super) process: std::process::Child,
    }

    #[cfg(windows)]
    impl Drop for OtherDaemon {
        fn drop(&mut self) {
            drop(self.process.stdin.take());
            let _ = self.process.wait();
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn some_other_daemon() -> OtherDaemon {
        OtherDaemon { pid: u32::MAX - 1 }
    }

    /// Starts a command that prints the id of a process it starts, and exits.
    #[cfg(windows)]
    pub(crate) const LEAVE_AN_ORPHAN: [&str; 3] = [
        "-NoProfile",
        "-Command",
        "(Start-Process ping -ArgumentList '-n','30','127.0.0.1' -WindowStyle Hidden -PassThru).Id",
    ];

    /// The stand-in is started from the test module: the scan of spawn sites in
    /// `imperium-limits` passes over only a trailing private test module.
    #[cfg(windows)]
    pub(crate) fn some_other_daemon() -> OtherDaemon {
        super::tests::start_stand_in_daemon()
    }

    #[derive(Debug, Clone)]
    pub(crate) struct FakeMachine {
        processes: HashMap<u32, Entry>,
        clients: Option<Vec<IpAddr>>,
        own: Vec<IpAddr>,
        /// The process the daemon's agent job holds.
        jobbed: Option<u32>,
        /// A daemon's agent job cannot be asked.
        job_query_fails: bool,
        daemon_by_an_agent: bool,
    }

    impl FakeMachine {
        /// [`COMMAND`] in a shell in a terminal of this machine.
        pub(crate) fn at_the_terminal() -> Self {
            let mut machine = FakeMachine {
                processes: HashMap::new(),
                clients: None,
                own: vec!["192.0.2.1".parse().unwrap()],
                jobbed: None,
                job_query_fails: false,
                daemon_by_an_agent: false,
            };
            machine.add(COMMAND, "imperium", Some(SHELL));
            machine.add(SHELL, "bash", None);
            machine
        }

        /// [`COMMAND`] in a shell over SSH from `clients` (`None`: not known), on a machine that
        /// has the address 192.0.2.1.
        pub(crate) fn over_ssh(clients: Option<&[&str]>) -> Self {
            let mut machine = Self::at_the_terminal();
            machine.clients =
                clients.map(|all| all.iter().map(|client| client.parse().unwrap()).collect());
            machine.add(SHELL, "bash", Some(SSHD_SESSION));
            machine.add(SSHD_SESSION, "sshd-session", Some(SSHD));
            machine.add(SSHD, "sshd", None);
            machine
        }

        fn add(&mut self, pid: u32, name: &str, parent: Option<u32>) {
            let process = Entry {
                parent,
                started: 1,
                alive: true,
                environment_known: true,
                sshd: name.starts_with("sshd"),
                root: matches!(name, "services.exe" | "wininit.exe"),
                ..Entry::default()
            };
            self.processes.insert(pid, process);
        }

        /// The shell's parent exited.
        pub(crate) fn parent_gone(mut self) -> Self {
            self.processes.get_mut(&SHELL).unwrap().parent = Some(GONE);
            self
        }

        /// The shell's parent id was taken by a process that started after the shell.
        pub(crate) fn parent_reused(mut self) -> Self {
            self.add(GONE, "other", None);
            self.processes.get_mut(&GONE).unwrap().started = 2;
            self.processes.get_mut(&SHELL).unwrap().parent = Some(GONE);
            self
        }

        /// A packaged app's chain: the command's shell, below the app, `sihost.exe`, a service
        /// host whose start time is read from the system, and `services.exe`, whose own parent
        /// exited.
        pub(crate) fn packaged_app(mut self) -> Self {
            let chain = [SHELL, APP, SIHOST, SVCHOST, SERVICES];
            let names = [
                "bash",
                "app.exe",
                "sihost.exe",
                "svchost.exe",
                "services.exe",
            ];
            for (index, pid) in chain.into_iter().enumerate() {
                let parent = chain.get(index + 1).copied().unwrap_or(GONE);
                self.add(pid, names[index], Some(parent));
            }
            self
        }

        /// The daemon runs below the command's shell's parent: the shell is the daemon's child.
        pub(crate) fn below(mut self, daemon: u32) -> Self {
            self.processes.get_mut(&SHELL).unwrap().parent = Some(daemon);
            self.add(daemon, "imperium-core", None);
            self
        }

        /// A service stands between the shell and the top (WMI, the Task Scheduler).
        pub(crate) fn started_by_a_service(mut self) -> Self {
            self.processes.get_mut(&SHELL).unwrap().brokered = true;
            self
        }

        /// The command's shell is in an agent's unit (Linux).
        pub(crate) fn in_an_agents_unit(mut self) -> Self {
            self.processes.get_mut(&SHELL).unwrap().agent_unit = true;
            self
        }

        /// The shell's parent is another user's, of which nothing is told (macOS's `login`).
        pub(crate) fn under_an_unreadable_parent(mut self) -> Self {
            self.add(APP, "login", None);
            let login = self.processes.get_mut(&APP).unwrap();
            login.started = 0;
            login.environment_known = false;
            self.processes.get_mut(&SHELL).unwrap().parent = Some(APP);
            self
        }

        pub(crate) fn job_query_fails(mut self) -> Self {
            self.job_query_fails = true;
            self
        }

        pub(crate) fn daemon_started_by_an_agent(mut self) -> Self {
            self.daemon_by_an_agent = true;
            self
        }

        /// The command is in the daemon's agent job.
        pub(crate) fn in_the_agent_job(mut self) -> Self {
            self.jobbed = Some(COMMAND);
            self
        }

        /// The top of an SSH login's tree is `name`, whose own parent exited.
        pub(crate) fn ssh_under(mut self, name: &str) -> Self {
            self.add(TOP, name, Some(GONE));
            self.processes.get_mut(&SSHD).unwrap().parent = Some(TOP);
            self
        }

        /// The command carries the spawn mark.
        pub(crate) fn marked(self) -> Self {
            self.marked_at(COMMAND)
        }

        /// The daemon cannot read the command's environment, as when the command is elevated and
        /// the daemon is not (an administrator's SSH session on Windows).
        pub(crate) fn unreadable(mut self) -> Self {
            self.processes.get_mut(&COMMAND).unwrap().environment_known = false;
            self
        }

        /// The command's shell was started by an agent of another daemon that a person
        /// runs in the SSH session.
        pub(crate) fn started_by_an_agent_in_the_session(mut self) -> Self {
            self.add(SHELL, "bash", Some(ENGINE));
            self.add(ENGINE, "imperium", Some(SSHD_SESSION));
            self.marked_at(SHELL).marked()
        }

        /// The daemon can read no process's environment, so it sees no mark either.
        pub(crate) fn hidden(mut self) -> Self {
            for process in self.processes.values_mut() {
                process.environment_known = false;
                process.marked = false;
            }
            self
        }

        /// What started `sshd` carries the spawn mark.
        pub(crate) fn sshd_marked(self) -> Self {
            self.marked_at(SSHD)
        }

        fn marked_at(mut self, pid: u32) -> Self {
            self.processes.get_mut(&pid).unwrap().marked = true;
            self
        }

        /// `sshd` is a descendant of the process `daemon`.
        pub(crate) fn sshd_under(mut self, daemon: u32) -> Self {
            self.processes.get_mut(&SSHD).unwrap().parent = Some(daemon);
            self
        }

        /// The connection is `sshd`'s own, forwarding for a client elsewhere.
        pub(crate) fn forwarded(mut self) -> Self {
            self.add(COMMAND, "sshd-session", Some(SSHD));
            self
        }
    }

    impl Machine for FakeMachine {
        fn process(&self, pid: u32) -> Option<Entry> {
            self.processes.get(&pid).cloned()
        }

        fn ssh_clients(&self, sshd: &[u32]) -> Option<Vec<IpAddr>> {
            assert!(sshd.ends_with(&[SSHD]), "{sshd:?}");
            self.clients.clone()
        }

        fn jobs(&self, _: u32, pid: u32) -> Membership {
            if self.jobbed == Some(pid) {
                Membership::Inside
            } else if self.job_query_fails {
                Membership::NotEnforced
            } else {
                Membership::Outside
            }
        }

        fn daemon_is_an_agents(&self, _: u32) -> bool {
            self.daemon_by_an_agent
        }

        fn is_another_machine(&self, client: IpAddr) -> bool {
            !client.is_loopback() && !self.own.contains(&client)
        }
    }

    thread_local! {
        static PRETENDED: RefCell<Option<FakeMachine>> = const { RefCell::new(None) };
    }

    pub(super) fn pretended() -> Option<FakeMachine> {
        PRETENDED.with_borrow(Clone::clone)
    }

    /// Puts `machine` in place of the real one for this thread, until the guard is dropped.
    #[must_use]
    pub(crate) fn pretend(machine: FakeMachine) -> Pretending {
        PRETENDED.set(Some(machine));
        Pretending
    }

    pub(crate) struct Pretending;

    impl Drop for Pretending {
        fn drop(&mut self) {
            PRETENDED.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::testing::OtherDaemon;
    use std::process::{Command, Stdio};

    use super::testing::{COMMAND, FakeMachine, pretend, some_other_daemon};
    use super::*;
    use imperium_tools::SPAWNED_MARK;

    #[cfg(windows)]
    pub(super) fn start_stand_in_daemon() -> OtherDaemon {
        use std::io::BufRead as _;
        use std::process::{Command, Stdio};

        let (_, module) = module_path!().split_once("::").unwrap();
        let mut process = Command::new(std::env::current_exe().unwrap())
            .arg(format!("{module}::stand_in_for_a_daemon"))
            .args(["--exact", "--nocapture"])
            .env(STAND_IN, "1")
            .env_remove(imperium_tools::SPAWNED_MARK)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let orphan = std::io::BufReader::new(process.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .find_map(|line| {
                let (_, after) = line.split_once("ORPHAN ")?;
                after.trim().parse().ok()
            })
            .expect("the stand-in daemon started");
        OtherDaemon {
            pid: process.id(),
            orphan,
            process,
        }
    }

    #[cfg(windows)]
    const STAND_IN: &str = "IMPERIUM_TEST_STAND_IN_DAEMON";

    /// Not a test: the second process [`start_stand_in_daemon`] starts. It makes its agent job by
    /// running a command in it, and lives until its input closes.
    #[cfg(windows)]
    #[tokio::test]
    async fn stand_in_for_a_daemon() {
        if std::env::var_os(STAND_IN).is_none() {
            return;
        }
        // The orphan must not hold this process's output open: only its id comes back.
        let mut command = tokio::process::Command::new("powershell");
        command
            .args(super::testing::LEAVE_AN_ORPHAN)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped());
        let child = imperium_limits::windows::spawn_in_agent_job(&mut command).unwrap();
        let output = child.wait_with_output().await.unwrap();
        println!("ORPHAN {}", String::from_utf8_lossy(&output.stdout).trim());
        std::io::stdin().read_line(&mut String::new()).unwrap();
    }

    /// A process that lives a few seconds, as a child of this one.
    fn child(marked: bool) -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "6", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("5");
            command
        };
        if marked {
            command.env(SPAWNED_MARK, "1");
        } else {
            // Whoever runs these tests (an agent's shell, say) may carry the mark itself.
            command.env_remove(SPAWNED_MARK);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn settle() {
        // Give the process table a moment to show a new process and its environment.
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    #[test]
    fn a_descendant_of_the_daemon_may_not_grant() {
        // This test process stands in for the daemon; its child is what an agent's shell is.
        let mut agent = child(false);
        settle();
        assert!(!may_grant_from(agent.id(), std::process::id(), None));
        // The daemon itself is not a person's terminal either.
        assert!(!may_grant_from(
            std::process::id(),
            std::process::id(),
            None
        ));
        let _ = agent.kill();
        let _ = agent.wait();
    }

    /// Whether a child of this process can be a person at all: not when this test run's own tree
    /// carries the mark or was started by a service.
    fn this_tree_can_vouch() -> bool {
        let other = some_other_daemon();
        let vouched = may_grant_from(std::process::id(), other.pid, None);
        if cfg!(not(windows)) && std::env::var_os(SPAWNED_MARK).is_none() {
            assert!(vouched, "an unmarked tree reaches the top here");
        }
        vouched
    }

    /// Real processes and a real agent job: what an agent's helper leaves behind is refused,
    /// though its parent is gone and it carries no mark; the same left by this test is a
    /// person's.
    #[cfg(windows)]
    #[test]
    fn an_agents_orphan_is_refused_and_a_persons_is_not() {
        let other = some_other_daemon();
        assert!(!may_grant_from(other.orphan, other.pid, None));
        let output = Command::new("powershell")
            .args(super::testing::LEAVE_AN_ORPHAN)
            .env_remove(SPAWNED_MARK)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let mine = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap();
        settle();
        assert_eq!(may_grant_from(mine, other.pid, None), this_tree_can_vouch());
    }

    #[test]
    fn a_process_outside_the_daemons_tree_may_grant() {
        let other = some_other_daemon();
        // The same child, judged by a "daemon" that is some other process: it is not below it.
        let mut person = child(false);
        settle();
        assert_eq!(
            may_grant_from(person.id(), other.pid, None),
            this_tree_can_vouch()
        );
        let _ = person.kill();
        let _ = person.wait();
    }

    #[test]
    fn a_marked_process_may_not_grant_even_outside_the_tree() {
        let other = some_other_daemon();
        // An orphan keeps its environment, so the mark still gives it away.
        let mut orphan = child(true);
        settle();
        assert!(!may_grant_from(orphan.id(), other.pid, None));
        let _ = orphan.kill();
        let _ = orphan.wait();
    }

    #[test]
    fn a_process_that_started_after_its_connection_is_a_reused_id() {
        let other = some_other_daemon();
        let mut late = child(false);
        settle();
        // Accepted a minute before it started: the id was reused.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(!may_grant_from(late.id(), other.pid, Some(now - 60)));
        assert_eq!(
            may_grant_from(late.id(), other.pid, Some(now + 60)),
            this_tree_can_vouch()
        );
        let _ = late.kill();
        let _ = late.wait();
    }

    #[test]
    fn a_process_that_is_gone_cannot_be_vouched_for() {
        let other = some_other_daemon();
        let mut gone = child(false);
        let pid = gone.id();
        let _ = gone.kill();
        let _ = gone.wait();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!may_grant_from(pid, other.pid, None));
    }

    fn daemon(server: bool) -> (std::sync::Arc<crate::DaemonState>, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let mut settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        settings.daemon.server = server;
        let state =
            crate::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        (state, home)
    }

    /// The production entry point refuses every grant on a server before any process is looked
    /// at; off a server the same peer is judged by the walk (here: a descendant of this process,
    /// which stands in for the daemon, so not a person).
    #[test]
    fn a_server_makes_no_grant_through_the_production_entry_point() {
        let mut person = child(false);
        settle();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (server, _home) = daemon(true);
        assert_eq!(
            may_grant(&server, None, person.id(), now),
            Err(Refused::Server)
        );
        assert_eq!(may_grant(&server, None, 0, now), Err(Refused::Server));
        let (desktop, _home) = daemon(false);
        assert_eq!(
            may_grant(&desktop, None, person.id(), now),
            Err(Refused::NotAPerson)
        );
        let _ = person.kill();
        let _ = person.wait();
    }

    /// (makes grants, counts as a person over SSH from another machine) for the command of
    /// `machine`.
    fn verdict(machine: FakeMachine, server: bool) -> (bool, bool) {
        let (daemon, _home) = daemon(server);
        let _pretending = pretend(machine);
        (
            may_grant(&daemon, None, COMMAND, 0).is_ok(),
            is_remote_ssh(&daemon, COMMAND, 0),
        )
    }

    const REMOTE: Option<&[&str]> = Some(&["203.0.113.7"]);

    /// Every everyday shape passes: what cannot be answered is no evidence.
    #[test]
    fn an_everyday_caller_passes() {
        let at = || FakeMachine::at_the_terminal();
        for (what, machine) in [
            ("a terminal", at()),
            ("a parent that exited, or hidden", at().parent_gone()),
            ("a parent id taken again", at().parent_reused()),
            (
                "a parent of another user's",
                at().under_an_unreadable_parent(),
            ),
            ("a job that cannot be read", at().job_query_fails()),
            ("an elevated terminal", at().unreadable()),
            ("a packaged app's shell", at().packaged_app()),
        ] {
            assert_eq!(verdict(machine, false), (true, false), "{what}");
        }
    }

    #[test]
    fn a_caller_with_an_agent_behind_it_is_refused() {
        let at = || FakeMachine::at_the_terminal();
        for (what, machine) in [
            ("the mark", at().marked()),
            ("a child of the daemon", at().below(std::process::id())),
            ("an agent's job", at().parent_gone().in_the_agent_job()),
            ("an agent's unit", at().in_an_agents_unit()),
            ("a system service", at().started_by_a_service()),
            (
                "a daemon an agent started",
                at().daemon_started_by_an_agent(),
            ),
        ] {
            assert_eq!(verdict(machine, false), (false, false), "{what}");
        }
        let ssh = |name| FakeMachine::over_ssh(REMOTE).ssh_under(name);
        assert_eq!(verdict(ssh("wininit.exe"), false), (false, true));
        assert_eq!(verdict(ssh("cmd.exe"), false), (false, false));
    }

    #[test]
    fn the_desktop_app_passes_a_service_start_but_no_agent_or_ssh() {
        let app = |machine: FakeMachine| {
            let _pretending = pretend(machine);
            judged(COMMAND, u32::MAX - 1, None, || true)
        };
        let at = || FakeMachine::at_the_terminal();
        assert!(app(at().started_by_a_service()));
        assert!(!app(at().started_by_a_service().in_the_agent_job()));
        assert!(!app(at().in_an_agents_unit()));
        assert!(!app(at().marked()));
        assert!(!app(at().daemon_started_by_an_agent()));
        assert!(!app(FakeMachine::over_ssh(REMOTE)));
    }

    #[test]
    fn a_login_from_another_machine_is_told_from_a_grant() {
        assert_eq!(verdict(FakeMachine::over_ssh(REMOTE), false), (false, true));
        // A person at the machine makes grants and is not over SSH.
        assert_eq!(
            verdict(FakeMachine::at_the_terminal(), false),
            (true, false)
        );
    }

    #[test]
    fn ssh_from_this_machine_or_from_an_unknown_client_is_refused() {
        for clients in [
            Some(&["127.0.0.1"][..]),
            Some(&["::1"]),
            Some(&["192.0.2.1"]),
            // One of several that is this machine's own is enough.
            Some(&["203.0.113.7", "127.0.0.1"]),
            Some(&[]),
            None,
        ] {
            assert_eq!(
                verdict(FakeMachine::over_ssh(clients), false),
                (false, false),
                "{clients:?}"
            );
        }
    }

    #[test]
    fn the_mark_the_daemon_and_a_server_refuse_a_remote_login_too() {
        let remote = || FakeMachine::over_ssh(REMOTE);
        for (what, machine) in [
            ("a marked command", remote().marked()),
            ("an sshd that an agent started", remote().sshd_marked()),
            (
                "an sshd below the daemon",
                remote().sshd_under(std::process::id()),
            ),
            ("a client that sshd forwards", remote().forwarded()),
        ] {
            assert_eq!(verdict(machine, false), (false, false), "{what}");
        }
        assert_eq!(verdict(remote(), true), (false, false), "server mode");
    }

    /// The mark is what tells an agent's command in such a session from a person's, so where the
    /// environment cannot be read both are refused.
    #[test]
    fn an_elevated_remote_login_counts_only_while_its_environment_can_be_read() {
        let person = || FakeMachine::over_ssh(REMOTE);
        let agent = || person().started_by_an_agent_in_the_session();
        for (what, machine, accepted) in [
            ("a person, to an elevated daemon", person(), true),
            ("a person, to an ordinary one", person().hidden(), false),
            ("an agent, to an elevated daemon", agent(), false),
            ("an agent, to an ordinary one", agent().hidden(), false),
        ] {
            assert_eq!(verdict(machine, false), (false, accepted), "{what}");
        }
    }

    #[test]
    fn a_peer_reported_as_pid_0_is_refused() {
        // What a peer outside the daemon's PID namespace (the host's sshd) reads as.
        assert!(!may_grant_from(0, u32::MAX - 1, None));
    }

    /// A child that was killed and not waited for stays a zombie until reaped.
    #[cfg(unix)]
    #[test]
    fn a_zombie_cannot_be_vouched_for() {
        let mut zombie = child(false);
        let pid = zombie.id();
        settle();
        zombie.kill().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!may_grant_from(pid, some_other_daemon().pid, None));
        let _ = zombie.wait();
    }
}

#[cfg(test)]
mod operator_tests {
    use super::testing::{FakeMachine, pretend};
    use super::*;

    #[test]
    fn the_operators_shell_settles_a_hand_over_and_nothing_an_agent_or_sshd_does() {
        let may = |machine: FakeMachine| {
            let _pretending = pretend(machine);
            may_operate(testing::COMMAND, u64::MAX)
        };
        assert!(may(FakeMachine::at_the_terminal()));
        assert!(may(FakeMachine::over_ssh(None)));
        assert!(!may(FakeMachine::at_the_terminal().marked()));
        assert!(!may(FakeMachine::at_the_terminal().forwarded()));
    }
}
