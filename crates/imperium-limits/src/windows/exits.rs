//! Proof that the processes of a terminated job are gone. The job stops counting a process as
//! soon as it is told to end, while it can still hold its files; its handle is signalled only
//! after those are closed. So the handles are taken before the job is terminated.

use std::{
    collections::{HashMap, HashSet},
    io,
};

use windows_sys::Win32::{
    Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
    System::{
        JobObjects::IsProcessInJob,
        Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
    },
};

use super::{Handle, Job, check, snapshot::processes};

/// How often the job is listed again before it is terminated, while processes still join it.
const PASSES: usize = 8;

/// The processes a job had when it was terminated.
#[derive(Debug, Default)]
pub(super) struct ExitWatch {
    /// An open handle also keeps the id from being reused.
    held: HashMap<u32, Handle>,
    /// Members that could not be opened: not gone until they are shown to be.
    refused: HashSet<u32>,
    /// The members could not be listed, so nothing is known about them.
    unlisted: bool,
}

enum Opened {
    Member(Handle),
    /// The process is gone, or its id belongs to one outside the job.
    Gone,
    Refused,
}

impl ExitWatch {
    /// Takes a handle to every process in `job`, again until a listing shows no new one.
    pub(super) fn capture(&mut self, job: &Job) {
        self.unlisted = false;
        for _ in 0..PASSES {
            let Ok(ids) = job.process_ids() else {
                self.unlisted = true;
                return;
            };
            if !self.hold(job, ids) {
                return;
            }
        }
    }

    /// Whether everything the job had is gone. One that joined between the last listing and the
    /// termination is found in the system's own list, where it stays until it is gone.
    pub(super) fn gone(&mut self, job: &Job) -> bool {
        let refused = std::mem::take(&mut self.refused);
        self.hold(job, refused);
        if self.unlisted || !self.refused.is_empty() || !self.signalled() {
            return false;
        }
        let Ok(all) = processes() else {
            return false;
        };
        for (pid, _) in all {
            if !self.held.contains_key(&pid)
                && let Opened::Member(handle) = open(job, pid)
            {
                self.held.insert(pid, handle);
            }
        }
        self.signalled()
    }

    /// Whether `ids` held a process that was not known yet.
    fn hold(&mut self, job: &Job, ids: impl IntoIterator<Item = u32>) -> bool {
        let mut grew = false;
        for pid in ids {
            if self.held.contains_key(&pid) || self.refused.contains(&pid) {
                continue;
            }
            match open(job, pid) {
                Opened::Member(handle) => {
                    self.held.insert(pid, handle);
                    grew = true;
                }
                Opened::Refused => grew |= self.refused.insert(pid),
                Opened::Gone => {}
            }
        }
        grew
    }

    fn signalled(&self) -> bool {
        self.held.values().all(|process| {
            // SAFETY: a process handle this value owns; a zero timeout only polls.
            unsafe { WaitForSingleObject(process.0, 0) == WAIT_OBJECT_0 }
        })
    }
}

fn open(job: &Job, pid: u32) -> Opened {
    // SAFETY: opens a handle that can only be waited on and queried, owned below.
    let process = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if process.is_null() {
        let gone =
            io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32);
        return if gone { Opened::Gone } else { Opened::Refused };
    }
    let process = Handle(process);
    let mut member = 0;
    // SAFETY: both handles are open; `member` is a valid out-pointer.
    match check(unsafe { IsProcessInJob(process.0, job.as_raw(), &raw mut member) }) {
        Ok(()) if member != 0 => Opened::Member(process),
        Ok(()) => Opened::Gone,
        Err(_) => Opened::Refused,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        os::windows::{io::AsHandle as _, process::CommandExt as _},
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    use super::*;
    use crate::Caps;

    /// A shell in a job of its own whose child outlives it unless the job is ended.
    fn tree() -> (Job, Child) {
        let job = Job::new().unwrap();
        job.limit(&Caps::default(), false).unwrap();
        job.track_exits();
        let child = Command::new("cmd.exe")
            .args(["/c", "ping -n 60 127.0.0.1 >NUL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(super::super::CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        job.assign(child.as_handle()).unwrap();
        (job, child)
    }

    fn within(limit: Duration, done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        while !done() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    #[test]
    fn an_exit_is_confirmed_only_when_every_process_of_the_job_is_signalled() {
        let (job, mut child) = tree();
        assert!(within(Duration::from_secs(20), || job
            .process_ids()
            .is_ok_and(|ids| ids.len() >= 2)));
        assert!(!job.exited(), "the tree still runs");
        let mut before = ExitWatch::default();
        before.capture(&job);
        assert!(before.held.len() >= 2 && before.refused.is_empty());
        assert!(!before.gone(&job));
        job.terminate();
        assert!(within(Duration::from_secs(20), || job.exited()));
        assert!(
            before.signalled(),
            "each one had ended when it was confirmed"
        );
        child.wait().unwrap();
    }

    /// The fault this module is for: the job reports no process while one of them still exists.
    #[test]
    fn an_empty_job_count_alone_does_not_confirm_an_exit() {
        let job = Job::new().unwrap();
        job.track_exits();
        assert!(matches!(job.accounting(), Ok((_, 0))));
        // SAFETY: the pseudo handle of this process, which needs no closing.
        let this = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
        let running = super::super::snapshot::duplicate(this).unwrap();
        let mut watch = ExitWatch {
            held: HashMap::from([(std::process::id(), running)]),
            ..ExitWatch::default()
        };
        assert!(!watch.gone(&job), "a process it had is not signalled");
        watch.held.clear();
        assert!(watch.gone(&job));
    }

    #[test]
    fn a_member_that_was_never_listed_is_found_before_an_exit_is_confirmed() {
        let (job, mut child) = tree();
        // As if it had joined after the last listing.
        let mut late = ExitWatch::default();
        assert!(!late.gone(&job));
        assert!(late.held.contains_key(&child.id()));
        job.terminate();
        child.wait().unwrap();
    }

    #[test]
    fn an_exit_is_unconfirmed_while_the_members_are_unknown() {
        let job = Job::new().unwrap();
        assert!(!job.exited(), "nothing was tracked");
        let mut unlisted = ExitWatch {
            unlisted: true,
            ..ExitWatch::default()
        };
        assert!(!unlisted.gone(&job));
        // A member that could not be opened is asked for again: this process is in no such job.
        let mut refused = ExitWatch {
            refused: HashSet::from([std::process::id()]),
            ..ExitWatch::default()
        };
        assert!(refused.gone(&job));
    }
}
