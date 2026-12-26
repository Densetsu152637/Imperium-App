//! The agent job: one Job Object per daemon that holds every process the daemon runs for an
//! agent, outside the total, session and unit jobs (which nest in it).
//!
//! It has no caps. It answers one question for another process of the same user: is this process
//! one of the agents'? A child is in it from its start, whatever it does to its environment and
//! whichever of its parents exit, and cannot break away (that is not allowed), so membership holds
//! where a walk up the process tree has gaps. Being in the job proves an agent's process; being
//! outside it does not prove the user's (see below). The job is named after the daemon's process id for that reader, and its access list
//! gives everyone who can open it the query right alone: nobody can lift its limits, end it or
//! add to it through the name.
//!
//! What it does not hold:
//! - A process an agent has another program start for it (the Task Scheduler, WMI, Explorer).
//! - A process an agent starts itself while naming a process outside the job as the parent
//!   (`PROC_THREAD_ATTRIBUTE_PARENT_PROCESS`). Windows takes the new process's jobs from the named
//!   parent, and refusing breakaway does not prevent it. It needs only the right to create
//!   processes from that parent, which programs of one user normally have on each other.
//! - The user's own terminals.

use std::{io, ptr, sync::OnceLock};

use tokio::process::{Child, Command};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, HANDLE, LocalFree, SetLastError},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    },
    System::{
        JobObjects::{CreateJobObjectW, OpenJobObjectW},
        SystemServices::JOB_OBJECT_QUERY,
        Threading::CREATE_SUSPENDED,
    },
};

use super::{Handle, Job, check, resume};
use crate::{Caps, LimitError};

/// `JOB_OBJECT_QUERY` (4) and nothing else, for the owner and for signed-in users. The owner is
/// listed because an owner otherwise keeps the right to rewrite the list.
const QUERY_ONLY: &str = "D:P(A;;0x4;;;OW)(A;;0x4;;;AU)";

/// A new agent job called `name`. No caps: kill-on-close, and no breakaway.
///
/// It fails when the job cannot be made or limited, and when any object already holds the name.
fn create(name: &str) -> io::Result<Job> {
    let job = create_named(name)?;
    // On an error the job closes here, which takes its name away again.
    job.limit(&Caps::default(), false)?;
    Ok(job)
}

/// Puts `process` in `job`. Without a job nothing may start, whatever the reason: a reader takes
/// any job under the name for this daemon's, and an agent's command could make one there and so
/// pass its own processes off as the user's.
fn enter_job(job: &io::Result<Job>, process: HANDLE) -> Result<(), LimitError> {
    match job {
        Ok(job) => job
            .assign_raw(process)
            .map_err(|error| LimitError::new("assign", error)),
        Err(error) => Err(LimitError::new(
            "job",
            format!("this daemon has no agent job: {error}"),
        )),
    }
}

fn job_name(daemon: u32) -> String {
    format!(r"Local\ImperiumAgentCommands-{daemon}")
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A security descriptor made by Windows; freed when dropped.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn from_sddl(sddl: &str) -> io::Result<Self> {
        let sddl = wide(sddl);
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: a NUL-terminated string that outlives the call and a valid out-pointer; the
        // size is optional.
        check(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                ptr::null_mut(),
            )
        })?;
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion with LocalAlloc, and freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// A new job called `name` that others may only query; an error when the name is in use.
fn create_named(name: &str) -> io::Result<Job> {
    let name = wide(name);
    let descriptor = Descriptor::from_sddl(QUERY_ONLY)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: the attributes, their descriptor and the NUL-terminated name outlive the call. The
    // last error is cleared first because it alone tells a new job from an opened one.
    let raw = unsafe {
        SetLastError(0);
        CreateJobObjectW(&raw const attributes, name.as_ptr())
    };
    let error = io::Error::last_os_error();
    if raw.is_null() {
        return Err(error);
    }
    let job = Job::from_handle(Handle(raw));
    if error.raw_os_error() == Some(ERROR_ALREADY_EXISTS.cast_signed()) {
        return Err(error);
    }
    Ok(job)
}

/// This process's agent job, made once and held until the process ends.
fn agent_job() -> &'static io::Result<Job> {
    static AGENT_JOB: OnceLock<io::Result<Job>> = OnceLock::new();
    AGENT_JOB.get_or_init(|| create(&job_name(std::process::id())))
}

/// Makes this process's agent job now, so a reader finds it before the first command runs.
pub(super) fn prepare() {
    agent_job();
}

