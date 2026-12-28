//! Windows: nested Job Objects, assigned while suspended.
//!
//! The hierarchy is `total → session → unit` (a unit with no session sits under the total, and
//! terminal and model units under nothing of ours). A job is nested by the first process
//! assigned to it, under the job that process is in at that moment, so every spawn assigns in
//! that order. Units under the total go in the daemon's agent job first (`agent.rs`), so the total
//! nests in it. The process is created suspended, assigned, and only then is its one thread
//! (found with a Toolhelp thread snapshot) resumed. Any failure ends it before it
//! runs.
//!
//! One completion port gets every job's messages. A memory limit on Windows makes allocations
//! fail rather than killing anything, so on `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT` (and on the
//! active-process limit) the unit's job is terminated and the unit reported as limited. A session
//! or total limit stops that group's largest unit, not whichever process allocated last.
//!
//! Every Win32 call here is unsafe, so this module (with `agent.rs` and
//! `explorer.rs`), and only this one on Windows,
//! allows it.
//! Each block says why it is sound.
#![allow(unsafe_code)]

mod agent;
mod exits;
mod job;
mod snapshot;
mod system;

pub use agent::{agent_job_unavailable, in_agent_job, spawn_in_agent_job};
pub use job::Job;
use snapshot::{duplicate, processes, resume};
pub use system::{is_system_program, process_created, service_process};

use std::{
    collections::HashMap,
    ffi::OsStr,
    io,
    mem::size_of,
    ptr,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use tokio::process::{Child, Command};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        IO::{
            CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
            PostQueuedCompletionStatus,
        },
        SystemServices::{JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT, JOB_OBJECT_MSG_JOB_MEMORY_LIMIT},
        Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess,
            OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
            PROCESS_TERMINATE, ResumeThread, SetPriorityClass, THREAD_SUSPEND_RESUME,
            TerminateProcess,
        },
    },
};

use crate::{Caps, Class, Config, Limit, LimitError, Mechanism, Shared, UnitSpec, Usage};

/// The completion key that stops the port thread.
const SHUTDOWN: usize = 0;
/// The total job's key.
const TOTAL: usize = 1;
/// The first key handed out to sessions and units.
const FIRST_KEY: usize = 16;

/// How often a unit's use is sampled for its peaks.
const SAMPLE: Duration = Duration::from_millis(100);

/// An owned handle, closed when dropped.
#[derive(Debug)]
struct Handle(HANDLE);

// SAFETY: a kernel handle is a process-wide value; the objects used here (jobs, processes, a
// completion port) may be used from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above; every call made through a shared handle is thread-safe in Win32.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: the handle is owned by this value and closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// What a completion key names.
#[derive(Debug, Clone)]
enum Target {
    Total,
    Session(String),
    Unit(Weak<UnitOs>),
}

#[derive(Debug)]
struct Group {
    job: Job,
    /// The caps the job carries, which notices report; `set_session` updates them.
    caps: Mutex<Caps>,
}

#[derive(Debug)]
struct Inner {
    port: Handle,
    total: Group,
    sessions: Mutex<HashMap<String, Arc<Group>>>,
    keys: Mutex<HashMap<usize, Target>>,
    next_key: AtomicUsize,
}

#[derive(Debug)]
pub(crate) struct Limits {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

impl Limits {
    pub(crate) fn new(config: Config) -> Result<Self, LimitError> {
        agent::prepare();
        // SAFETY: a new port, not associated with any file.
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return Err(LimitError::new("port", io::Error::last_os_error()));
        }
        let port = Handle(port);
        let job = Job::new().map_err(|err| LimitError::new("job", err))?;
        job.limit(&config.total, false)
            .and_then(|()| job.associate(&port, TOTAL))
            .map_err(|err| LimitError::new("job", err))?;
        let inner = Arc::new(Inner {
            port,
            total: Group {
                job,
                caps: Mutex::new(config.total),
            },
            sessions: Mutex::new(HashMap::new()),
            keys: Mutex::new(HashMap::from([(TOTAL, Target::Total)])),
            next_key: AtomicUsize::new(FIRST_KEY),
        });
        let thread = {
            let inner = Arc::clone(&inner);
            std::thread::Builder::new()
                .name("imperium-limits-port".to_owned())
                .spawn(move || port_loop(&inner))
                .map_err(|err| LimitError::new("port", err))?
        };
        Ok(Self {
            inner,
            thread: Some(thread),
        })
    }

