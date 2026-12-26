//! Process handles, and the system's process and thread snapshots.

use super::*;

/// A duplicate of `process`, so the unit holds the process (and its id) as long as it lives.
pub(super) fn duplicate(process: HANDLE) -> io::Result<Handle> {
    let mut copy: HANDLE = ptr::null_mut();
    // SAFETY: `process` is open; the copy goes to this process, with the same access.
    check(unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            process,
            GetCurrentProcess(),
            &raw mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    Ok(Handle(copy))
}

/// Resumes the suspended process `pid`: finds its threads with a Toolhelp snapshot, insists
/// there is exactly one, and resumes it. Returns how long the snapshot and its walk took.
pub(super) fn resume(pid: u32) -> Result<Duration, LimitError> {
    let start = Instant::now();
    let threads = threads_of(pid).map_err(|err| LimitError::new("resume", err))?;
    let snapshot = start.elapsed();
    let [thread] = threads.as_slice() else {
        return Err(LimitError::new(
            "resume",
            format!(
                "a suspended process should have one thread, found {}",
                threads.len()
            ),
        ));
    };
    // SAFETY: opens a thread handle with only the access needed, owned below.
    let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, *thread) };
    if handle.is_null() {
        return Err(LimitError::new("resume", io::Error::last_os_error()));
    }
    let handle = Handle(handle);
    // SAFETY: the open thread handle.
    let previous = unsafe { ResumeThread(handle.0) };
    if previous == u32::MAX {
        return Err(LimitError::new("resume", io::Error::last_os_error()));
    }
    Ok(snapshot)
}

/// The ids of the threads of `pid`, from a snapshot of every thread on the machine.
pub(super) fn threads_of(pid: u32) -> io::Result<Vec<u32>> {
    // SAFETY: a thread snapshot (the process id is ignored for threads), owned below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = Handle(snapshot);
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut threads = Vec::new();
    // SAFETY: the snapshot is open; `entry` has its size set as the call requires.
    let mut more = unsafe { Thread32First(snapshot.0, &raw mut entry) } != 0;
    while more {
        if entry.th32OwnerProcessID == pid {
            threads.push(entry.th32ThreadID);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snapshot.0, &raw mut entry) } != 0;
    }
    Ok(threads)
}

/// Every process on the machine: its id and executable name.
pub(super) fn processes() -> io::Result<Vec<(u32, String)>> {
    // SAFETY: a process snapshot, owned below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = Handle(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: the snapshot is open; `entry` has its size set as the call requires.
    let mut more = unsafe { Process32FirstW(snapshot.0, &raw mut entry) } != 0;
    while more {
        let len = entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szExeFile.len());
        found.push((
            entry.th32ProcessID,
            String::from_utf16_lossy(&entry.szExeFile[..len]),
        ));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &raw mut entry) } != 0;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_finds_this_process_threads() {
        let threads = threads_of(std::process::id()).unwrap();
        assert!(!threads.is_empty());
    }
}