/// Puts a suspended process in this process's agent job. It goes in before any other job, which
/// makes those jobs nest in this one.
pub(super) fn enter(process: HANDLE) -> Result<(), LimitError> {
    enter_job(agent_job(), process)
}

/// Why this process has no agent job, if it has none: every command for an agent is then refused.
#[must_use]
pub fn agent_job_unavailable() -> Option<String> {
    agent_job().as_ref().err().map(ToString::to_string)
}

/// Starts `command` with no unit of its own, in this process's agent job from its first
/// instruction: it is created suspended, assigned, then resumed. The creation flags are this
/// function's.
///
/// # Errors
/// When it cannot start or cannot be put in the job; nothing of it ran.
pub fn spawn_in_agent_job(command: &mut Command) -> io::Result<Child> {
    command.creation_flags(CREATE_SUSPENDED);
    let mut child = command.spawn()?;
    let started = child
        .raw_handle()
        .ok_or_else(|| LimitError::new("spawn", "the process has no handle"))
        .and_then(|process| enter(process.cast()))
        .and_then(|()| resume(child.id().unwrap_or_default()));
    match started {
        Ok(_) => Ok(child),
        Err(error) => {
            // Still suspended, so it ends without having run.
            let _ = child.start_kill();
            Err(io::Error::other(error))
        }
    }
}

