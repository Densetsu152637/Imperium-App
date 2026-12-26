//! The Job Object wrapper: caps, membership, accounting and the proof that a job's processes are
//! gone.

use std::{
    ffi::c_void,
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle as _, BorrowedHandle},
    ptr,
    sync::Mutex,
    time::Duration,
};

use tokio::process::Child;
use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
            JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_DESKTOP,
            JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
            JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
            JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
            JOB_OBJECT_UILIMIT_WRITECLIPBOARD, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
            JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS,
            JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
            JobObjectBasicProcessIdList, JobObjectBasicUIRestrictions,
            JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

use super::{Handle, check, exits::ExitWatch, lock};
use crate::Caps;

/// `JobObjectMemoryUsageInformation` (winnt.h): the job's committed memory now and at its peak.
/// windows-sys does not carry it.
const JOB_OBJECT_MEMORY_USAGE_INFORMATION: JOBOBJECTINFOCLASS = 28;

#[repr(C)]
#[derive(Default)]
struct JobMemoryUsage {
    job_memory: u64,
    // The layout's second field; the documented peak is read instead.
    _peak_job_memory_used: u64,
}

/// An anonymous Job Object. Closing the last handle kills its processes when it was limited with
/// kill-on-close.
#[derive(Debug)]
pub struct Job {
    handle: Handle,
    /// What proves that its processes are gone, when that is asked of it.
    exits: Mutex<Option<ExitWatch>>,
}

