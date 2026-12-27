//! Windows confinement for the CAS server (`imperium-tools::confine`): an AppContainer, Job
//! Objects and a broker that starts the server's workers. This is the only place the Win32 calls
//! live; `imperium-tools` and `imperium-core` call the safe wrappers (`AppContainer`,
//! `grant_read_execute`, `spawn_confined`, `Broker`, `BrokerClient`, `run_front`).
//!
//! The pieces:
//!
//! - [`container`]: the AppContainer profile and its SID, and the ACL grant of read and execute on
//!   the environment root to that SID only;
//! - [`job`]: Job Objects (kill on close, active-process, memory and CPU limits, UI restrictions,
//!   no error report on a crash);
//! - [`spawn`]: `CreateProcessW` with security capabilities, a job list, the child-process policy,
//!   a handle list and an explicit environment block;
//! - [`broker`] and [`client`]: the worker broker of the plan's D3 and its client;
//! - [`front`]: the launcher's flow: the server job, the front, the broker pipe and the exit code.
//!
//! Every `unsafe` block says why it is sound. Nothing here panics on a hostile peer: a request the
//! broker cannot parse exactly is a refusal, and a refusal ends the front.

mod broker;
mod client;
mod container;
mod front;
mod isolated;
mod job;
mod spawn;

pub use broker::{Broker, BrokerConfig, BrokerEnd, FrontProcess, WorkerLimits};
pub use client::{BrokerClient, ExitEvent, RemoteWorker};
pub use container::{AppContainer, grant_read_execute, grant_read_execute_file};
pub use front::{
    ACTIVE_PROCESS_LIMIT, FrontLaunch, WARMUP_CPU_SECONDS, WARMUP_MEMORY_MIB, run_front,
};
pub use isolated::{IsolatedLaunch, run_isolated};
pub use job::{Job, JobLimits};
pub use spawn::{ConfinedChild, Inheritable, SpawnSpec, pipe_pair, spawn_confined};
#[cfg(feature = "test-support")]
pub use spawn::{
    can_duplicate_handles_of, current_thread_id, process_rights_on, take_spawn_trace,
    thread_rights_on,
};

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HLOCAL, LocalFree,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Where the front finds the broker pipe: `<read handle>,<write handle>` (the handle values in
/// its own handle table). It is the only variable the launcher adds to the front's environment.
pub const BROKER_ENV: &str = "IMPERIUM_CAS_BROKER";

/// The name of the AppContainer profile the CAS server runs in.
pub const CAS_CONTAINER: &str = "Imperium.Cas";

/// The reference lookup server's AppContainer profile.
pub const LOOKUP_CONTAINER: &str = "Imperium.Lookup";

/// A nul-terminated UTF-16 string for a Win32 call; a string holding a nul is refused (a nul would
/// cut the value short in the callee, so the callee would see something else than was checked).
fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a string holds a nul character",
        ));
    }
    wide.push(0);
    Ok(wide)
}

/// The last Win32 error of the calling thread as an `io::Error`, naming the call.
fn os_error(call: &str) -> io::Error {
    let error = io::Error::last_os_error();
    io::Error::new(error.kind(), format!("{call} failed: {error}"))
}

/// A `WIN32_ERROR` return value (zero is success) as an `io::Result`.
fn win32(code: u32, call: &str) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        let error = io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX));
        Err(io::Error::new(
            error.kind(),
            format!("{call} failed: {error}"),
        ))
    }
}

/// A failed `HRESULT` as an `io::Error`.
fn hresult(hr: i32, call: &str) -> io::Result<()> {
    if hr >= 0 {
        return Ok(());
    }
    // A Win32 error wrapped in an HRESULT (facility 7) carries the code in its low 16 bits.
    let bits = hr as u32;
    let code = if bits >> 16 == 0x8007 {
        bits & 0xffff
    } else {
        bits
    };
    let error = io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX));
    Err(io::Error::new(
        error.kind(),
        format!("{call} failed: {error}"),
    ))
}

/// The raw handle of an owned one.
fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle() as HANDLE
}