    pub(crate) fn mechanism(&self) -> Mechanism {
        Mechanism::Job
    }

    /// Session and total jobs carry memory, active-process and CPU limits; Windows has no task
    /// count.
    pub(crate) fn group_support(&self) -> crate::GroupSupport {
        crate::GroupSupport {
            memory: true,
            processes: true,
            tasks: false,
            cpu: true,
        }
    }

    pub(crate) fn set_session(&self, session: &str, caps: Caps) -> Result<(), LimitError> {
        let mut sessions = lock(&self.inner.sessions);
        if let Some(group) = sessions.get(session) {
            group
                .job
                .limit(&caps, false)
                .map_err(|err| LimitError::new("session", err))?;
            *lock(&group.caps) = caps;
            return Ok(());
        }
        let group = self.inner.new_session(session, caps)?;
        sessions.insert(session.to_owned(), group);
        Ok(())
    }

    pub(crate) fn set_total(&self, caps: Caps) -> Result<(), LimitError> {
        self.inner
            .total
            .job
            .limit(&caps, false)
            .map_err(|err| LimitError::new("total", err))?;
        *lock(&self.inner.total.caps) = caps;
        Ok(())
    }

    /// Forgets the session's job. Its units hold it until they end; then it closes, and
    /// kill-on-close ends anything still in it.
    pub(crate) fn remove_session(&self, session: &str) {
        lock(&self.inner.sessions).remove(session);
        lock(&self.inner.keys)
            .retain(|_, target| !matches!(target, Target::Session(name) if name == session));
    }

    pub(crate) fn session_memory(&self, session: &str) -> Option<u64> {
        let group = lock(&self.inner.sessions).get(session).cloned()?;
        group.job.memory().ok().map(|(now, _)| now)
    }

    pub(crate) fn command(
        &self,
        spec: UnitSpec,
        program: &OsStr,
    ) -> Result<(Command, Prepared), LimitError> {
        let job = Job::new().map_err(|err| LimitError::new("job", err))?;
        let key = self.inner.next_key.fetch_add(1, Ordering::Relaxed);
        job.limit(&spec.caps, false)
            .and_then(|()| job.associate(&self.inner.port, key))
            .map_err(|err| LimitError::new("job", err))?;
        Ok((
            Command::new(program),
            Prepared {
                inner: Arc::clone(&self.inner),
                spec,
                job,
                key,
                fail_at: None,
            },
        ))
    }