impl Job {
    /// A new job with no limits and no name, so no other process can open it by name.
    ///
    /// # Errors
    /// When the job cannot be created.
    pub fn new() -> io::Result<Self> {
        // SAFETY: no attributes and no name.
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self::from_handle(Handle(job)))
    }

    pub(super) fn from_handle(handle: Handle) -> Self {
        Self {
            handle,
            exits: Mutex::new(None),
        }
    }

    /// The raw handle, for calls this wrapper does not cover.
    #[must_use]
    pub fn as_raw(&self) -> HANDLE {
        self.handle.0
    }

    /// Sets the caps: the job's memory (the committed memory of the whole tree), its active
    /// processes and a hard CPU cap. Always kill-on-close and die-on-unhandled-exception; never
    /// breakaway unless `breakaway_ok` (only the probe's control uses it).
    ///
    /// # Errors
    /// When the limits are refused.
    pub fn limit(&self, caps: &Caps, breakaway_ok: bool) -> io::Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let mut flags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        if breakaway_ok {
            flags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        }
        if let Some(bytes) = caps.memory_bytes {
            flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            limits.JobMemoryLimit = usize::try_from(bytes).unwrap_or(usize::MAX);
        }
        if let Some(processes) = caps.processes {
            flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            limits.BasicLimitInformation.ActiveProcessLimit = processes;
        }
        limits.BasicLimitInformation.LimitFlags = flags;
        self.set(JobObjectExtendedLimitInformation, &limits)?;
        if let Some(percent) = caps.cpu_percent {
            let mut rate = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
                ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE
                    | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
                ..Default::default()
            };
            // Hundredths of a percent of the whole machine.
            rate.Anonymous.CpuRate = u32::from(percent.clamp(1, 100)) * 100;
            self.set(JobObjectCpuRateControlInformation, &rate)?;
        } else if self
            .query::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>(JobObjectCpuRateControlInformation)
            .is_ok_and(|rate| rate.ControlFlags != 0)
        {
            // A cap set before is lifted (warn mode, a raised setting): no flags disables it.
            self.set(
                JobObjectCpuRateControlInformation,
                &JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default(),
            )?;
        }
        Ok(())
    }

    /// Every UI restriction (the code-mode worker's job, #328).
    ///
    /// # Errors
    /// When the restrictions are refused.
    pub fn restrict_ui(&self) -> io::Result<()> {
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        };
        self.set(JobObjectBasicUIRestrictions, &ui)
    }

    fn set<T>(&self, class: JOBOBJECTINFOCLASS, value: &T) -> io::Result<()> {
        // SAFETY: the job is open; `value` is the structure `class` names, with its size.
        check(unsafe {
            SetInformationJobObject(
                self.as_raw(),
                class,
                ptr::from_ref(value).cast(),
                size_of::<T>() as u32,
            )
        })
    }

    pub(super) fn query<T: Default>(&self, class: JOBOBJECTINFOCLASS) -> io::Result<T> {
        let mut value = T::default();
        // SAFETY: the job is open; `value` is a writable structure of the size given.
        check(unsafe {
            QueryInformationJobObject(
                self.as_raw(),
                class,
                ptr::from_mut(&mut value).cast(),
                size_of::<T>() as u32,
                ptr::null_mut(),
            )
        })?;
        Ok(value)
    }

    /// Puts `process` (a handle with `PROCESS_SET_QUOTA` and `PROCESS_TERMINATE`) in the job.
    ///
    /// # Errors
    /// When the assignment is refused.
    pub fn assign(&self, process: BorrowedHandle<'_>) -> io::Result<()> {
        self.assign_raw(process.as_raw_handle())
    }

    /// Puts a Tokio child in the job.
    ///
    /// # Errors
    /// When the child has been reaped or the assignment is refused.
    pub fn assign_child(&self, child: &Child) -> io::Result<()> {
        let process = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("the child has exited"))?;
        // The child's handle stays open while it is borrowed here.
        self.assign_raw(process)
    }

    pub(super) fn assign_raw(&self, process: HANDLE) -> io::Result<()> {
        // SAFETY: both handles are open for the call (the callers hold them).
        check(unsafe { AssignProcessToJobObject(self.as_raw(), process) })
    }

    /// From now on keeps the proof [`Job::exited`] needs whenever the job is terminated.
    pub fn track_exits(&self) {
        lock(&self.exits).get_or_insert_default();
    }

    /// Ends every process in the job; does not wait.
    pub fn terminate(&self) {
        let mut exits = lock(&self.exits);
        if let Some(exits) = exits.as_mut() {
            exits.capture(self);
        }
        // SAFETY: the job handle this value owns.
        unsafe { TerminateJobObject(self.as_raw(), 1) };
    }

    /// Whether every process of the job is gone and has let go of its files. The job's own count
    /// drops as soon as its processes are told to end, so it is not proof: their handles must be
    /// signalled too. `false` when that cannot be shown, and for a job without
    /// [`Job::track_exits`].
    #[must_use]
    pub fn exited(&self) -> bool {
        lock(&self.exits)
            .as_mut()
            .is_some_and(|exits| matches!(self.accounting(), Ok((_, 0))) && exits.gone(self))
    }

    /// The ids of the processes in the job, those of nested jobs included.
    pub(super) fn process_ids(&self) -> io::Result<Vec<u32>> {
        // The structure is two counts and then the ids, each as wide as a pointer.
        const IDS: usize = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
            / size_of::<usize>();
        let mut room = 64;
        loop {
            let mut buffer = vec![0_usize; IDS + room];
            // SAFETY: the job is open; the buffer is aligned for the structure and writable for
            // the size given.
            let listed = check(unsafe {
                QueryInformationJobObject(
                    self.as_raw(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    (buffer.len() * size_of::<usize>()) as u32,
                    ptr::null_mut(),
                )
            });
            match listed {
                Err(error) if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) => {
                    return Err(error);
                }
                Err(_) => room *= 2,
                Ok(()) => {
                    // SAFETY: the call filled in the counts at the start of the buffer.
                    let count = unsafe {
                        (*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>())
                            .NumberOfProcessIdsInList
                    } as usize;
                    return Ok(buffer[IDS..]
                        .iter()
                        .take(count)
                        .filter_map(|&id| u32::try_from(id).ok())
                        .collect());
                }
            }
        }
    }

    /// The job's committed memory now and at its peak.
    ///
    /// # Errors
    /// When the job's accounting cannot be read.
    pub fn memory(&self) -> io::Result<(u64, u64)> {
        // The peak is the documented one, which the job's memory limit bounds.
        let peak = self
            .query::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(JobObjectExtendedLimitInformation)?
            .PeakJobMemoryUsed as u64;
        let now = self
            .query::<JobMemoryUsage>(JOB_OBJECT_MEMORY_USAGE_INFORMATION)
            .map_or(peak, |usage| usage.job_memory);
        Ok((now, peak))
    }

    /// The job's CPU time and active processes.
    ///
    /// # Errors
    /// When the job's accounting cannot be read.
    pub fn accounting(&self) -> io::Result<(Duration, u32)> {
        let info = self
            .query::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>(JobObjectBasicAccountingInformation)?;
        // 100-nanosecond units.
        let ticks =
            u64::try_from(info.TotalUserTime.saturating_add(info.TotalKernelTime)).unwrap_or(0);
        Ok((
            Duration::from_nanos(ticks.saturating_mul(100)),
            info.ActiveProcesses,
        ))
    }

    /// Whether the process `pid` is in this job (or a job nested in it).
    ///
    /// # Errors
    /// When the process cannot be opened (it is gone, for example).
    pub fn contains(&self, pid: u32) -> io::Result<bool> {
        // SAFETY: opens a query handle, owned below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = Handle(process);
        let mut result = 0;
        // SAFETY: both handles are open; `result` is a valid out-pointer.
        check(unsafe { IsProcessInJob(process.0, self.as_raw(), &raw mut result) })?;
        Ok(result != 0)
    }

    pub(super) fn associate(&self, port: &Handle, key: usize) -> io::Result<()> {
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: ptr::without_provenance_mut::<c_void>(key),
            CompletionPort: port.0,
        };
        self.set(JobObjectAssociateCompletionPortInformation, &association)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Setting no caps on a job that had them lifts them all (warn mode on a session's or the
    /// total's job): the memory and process flags and the CPU rate.
    #[test]
    fn empty_caps_lift_the_caps_a_job_had() {
        let job = Job::new().unwrap();
        job.limit(
            &Caps {
                memory_bytes: Some(256 << 20),
                processes: Some(8),
                cpu_percent: Some(25),
                ..Caps::default()
            },
            false,
        )
        .unwrap();
        let flags = |job: &Job| {
            job.query::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>(JobObjectExtendedLimitInformation)
                .unwrap()
                .BasicLimitInformation
                .LimitFlags
        };
        let rate = |job: &Job| {
            job.query::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>(JobObjectCpuRateControlInformation)
                .unwrap()
                .ControlFlags
        };
        assert_ne!(flags(&job) & JOB_OBJECT_LIMIT_JOB_MEMORY, 0);
        assert_ne!(rate(&job), 0);
        job.limit(&Caps::default(), false).unwrap();
        assert_eq!(flags(&job) & JOB_OBJECT_LIMIT_JOB_MEMORY, 0);
        assert_eq!(flags(&job) & JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0);
        assert_ne!(flags(&job) & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0);
        assert_eq!(rate(&job), 0);
    }
}