/// A copy of `handle` in this process, optionally inheritable by a child.
fn duplicate(handle: &OwnedHandle, inheritable: bool) -> io::Result<OwnedHandle> {
    let mut copy: HANDLE = std::ptr::null_mut();
    // SAFETY: both process arguments are this process's pseudo handle, `handle` is a valid handle
    // it owns for the whole call, and `copy` is a valid out pointer. The result is wrapped at
    // once.
    let ok = unsafe {
        let current = GetCurrentProcess();
        DuplicateHandle(
            current,
            raw(handle),
            current,
            &mut copy,
            0,
            i32::from(inheritable),
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        return Err(os_error("DuplicateHandle"));
    }
    // SAFETY: DuplicateHandle succeeded, so `copy` is a new handle nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(copy) })
}

/// Memory from `LocalAlloc` (a security descriptor, an ACL), freed on drop.
struct LocalMemory(*mut std::ffi::c_void);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from a Win32 call documented to be freed with LocalFree,
            // and `LocalMemory` is its only owner.
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
    }
}

/// The environment as `(name, value)` pairs in the form `CreateProcessW` takes it: one block of
/// `NAME=value` strings, each nul-terminated, sorted by name without case, and one more nul.
fn environment_block(env: &[(OsString, OsString)]) -> io::Result<Vec<u16>> {
    let mut sorted: Vec<(&OsString, &OsString)> = env.iter().map(|(k, v)| (k, v)).collect();
    sorted.sort_by_key(|(name, _)| name.to_string_lossy().to_uppercase());
    let mut block: Vec<u16> = Vec::new();
    for (name, value) in sorted {
        let name_wide: Vec<u16> = name.encode_wide().collect();
        let empty = name_wide.is_empty();
        if empty || name_wide.contains(&0) || name_wide.contains(&u16::from(b'=')) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an environment variable name is empty or holds `=` or a nul",
            ));
        }
        let value_wide: Vec<u16> = value.encode_wide().collect();
        if value_wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "an environment variable value holds a nul",
            ));
        }
        block.extend(name_wide);
        block.push(u16::from(b'='));
        block.extend(value_wide);
        block.push(0);
    }
    // An empty block still ends in two nuls.
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// One argument quoted for a `CreateProcessW` command line (the rules of
/// `CommandLineToArgvW`): quoted when empty or holding a space, tab or quote, with the
/// backslashes before a quote doubled.
fn push_arg(line: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    let units: Vec<u16> = arg.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "an argument holds a nul character",
        ));
    }
    let plain = !units.is_empty()
        && !units
            .iter()
            .any(|unit| matches!(*unit, 0x20 | 0x09 | 0x0a | 0x0b | 0x22));
    if plain {
        line.extend(units);
        return Ok(());
    }
    line.push(u16::from(b'"'));
    let mut backslashes = 0usize;
    for unit in units {
        if unit == u16::from(b'\\') {
            backslashes += 1;
            continue;
        }
        if unit == u16::from(b'"') {
            line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2 + 1));
        } else {
            line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        }
        backslashes = 0;
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
    line.push(u16::from(b'"'));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quoted(args: &[&str]) -> String {
        let mut line = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            if index > 0 {
                line.push(u16::from(b' '));
            }
            push_arg(&mut line, OsStr::new(arg)).unwrap();
        }
        String::from_utf16(&line).unwrap()
    }

    #[test]
    fn arguments_are_quoted_for_the_command_line() {
        assert_eq!(quoted(&["a", "b"]), "a b");
        assert_eq!(quoted(&["a b", ""]), "\"a b\" \"\"");
        assert_eq!(quoted(&["say \"hi\""]), r#""say \"hi\"""#);
        assert_eq!(quoted(&[r"C:\dir with space\"]), r#""C:\dir with space\\""#);
        assert_eq!(quoted(&[r"C:\plain\"]), r"C:\plain\");
    }

    #[test]
    fn an_argument_with_a_nul_is_refused() {
        let mut line = Vec::new();
        assert!(push_arg(&mut line, OsStr::new("a\0b")).is_err());
    }

    #[test]
    fn the_environment_block_is_sorted_and_double_terminated() {
        let env = vec![
            (OsString::from("b"), OsString::from("2")),
            (OsString::from("A"), OsString::from("1")),
        ];
        let block = environment_block(&env).unwrap();
        let text = String::from_utf16(&block).unwrap();
        assert_eq!(text, "A=1\0b=2\0\0");
        assert_eq!(environment_block(&[]).unwrap(), vec![0, 0]);
    }

    #[test]
    fn a_bad_environment_variable_is_refused() {
        for (name, value) in [("", "x"), ("A=B", "x"), ("A", "x\0y")] {
            let env = vec![(OsString::from(name), OsString::from(value))];
            assert!(environment_block(&env).is_err(), "{name}={value}");
        }
    }
}