    /// Puts the running process `pid` (a terminal's shell, which ConPTY cannot start suspended)
    /// in a new unit. Descendants it started before this call are not in the unit, which is the
    /// terminal plan's reason for walking the tree as well.
    pub(crate) fn adopt(&self, spec: UnitSpec, pid: u32) -> Result<Arc<UnitOs>, LimitError> {
        let job = Job::new().map_err(|err| LimitError::new("job", err))?;
        let key = self.inner.next_key.fetch_add(1, Ordering::Relaxed);
        job.limit(&spec.caps, false)
            .and_then(|()| job.associate(&self.inner.port, key))
            .map_err(|err| LimitError::new("job", err))?;
        // A browser's profile is released on its exit, which then has to be proven.
        if spec.class == Class::Browser {
            job.track_exits();
        }
        let in_total = !matches!(spec.class, Class::Terminal | Class::Model);
        let session = match (&spec.session, in_total) {
            (Some(name), true) => Some(self.inner.session(name)?),
            _ => None,
        };
        // SAFETY: a plain query; the handle is closed by `Handle`'s drop.
        let raw = unsafe {
            OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if raw.is_null() {
            return Err(LimitError::new("adopt", io::Error::last_os_error()));
        }
        let process = Handle(raw);
        let os = Arc::new(UnitOs {
            job,
            caps: Mutex::new(spec.caps),
            session: spec.session.filter(|_| in_total),
            in_total,
            shared: Shared::default(),
            snapshot: Mutex::new(Duration::ZERO),
            handle: process,
        });
        lock(&self.inner.keys).insert(key, Target::Unit(Arc::downgrade(&os)));
        let handle = os.handle.0;
        let assigned = (|| -> Result<(), LimitError> {
            if in_total {
                agent::enter(handle)?;
                self.inner
                    .total
                    .job
                    .assign_raw(handle)
                    .map_err(|err| LimitError::new("assign", err))?;
            }
            if let Some(group) = &session {
                group
                    .job
                    .assign_raw(handle)
                    .map_err(|err| LimitError::new("assign", err))?;
            }
            os.job
                .assign_raw(handle)
                .map_err(|err| LimitError::new("assign", err))
        })();
        if let Err(err) = assigned {
            lock(&self.inner.keys).remove(&key);
            return Err(err);
        }
        Ok(os)
    }

    /// Whether `pid` is in the session's job (tests of the nesting order).
    pub(crate) fn session_contains(&self, session: &str, pid: u32) -> io::Result<bool> {
        let group = lock(&self.inner.sessions).get(session).cloned();
        group.map_or(Ok(false), |group| group.job.contains(pid))
    }

    /// Whether `pid` is in the total job.
    pub(crate) fn total_contains(&self, pid: u32) -> io::Result<bool> {
        self.inner.total.job.contains(pid)
    }
}

impl crate::Limits {
    /// Whether `pid` is in the session's job (Windows; tests of the nesting order).
    ///
    /// # Errors
    /// When the process cannot be opened.
    pub fn session_contains(&self, session: &str, pid: u32) -> io::Result<bool> {
        self.inner.session_contains(session, pid)
    }