/// Whether `process` is in the agent job of the daemon whose process id is `daemon`. Any process
/// of the daemon's logon session may ask.
///
/// # Errors
/// When that daemon has no agent job this process can open (it is not a daemon, it could not make
/// the job, or it is in another logon session), or `process` cannot be opened.
pub fn in_agent_job(daemon: u32, process: u32) -> io::Result<bool> {
    let name = wide(&job_name(daemon));
    // SAFETY: the NUL-terminated name outlives the call; the handle is owned below.
    let raw = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    Job::from_handle(Handle(raw)).contains(process)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::ExitStatusExt as _;
    use std::process::Stdio;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateEventW, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList,
        OpenProcess, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS,
        PROCESS_INFORMATION, STARTUPINFOEXW, STARTUPINFOW, TerminateProcess,
        UpdateProcThreadAttribute,
    };

    fn test_name(test: &str) -> String {
        format!(r"Local\ImperiumAgentJobTest-{test}-{}", std::process::id())
    }

    /// Asserts that nothing starts without `job`.
    fn assert_refused(job: &io::Result<Job>) {
        assert!(job.is_err());
        // Refused before the handle is looked at, so this process is not put anywhere.
        // SAFETY: a pseudo handle, always valid.
        let refused = enter_job(job, unsafe { GetCurrentProcess() }).unwrap_err();
        assert_eq!(refused.stage, "job");
    }

    #[test]
    fn a_name_already_in_use_refuses_every_start() {
        let name = test_name("taken");
        let first = create(&name);
        assert!(first.is_ok());
        assert_refused(&create(&name));
    }

    #[test]
    fn a_name_held_by_another_kind_of_object_refuses_every_start() {
        let name = test_name("event");
        let event_name = wide(&name);
        // SAFETY: the NUL-terminated name outlives the call; the handle is owned at once.
        let event = Handle(unsafe { CreateEventW(ptr::null(), 0, 0, event_name.as_ptr()) });
        assert!(!event.0.is_null());
        assert_refused(&create(&name));
    }

    #[test]
    fn a_job_that_cannot_be_made_refuses_every_start() {
        // A folder that does not exist in the object namespace.
        assert_refused(&create(r"Local\no-such-folder\job"));
    }

    #[test]
    fn the_name_gives_the_query_right_only() {
        /// `JOB_OBJECT_SET_ATTRIBUTES`, `JOB_OBJECT_TERMINATE` and `WRITE_DAC`.
        const REFUSED: [u32; 3] = [0x2, 0x8, 0x0004_0000];
        let name = test_name("rights");
        let _job = create_named(&name).unwrap();
        let name = wide(&name);
        let open = |access| {
            // SAFETY: the name outlives the call; the handle is owned at once.
            let raw = unsafe { OpenJobObjectW(access, 0, name.as_ptr()) };
            (!raw.is_null()).then(|| Handle(raw))
        };
        assert!(open(JOB_OBJECT_QUERY).is_some());
        for access in REFUSED {
            assert!(open(access).is_none(), "access {access:#x} was given");
        }
    }

    #[test]
    fn a_process_without_an_agent_job_cannot_be_asked_about() {
        // Process ids are multiples of four, so 1 is never a daemon.
        assert!(in_agent_job(1, std::process::id()).is_err());
    }

    #[tokio::test]
    async fn a_command_with_no_unit_starts_in_the_agent_job() {
        let mut command = Command::new("cmd.exe");
        command
            .args(["/c", "ping -n 30 127.0.0.1 >NUL"])
            .kill_on_drop(true);
        let mut child = spawn_in_agent_job(&mut command).unwrap();
        let me = std::process::id();
        assert_eq!(agent_job_unavailable(), None);
        assert!(in_agent_job(me, child.id().unwrap()).unwrap());
        assert!(!in_agent_job(me, me).unwrap(), "the daemon is not in it");
        child.kill().await.unwrap();

        // It is resumed too: a command that ends does so with its own code.
        let mut command = Command::new("cmd.exe");
        command.args(["/c", "exit 3"]);
        let status = spawn_in_agent_job(&mut command)
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(status, std::process::ExitStatus::from_raw(3));
    }

    /// Starts a suspended `cmd.exe` whose parent is `parent` instead of this process, and gives
    /// its handle and process id.
    fn start_under(parent: u32) -> io::Result<(Handle, u32)> {
        // SAFETY: opens a handle, owned below.
        let parent = unsafe { OpenProcess(PROCESS_CREATE_PROCESS, 0, parent) };
        if parent.is_null() {
            return Err(io::Error::last_os_error());
        }
        let parent = Handle(parent);
        let mut size = 0;
        // SAFETY: with no list the call only writes the size one attribute needs (and reports an
        // error, as documented).
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &raw mut size) };
        // Pointer-sized elements, so the list is aligned.
        let mut list = vec![0_usize; size.div_ceil(size_of::<usize>())];
        let attributes = list.as_mut_ptr().cast();
        // SAFETY: the buffer has the size asked for and outlives the list.
        check(unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &raw mut size) })?;
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: the list is initialised, and the handle it points at outlives it.
        let created = check(unsafe {
            UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                (&raw const parent.0).cast(),
                size_of::<HANDLE>(),
                ptr::null_mut(),
                ptr::null(),
            )
        })
        .and_then(|()| {
            let startup = STARTUPINFOEXW {
                StartupInfo: STARTUPINFOW {
                    cb: size_of::<STARTUPINFOEXW>() as u32,
                    ..Default::default()
                },
                lpAttributeList: attributes,
            };
            let mut line = wide("cmd.exe /c exit");
            // SAFETY: the command line is NUL-terminated and writable, the flag says that the
            // startup information is the extended one, and all of it outlives the call.
            check(unsafe {
                CreateProcessW(
                    ptr::null(),
                    line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_NO_WINDOW,
                    ptr::null(),
                    ptr::null(),
                    (&raw const startup).cast(),
                    &raw mut started,
                )
            })
        });
        // SAFETY: initialised above, deleted once, and not used again.
        unsafe { DeleteProcThreadAttributeList(attributes) };
        created?;
        drop(Handle(started.hThread));
        Ok((Handle(started.hProcess), started.dwProcessId))
    }

    /// A known gap, pinned so that the module's text stays true: a process in the agent job can
    /// start one outside it by naming an outside process as the parent. If this fails because the
    /// child is inside, the gap is closed: correct the text here and in `imperium_local::caller`.
    #[tokio::test]
    async fn a_child_given_a_parent_outside_the_agent_job_is_outside_it() {
        const DAEMON: &str = "IMPERIUM_TEST_AGENT_JOB_DAEMON";
        const NAME: &str = "a_child_given_a_parent_outside_the_agent_job_is_outside_it";

        // The second run of this test, started below in the first run's agent job.
        if let Ok(daemon) = std::env::var(DAEMON) {
            let daemon = daemon.parse().unwrap();
            assert!(in_agent_job(daemon, std::process::id()).unwrap());
            let (child, pid) = start_under(daemon).unwrap();
            let inside = in_agent_job(daemon, pid);
            // SAFETY: the handle is open. The child is still suspended, so it never ran.
            check(unsafe { TerminateProcess(child.0, 0) }).unwrap();
            assert!(!inside.unwrap(), "the child is in the agent job");
            return;
        }

        let (_, module) = module_path!().split_once("::").unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg(format!("{module}::{NAME}"))
            .arg("--exact")
            .env(DAEMON, std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = spawn_in_agent_job(&mut command)
            .unwrap()
            .wait_with_output()
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        // The count shows that the second run found the test.
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
