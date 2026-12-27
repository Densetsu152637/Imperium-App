use super::{CONTAINER_VARIABLES, TreeLaunch, appcontainer, command_line, quote, spawn_tree};
use std::{
    cell::{Cell, RefCell},
    ffi::{OsStr, OsString},
    os::windows::{
        io::{AsHandle as _, AsRawHandle as _},
        process::CommandExt as _,
    },
    path::PathBuf,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};

use windows_sys::Win32::{
    Foundation::{
        CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
        HANDLE_FLAG_INHERIT, SetHandleInformation,
    },
    System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess},
};

thread_local! {
    /// Whether `before_create` starts its unrelated child (only for the test below, on its
    /// own thread; other launches are not touched).
    static PROBING: Cell<bool> = const { Cell::new(false) };
    /// The daemon's handles it checked, and those the unrelated child also held.
    static CHECKED: Cell<usize> = const { Cell::new(0) };
    static LEAKED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn cmd() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root).join("System32").join("cmd.exe")
}

/// Called just before the worker's `CreateProcessAsUserW` with the daemon's handles to the
/// worker's three pipe ends: the moment another thread's spawn would race it (review M1).
/// Starts an unrelated child the way the rest of the daemon does (Rust's `Command`, which
/// inherits every inheritable handle), suspended, and records which of `handles` it holds: a
/// handle it inherited has the same value and names the same object. Under the earlier launch,
/// whose child ends were inheritable from their creation until the launch returned, it held
/// all three.
pub(super) fn before_create(handles: &[HANDLE]) {
    if !PROBING.get() {
        return;
    }
    let mut child = std::process::Command::new(cmd())
        .args(["/c", "exit"])
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()
        .expect("the unrelated child starts");
    let process = child.as_raw_handle();
    for handle in handles {
        if holds(process, *handle) {
            LEAKED.with_borrow_mut(|leaked| leaked.push(*handle as usize));
        }
        CHECKED.set(CHECKED.get() + 1);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `process` holds `handle` as a child that inherited it would: under the same value, for
/// the same object.
fn holds(process: HANDLE, handle: HANDLE) -> bool {
    let mut copy: HANDLE = ptr::null_mut();
    // SAFETY: `process` is a child's handle (full access), `copy` a valid out-pointer; a value the
    // child does not hold fails harmlessly.
    let held = unsafe {
        DuplicateHandle(
            process,
            handle,
            GetCurrentProcess(),
            &raw mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    if !held {
        return false;
    }
    // SAFETY: two open handles.
    let same = unsafe { CompareObjectHandles(copy, handle) } != 0;
    // SAFETY: `copy` was just made here and is closed once.
    unsafe { CloseHandle(copy) };
    same
}

/// The throwaway sandbox's launch inherits its three streams through a handle list; an inheritable
/// handle this process holds besides them does not reach the child.
#[test]
fn a_tree_inherits_only_its_standard_streams() {
    let name = "Imperium.LaunchTest";
    let container = appcontainer::make_profile(name, name).unwrap();
    let own = appcontainer::capability_sid("Imperium.LaunchTest.run").unwrap();
    let environment: Vec<(OsString, OsString)> = CONTAINER_VARIABLES
        .iter()
        .filter_map(|name| Some((OsString::from(name), std::env::var_os(name)?)))
        .collect();
    let canary = tempfile::tempfile().unwrap();
    let handle = canary.as_raw_handle();
    // SAFETY: a handle owned by `canary`, which outlives the call.
    let set = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
    assert_ne!(set, 0, "{}", std::io::Error::last_os_error());

    let program = cmd();
    let (input, hold) = std::io::pipe().unwrap();
    let null = std::fs::OpenOptions::new().write(true).open("NUL").unwrap();
    let tree = spawn_tree(&TreeLaunch {
        container: &container,
        capabilities: std::slice::from_ref(&own),
        own: &own,
        program: &program,
        // Waits for a line until its input closes.
        command: &command_line(
            &program,
            &["/d", "/c", "set", "/p", "x="].map(OsString::from),
        ),
        folder: program.parent().unwrap(),
        environment: &environment,
        stdio: [input.as_handle(), null.as_handle(), null.as_handle()],
    })
    .expect("the command starts with a capability of its own");
    let reached = holds(tree.process.0, handle);

    // The control: a child with plain inheritance does hold it.
    let mut plain = std::process::Command::new(cmd())
        .args(["/c", "exit"])
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()
        .unwrap();
    let control = holds(plain.as_raw_handle(), handle);
    let _ = plain.kill();
    let _ = plain.wait();

    drop(hold);
    let code = tree.wait_blocking();
    drop(tree);
    let _ = appcontainer::delete_profile(name);
    assert!(control, "the control child did not inherit the handle");
    assert!(!reached, "the confined child inherited the handle");
    assert!(code.is_some(), "the exit code was not read");
}

/// Making a profile that exists, from several callers at once, must leave it there: unserialized,
/// `CreateAppContainerProfile` deletes it and launches into it fail with "file not found".
#[test]
fn a_profile_made_by_many_at_once_stays_launchable() {
    let name = "Imperium.ProfileRaceTest";
    let container = appcontainer::make_profile(name, name).unwrap();
    let own = appcontainer::capability_sid("Imperium.ProfileRaceTest.run").unwrap();
    let environment: Vec<(OsString, OsString)> = CONTAINER_VARIABLES
        .iter()
        .filter_map(|name| Some((OsString::from(name), std::env::var_os(name)?)))
        .collect();
    let program = cmd();
    let command = command_line(&program, &["/d", "/c", "exit"].map(OsString::from));
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("NUL")
        .unwrap();

    let done = AtomicBool::new(false);
    let failures = std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // A refused call is the other callers' business; the profile must stay.
                    let _ = appcontainer::make_profile(name, name);
                }
            });
        }
        let failures: Vec<String> = (0..200)
            .filter_map(|_| {
                spawn_tree(&TreeLaunch {
                    container: &container,
                    capabilities: std::slice::from_ref(&own),
                    own: &own,
                    program: &program,
                    command: &command,
                    folder: program.parent().unwrap(),
                    environment: &environment,
                    stdio: [null.as_handle(), null.as_handle(), null.as_handle()],
                })
                .map(|tree| {
                    let _ = tree.wait_blocking();
                })
                .err()
            })
            .collect();
        done.store(true, Ordering::Relaxed);
        failures
    });
    let _ = appcontainer::delete_profile(name);
    assert_eq!(failures, Vec::<String>::new());
}

#[tokio::test]
async fn a_child_started_while_the_worker_starts_inherits_none_of_its_pipes() {
    PROBING.set(true);
    let launched = super::spawn(&cmd(), &["/c".into(), "exit".into()], 64, None);
    PROBING.set(false);
    let confined = launched.expect("the stand-in worker starts");
    drop(confined);
    assert_eq!(
        CHECKED.get(),
        3,
        "the probe did not run before the worker's start"
    );
    let leaked = LEAKED.take();
    assert!(
        leaked.is_empty(),
        "a child started meanwhile inherited the worker's pipe ends {leaked:?}"
    );
}

#[test]
fn arguments_are_quoted_for_the_c_runtime() {
    assert_eq!(quote(OsStr::new("plain")), "plain");
    assert_eq!(quote(OsStr::new("two words")), "\"two words\"");
    assert_eq!(quote(OsStr::new(r"C:\a b\")), r#""C:\a b\\""#);
    assert_eq!(quote(OsStr::new(r#"say "hi""#)), r#""say \"hi\"""#);
    assert_eq!(quote(OsStr::new("")), "\"\"");
}