    /// Whether `pid` is in the total job (Windows).
    ///
    /// # Errors
    /// When the process cannot be opened.
    pub fn total_contains(&self, pid: u32) -> io::Result<bool> {
        self.inner.total_contains(pid)
    }
}

impl Drop for Limits {
    fn drop(&mut self) {
        // SAFETY: the port is open until `inner` is dropped, which the thread's copy delays.
        unsafe { PostQueuedCompletionStatus(self.inner.port.0, 0, SHUTDOWN, ptr::null()) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Inner {
    fn new_session(&self, session: &str, caps: Caps) -> Result<Arc<Group>, LimitError> {
        let job = Job::new().map_err(|err| LimitError::new("session", err))?;
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        job.limit(&caps, false)
            .and_then(|()| job.associate(&self.port, key))
            .map_err(|err| LimitError::new("session", err))?;
        lock(&self.keys).insert(key, Target::Session(session.to_owned()));
        Ok(Arc::new(Group {
            job,
            caps: Mutex::new(caps),
        }))
    }

    fn session(&self, session: &str) -> Result<Arc<Group>, LimitError> {
        let mut sessions = lock(&self.sessions);
        if let Some(group) = sessions.get(session) {
            return Ok(Arc::clone(group));
        }
        let group = self.new_session(session, Caps::default())?;
        sessions.insert(session.to_owned(), Arc::clone(&group));
        Ok(group)
    }

    /// The live units, with the session each belongs to.
    fn units(&self) -> Vec<Arc<UnitOs>> {
        let mut keys = lock(&self.keys);
        keys.retain(|_, target| !matches!(target, Target::Unit(unit) if unit.strong_count() == 0));
        keys.values()
            .filter_map(|target| match target {
                Target::Unit(unit) => unit.upgrade(),
                _ => None,
            })
            .collect()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Receives every job's messages until [`SHUTDOWN`].
fn port_loop(inner: &Inner) {
    loop {
        let mut message = 0_u32;
        let mut key = 0_usize;
        let mut overlapped: *mut OVERLAPPED = ptr::null_mut();
        // SAFETY: the port is open while `inner` lives; every out-pointer is valid.
        let ok = unsafe {
            GetQueuedCompletionStatus(
                inner.port.0,
                &raw mut message,
                &raw mut key,
                &raw mut overlapped,
                u32::MAX,
            )
        };
        if ok == 0 || key == SHUTDOWN {
            return;
        }
        let limit = match message {
            JOB_OBJECT_MSG_JOB_MEMORY_LIMIT => true,
            JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT => false,
            _ => continue,
        };
        let target = lock(&inner.keys).get(&key).cloned();
        match target {
            Some(Target::Unit(unit)) => {
                if let Some(unit) = unit.upgrade() {
                    let caps = unit.caps();
                    let (kind, value) = if limit {
                        (Limit::Memory, caps.memory_bytes)
                    } else {
                        (Limit::Processes, caps.processes.map(u64::from))
                    };
                    unit.shared.limit(kind, value.unwrap_or_default());
                    unit.job.terminate();
                }
            }
            Some(Target::Session(session)) => {
                let caps = lock(&inner.sessions)
                    .get(&session)
                    .map(|group| *lock(&group.caps))
                    .unwrap_or_default();
                let members: Vec<_> = inner
                    .units()
                    .into_iter()
                    .filter(|unit| unit.session.as_deref() == Some(session.as_str()))
                    .collect();
                stop_largest(
                    &members,
                    limit,
                    &caps,
                    Limit::SessionMemory,
                    Limit::SessionProcesses,
                );
            }
            Some(Target::Total) => {
                let members: Vec<_> = inner
                    .units()
                    .into_iter()
                    .filter(|unit| unit.in_total)
                    .collect();
                let caps = *lock(&inner.total.caps);
                stop_largest(
                    &members,
                    limit,
                    &caps,
                    Limit::TotalMemory,
                    Limit::TotalProcesses,
                );
            }
            None => {}
        }
    }
}

/// Stops the group's largest unit: by committed memory for a memory limit, by active processes
/// for a process limit. Not the allocator, which may be small.
fn stop_largest(
    units: &[Arc<UnitOs>],
    memory: bool,
    caps: &Caps,
    memory_limit: Limit,
    process_limit: Limit,
) {
    let largest = units.iter().max_by_key(|unit| {
        if memory {
            unit.job.memory().map_or(0, |(now, _)| now)
        } else {
            unit.job
                .accounting()
                .map_or(0, |(_, active)| u64::from(active))
        }
    });
    if let Some(unit) = largest {
        if memory {
            unit.shared
                .limit(memory_limit, caps.memory_bytes.unwrap_or_default());
        } else {
            unit.shared.limit(
                process_limit,
                caps.processes.map(u64::from).unwrap_or_default(),
            );
        }
        unit.job.terminate();
    }
}

/// A test hook: the step at which [`Prepared::spawn`] fails instead of acting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailAt {
    Assign,
    Resume,
}

pub(crate) struct Prepared {
    inner: Arc<Inner>,
    spec: UnitSpec,
    job: Job,
    key: usize,
    fail_at: Option<FailAt>,
}

impl Prepared {
    pub(crate) fn spawn(self, command: &mut Command) -> Result<(Child, Arc<UnitOs>), LimitError> {
        let Self {
            inner,
            spec,
            job,
            key,
            fail_at,
        } = self;
        // Terminal and model units sit outside the total.
        let in_total = !matches!(spec.class, Class::Terminal | Class::Model);
        let session = match (&spec.session, in_total) {
            (Some(name), true) => Some(inner.session(name)?),
            _ => None,
        };
        // No console window: a unit runs hidden. The flags are the unit's (see `Limits::command`).
        command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let child = command
            .spawn()
            .map_err(|err| LimitError::new("spawn", err))?;
        let pid = child.id().unwrap_or_default();
        let raw = child
            .raw_handle()
            .ok_or_else(|| LimitError::new("spawn", "the process has no handle"))?;
        let process = duplicate(raw.cast()).map_err(|err| {
            // SAFETY: the child's own handle, still open; it has run nothing yet.
            unsafe { TerminateProcess(raw.cast(), 1) };
            LimitError::new("assign", err)
        })?;
        // The unit is registered before anything can hit its limits, so the port thread finds it
        // for the first message.
        let os = Arc::new(UnitOs {
            job,
            caps: Mutex::new(spec.caps),
            session: spec.session.filter(|_| in_total),
            in_total,
            shared: Shared::default(),
            snapshot: Mutex::new(Duration::ZERO),
            handle: process,
        });
        lock(&inner.keys).insert(key, Target::Unit(Arc::downgrade(&os)));
        let process = os.handle.0;
        let started = (|| -> Result<Duration, LimitError> {
            if in_total {
                agent::enter(process)?;
                inner
                    .total
                    .job
                    .assign_raw(process)
                    .map_err(|err| LimitError::new("assign", err))?;
            }
            if let Some(group) = &session {
                group
                    .job
                    .assign_raw(process)
                    .map_err(|err| LimitError::new("assign", err))?;
            }
            if fail_at == Some(FailAt::Assign) {
                return Err(LimitError::new("assign", "forced to fail by the test hook"));
            }
            os.job
                .assign_raw(process)
                .map_err(|err| LimitError::new("assign", err))?;
            if fail_at == Some(FailAt::Resume) {
                return Err(LimitError::new("resume", "forced to fail by the test hook"));
            }
            if spec.class == Class::Lookup {
                // Set while suspended, so whatever it starts inherits it. A refusal is ignored:
                // priority is not a cap.
                // SAFETY: our duplicate of the process handle, open while `os` lives.
                unsafe { SetPriorityClass(process, BELOW_NORMAL_PRIORITY_CLASS) };
            }
            resume(pid)
        })();
        match started {
            Ok(snapshot) => {
                *lock(&os.snapshot) = snapshot;
                Ok((child, os))
            }
            Err(err) => {
                // It may not be in its job yet, so end the process itself. Nothing of it ran.
                // SAFETY: our duplicate of the process handle, open while `os` lives.
                unsafe { TerminateProcess(process, 1) };
                lock(&inner.keys).remove(&key);
                Err(err)
            }
        }
    }
}

/// The OS side of a unit: its job, held as long as the unit lives (closing it kills the tree).
#[derive(Debug)]
pub(crate) struct UnitOs {
    job: Job,
    /// The caps the job carries; [`UnitOs::set_caps`] changes them in place.
    caps: Mutex<Caps>,
    session: Option<String>,
    in_total: bool,
    pub(crate) shared: Shared,
    snapshot: Mutex<Duration>,
    /// Our duplicate of the main process's handle: its id cannot be reused while the unit lives.
    handle: Handle,
}

impl UnitOs {
    /// The caps the unit's job carries now.
    pub(crate) fn caps(&self) -> Caps {
        *lock(&self.caps)
    }

    /// Sets the unit's caps on its existing job (R7: nothing is moved).
    pub(crate) fn set_caps(&self, caps: Caps) -> Result<(), LimitError> {
        self.job
            .limit(&caps, false)
            .map_err(|err| LimitError::new("caps", err))?;
        *lock(&self.caps) = caps;
        Ok(())
    }

    /// The names of the processes in the unit's job now.
    pub(crate) fn process_names(&self) -> Vec<String> {
        processes()
            .unwrap_or_default()
            .into_iter()
            .filter(|(pid, _)| self.job.contains(*pid).unwrap_or(false))
            .map(|(_, name)| name)
            .collect()
    }

    pub(crate) fn job(&self) -> &Job {
        &self.job
    }

    pub(crate) fn snapshot_time(&self) -> Duration {
        *lock(&self.snapshot)
    }

    pub(crate) fn usage(&self) -> Usage {
        let (memory, peak) = self.job.memory().unwrap_or_default();
        let (cpu, active) = self.job.accounting().unwrap_or_default();
        self.shared.sample(memory, active, 0);
        Usage {
            memory_bytes: memory,
            peak_memory_bytes: peak,
            processes: active,
            peak_processes: self.shared.peak_processes.load(Ordering::Relaxed),
            tasks: None,
            peak_tasks: None,
            cpu_time: Some(cpu),
        }
    }

    pub(crate) fn not_enforced(&self) -> Vec<Limit> {
        if self.caps().tasks.is_some() {
            vec![Limit::Tasks]
        } else {
            Vec::new()
        }
    }

    pub(crate) fn monitor(self: &Arc<Self>) -> Monitor {
        Monitor(Arc::clone(self))
    }
}

/// The job does the enforcing (the port thread terminates it); the monitor samples peaks.
pub(crate) struct Monitor(Arc<UnitOs>);

impl Monitor {
    pub(crate) fn interval(&self) -> Duration {
        SAMPLE
    }

    /// Samples the peaks. A job whose accounting cannot be read is stopped, not left unmeasured.
    pub(crate) fn check(&mut self) -> Option<(Limit, u64)> {
        if self.0.job.memory().is_err() || self.0.job.accounting().is_err() {
            return Some((Limit::Unmeasured, 0));
        }
        let _ = self.0.usage();
        None
    }

    /// Whether any process of the unit is left.
    pub(crate) fn alive(&mut self) -> bool {
        // An unreadable job counts as alive: `check` then stops it.
        !matches!(self.0.job.accounting(), Ok((_, 0)))
    }

    pub(crate) async fn changed(&mut self) {
        std::future::pending::<()>().await;
    }

    pub(crate) fn kill(&mut self) {
        self.0.job.terminate();
    }

    pub(crate) fn after_exit(&mut self) -> Option<(Limit, u64)> {
        None
    }

    pub(crate) async fn kill_remaining(&mut self) {
        self.0.job.terminate();
    }
}

/// Test support: commits `bytes` of pagefile-backed section memory (`CreateFileMapping` on
/// `INVALID_HANDLE_VALUE`) and touches every page, so the `alloc --section` probe can see whether
/// a job's memory limit counts it. The mapping is leaked on purpose.
///
/// # Errors
/// When the section cannot be created or mapped (as when a job limit refuses it).
#[cfg(feature = "test-support")]
pub fn commit_section(bytes: usize) -> io::Result<()> {
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
    };
    let size = bytes as u64;
    // SAFETY: a pagefile-backed section with no name and no attributes.
    let section = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            ptr::null(),
            PAGE_READWRITE,
            (size >> 32) as u32,
            size as u32,
            ptr::null(),
        )
    };
    if section.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the section was just created with `bytes` bytes, mapped whole for writing.
    let view = unsafe { MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, bytes) };
    if view.Value.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: the section handle created above.
        unsafe { CloseHandle(section) };
        return Err(err);
    }
    let base = view.Value.cast::<u8>();
    for offset in (0..bytes).step_by(4096) {
        // SAFETY: `offset` is inside the `bytes`-long view mapped for writing.
        unsafe { base.add(offset).write_volatile(1) };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Limits as Facade, UnitSpec};
    use windows_sys::Win32::System::JobObjects::{
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
    };

