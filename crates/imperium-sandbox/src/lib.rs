//! The throwaway sandbox's core: everything a headless run needs around a sandboxed command
//! except the OS mechanism that confines it.
//!
//! A run gets one private folder ([`Run`]) holding a copy of the caller's workspace, an empty
//! home and an empty temporary folder. The copy is made without ever following a link
//! ([`copy_workspace`]), leaves out the files the safety floor guards as secrets, and is
//! described by a [`Manifest`] (path, size, SHA-256). When the sandboxed process tree is gone,
//! [`extract`] reads the copy back the same way and reports what changed and what must never
//! reach the host; [`apply`] writes the allowed changes back onto the caller's workspace and
//! [`diff`] renders them as a unified diff. Extraction reads the run folder only, so it is
//! independent of the backend that confined the commands.
//!
//! A backend implements [`Backend`] (a `probe` and a `command`
//! built from a [`SandboxSpec`]); the clean environment ([`build_environment`]), the workspace
//! and read-grant checks ([`check_workspace`], [`check_read_grant`]), the stale-run sweep
//! ([`sweep`]) and the disk cap's size poll ([`DiskWatcher`]) are shared by all of them.
//!
//! The Linux backend is [`Bubblewrap`], the macOS one is [`Seatbelt`] and the Windows one is
//! `AppContainer`; [`execute`] runs a command in any of them inside an `imperium-limits` unit with a
//! timeout and the disk cap's poll.
//!
//! The crate contains no `unsafe`: on Unix the directory-relative, link-refusing calls come from
//! `rustix`, and on Windows from `std` with `FILE_FLAG_OPEN_REPARSE_POINT`. The Windows backend's
//! system calls are in `imperium-script`, whose confined launch it shares.

#![warn(unreachable_pub)]

mod backend;
mod container;
mod copy;
mod disk;
mod env;
mod error;
mod exec;
mod extract;
mod fsx;
mod host_program;
mod linux;
mod macos;
mod manifest;
mod names;
mod paths;
mod programs;
mod run;
mod seccomp;
mod throwaway;
mod walk;
#[cfg(windows)]
mod windows;

pub use backend::{Backend, Probe, ProbeReason, SandboxSpec, SecretEnv};
pub use container::Container;
pub use copy::{
    CopyOptions, CopyReport, ExcludeReason, Excluded, HardLink, LinkNote, Skipped, copy_workspace,
};
pub use disk::{BLOCK_BYTES, DISK_POLL_INTERVAL, DiskLimit, DiskWatcher, FolderSize, folder_size};
pub use env::{EnvSpec, build_environment, refuse_env_name, refuse_granted_name};
pub use error::SandboxError;
pub use exec::{CAPTURE_LIMIT, ExecOptions, Executed, Outcome, execute, host_limits};
pub use extract::{
    ApplyOptions, ApplyReport, Change, ChangeStatus, Conflict, ExtractOptions, Extraction,
    MAX_FILE_BYTES, Refusal, RefusalReason, apply, check_final_path, diff, extract, refuse_reason,
};
pub use host_program::{
    BWRAP_FIXED_PATHS, PROBE_TIME_LIMIT, bubblewrap_program, output_within, trusted_program,
};
pub use linux::{BWRAP_ENV, Bubblewrap, BubblewrapVersion};
pub use macos::{SEATBELT_PROCESS_ARGUMENTS, SEATBELT_PROCESS_LIST, Seatbelt};
pub use manifest::{Manifest, ManifestEntry};
pub use names::HostRules;
pub use paths::{HostPaths, check_read_grant, check_workspace};
pub use programs::{default_path_dirs, system_program_folders};
pub use run::{Run, RunPaths, RunRoot, Swept, sweep};
pub use seccomp::no_process_filter;
pub use throwaway::{FinishOptions, Finished, PrepareOptions, Prepared, prepare};
#[cfg(windows)]
pub use windows::{AppContainer, allow_read, run_if_launcher};

/// The canonical form of `path`, written the way the paths this crate returns are: without Windows'
/// `\\?\` prefix.
///
/// # Errors
///
/// The path does not exist or cannot be read.
pub fn canonical_path(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    paths::canonical(path)
}

/// A hook the tests use to change a file between the walk that saw it and the open that reads
/// it. It is called with the path relative to the walked folder, before every open.
#[doc(hidden)]
pub type OpenHook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;