    fn spec() -> UnitSpec {
        UnitSpec {
            class: Class::Command,
            caps: Caps {
                memory_bytes: Some(256 << 20),
                processes: Some(8),
                ..Caps::default()
            },
            session: Some("s".to_owned()),
            label: "test".to_owned(),
        }
    }

    /// A failed assignment or resume leaves no running process: the suspended process is ended
    /// before any of its code runs. It was already in the session's job, which shows it existed.
    #[tokio::test]
    async fn a_failed_assignment_leaves_no_process() {
        let limits = Facade::new(Config::default()).unwrap();
        for stage in [FailAt::Assign, FailAt::Resume] {
            let (mut command, mut prepared) =
                limits.inner.command(spec(), OsStr::new("cmd.exe")).unwrap();
            command.args(["/c", "ping -n 30 127.0.0.1 >NUL"]);
            prepared.fail_at = Some(stage);
            let err = prepared.spawn(&mut command).unwrap_err();
            assert_eq!(
                err.stage,
                if stage == FailAt::Assign {
                    "assign"
                } else {
                    "resume"
                }
            );
            let session = limits.inner.inner.session("s").unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = session
                    .job
                    .query(JobObjectBasicAccountingInformation)
                    .unwrap();
                assert!(
                    info.TotalProcesses >= 1,
                    "the process never reached the session job"
                );
                if info.ActiveProcesses == 0 {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the refused process is still running"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
}
