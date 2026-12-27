//! The fixed allowlist confinement profile for built-in servers that touch no workspace (the
//! CAS server). It is OS-sandbox technology (bubblewrap on Linux, Seatbelt on macOS) but, unlike
//! the commands' OS tier ([`crate::Sandbox`]), it starts from nothing: the process and every
//! process it starts get read and execute access to one environment folder (and, on Linux, the
//! system library folders), a private temporary folder and a minimal environment. They get no
//! workspace, no network, no home folder, no configuration or data folder beyond the root, and
//! none of the launcher's environment.
//!
//! The profile ignores the session's isolation tier, network setting and folders, and it fails
//! closed: where the sandbox cannot run, [`available`] says why and [`launch`] refuses; nothing
//! here ever starts a program unconfined. Windows has its own implementation (`windows`): an
//! AppContainer, a server job and a broker, started through the daemon's own `confine` entry.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod launcher;
mod linux;
mod macos;
#[cfg(windows)]
mod windows;

pub use launcher::{
    LauncherArgs, LookupArgs, is_lookup_launch, parse_launcher_args, parse_lookup_args,
};
#[cfg(windows)]
pub use windows::{launch_via, run_launcher};

/// The launcher is a Windows program; elsewhere it refuses (the sandbox there is `bwrap` or
/// Seatbelt, started by [`launch`]).
#[cfg(not(windows))]
pub fn run_launcher<I>(_args: I) -> i32
where
    I: IntoIterator<Item = OsString>,
{
    eprintln!("imperium-core confine: only Windows uses the confine launcher");
    64
}

/// The limits of one call that the Windows broker applies to every worker it starts (the front
/// itself carries them on the other systems). They are the plan's defaults until the user layer
/// changes them; the launcher checks them against the caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallLimits {
    /// CPU seconds a call may use.
    pub cpu_seconds: u32,
    /// Committed memory a call may add, in MiB.
    pub memory_mib: u32,
    /// Wall-clock seconds a call may take.
    pub wall_seconds: u32,
}

impl Default for CallLimits {
    fn default() -> Self {
        CallLimits {
            cpu_seconds: 15,
            memory_mib: 1024,
            wall_seconds: 20,
        }
    }
}

/// What a confined process may see: the environment root (read and execute), a private temporary
/// folder and a minimal environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    root: PathBuf,
    temp: PathBuf,
    env: Vec<(String, String)>,
    limits: CallLimits,
    /// The lookup profile's one program; `None` is the CAS profile.
    program: Option<PathBuf>,
}

impl Profile {
    /// A profile over the environment folder `root`, with `temp` as the private temporary folder
    /// on macOS (on Linux the sandbox's own empty `/tmp` is used and `temp` is not mounted). Both
    /// are resolved through links when they exist, so a rule written for one matches the other
    /// (a folder that does not exist yet is resolved through its nearest existing parent: on
    /// macOS `/var` is a link to `/private/var` and Seatbelt matches the resolved path).
    /// The environment is `PATH` (the environment's own `bin` folder only) and `LANG`.
    pub fn new(root: impl AsRef<Path>, temp: impl AsRef<Path>) -> Self {
        let root = resolve(root.as_ref());
        let env = vec![
            ("PATH".to_owned(), root.join("bin").display().to_string()),
            ("LANG".to_owned(), "C.UTF-8".to_owned()),
        ];
        Profile {
            root,
            temp: resolve(temp.as_ref()),
            env,
            limits: CallLimits::default(),
            program: None,
        }
    }

    /// The reference lookup server's profile: it may run the one program `program` (the daemon's
    /// own binary) and read it and the `packs` folder, and nothing else of the user's. It starts
    /// no process at all. `temp` is the only folder it can write to (macOS; Linux has its own
    /// empty `/tmp` and keeps the seccomp program in `temp`, outside the sandbox; Windows uses
    /// the container's folder). The memory limit is [`CallLimits::memory_mib`].
    pub fn lookup(
        program: impl AsRef<Path>,
        packs: impl AsRef<Path>,
        temp: impl AsRef<Path>,
    ) -> Self {
        Profile {
            root: resolve(packs.as_ref()),
            temp: resolve(temp.as_ref()),
            env: vec![("LANG".to_owned(), "C.UTF-8".to_owned())],
            limits: CallLimits::default(),
            program: Some(resolve(program.as_ref())),
        }
    }

    /// The lookup profile's one program; `None` for the CAS profile.
    pub fn program(&self) -> Option<&Path> {
        self.program.as_deref()
    }

    /// The same profile with the per-call limits the Windows broker gives its workers.
    #[must_use]
    pub fn with_limits(mut self, limits: CallLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The per-call limits (used on Windows only).
    pub fn limits(&self) -> CallLimits {
        self.limits
    }

    /// The environment folder, readable and executable inside.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The private temporary folder (macOS; see [`Profile::new`]).
    pub fn temp(&self) -> &Path {
        &self.temp
    }

    /// The minimal environment, without the `TMPDIR` the launch adds.
    pub fn env(&self) -> &[(String, String)] {
        &self.env
    }
}

/// `path` with links resolved: the whole path if it exists, else its nearest existing parent
/// resolved and the rest appended as written. Only on Unix, where the sandboxes run.
fn resolve(path: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
        let mut at = path;
        loop {
            if let Ok(real) = std::fs::canonicalize(at) {
                return missing.iter().rev().fold(real, |acc, part| acc.join(part));
            }
            match (at.parent(), at.file_name()) {
                (Some(parent), Some(name)) => {
                    missing.push(name);
                    at = parent;
                }
                _ => return path.to_path_buf(),
            }
        }
    }
    #[cfg(not(unix))]
    path.to_path_buf()
}

/// Why the sandbox cannot run here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    /// What is missing or refused.
    pub reason: String,
}

impl Unavailable {
    /// An unavailability with the given `reason`.
    pub(crate) fn new(reason: impl Into<String>) -> Self {
        Unavailable {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the confinement sandbox is unavailable: {}", self.reason)
    }
}

impl std::error::Error for Unavailable {}

/// A command line that runs a program inside the sandbox. The launching process starts
/// `program` with `args`, an empty environment plus `env`, and `cwd` as its working folder;
/// [`Launch::into_command`] does exactly that. The sandbox cleans the program's environment
/// itself, so a caller that forgets to clear its own still leaks nothing into the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The program to start.
    pub program: PathBuf,
    /// The arguments after the program.
    pub args: Vec<OsString>,
    /// The program's whole environment.
    pub env: Vec<(OsString, OsString)>,
    /// The program's working folder.
    pub cwd: PathBuf,
}

impl Launch {
    /// The command, started with an empty environment plus [`Launch::env`].
    pub fn into_command(self) -> Command {
        let mut command = Command::new(self.program);
        command
            .args(self.args)
            .env_clear()
            .envs(self.env)
            .current_dir(self.cwd);
        command
    }
}

/// Whether the sandbox can run here: the launcher exists and starts a sandbox that runs a
/// trivial program (on Ubuntu 24.04, an AppArmor restriction of unprivileged user namespaces
/// makes `bwrap` fail unless it has a profile). An error carries the reason.
pub fn available() -> Result<(), Unavailable> {
    if cfg!(target_os = "linux") {
        linux::available()
    } else if cfg!(target_os = "macos") {
        macos::available()
    } else if cfg!(windows) {
        windows_available()
    } else {
        Err(no_profile())
    }
}

#[cfg(windows)]
fn windows_available() -> Result<(), Unavailable> {
    windows::available()
}

#[cfg(not(windows))]
fn windows_available() -> Result<(), Unavailable> {
    Err(no_profile())
}

#[cfg(windows)]
fn windows_launch(
    profile: &Profile,
    program: &Path,
    args: &[OsString],
) -> Result<Launch, Unavailable> {
    windows::launch(profile, program, args)
}

#[cfg(not(windows))]
fn windows_launch(
    _profile: &Profile,
    _program: &Path,
    _args: &[OsString],
) -> Result<Launch, Unavailable> {
    Err(no_profile())
}

fn no_profile() -> Unavailable {
    Unavailable::new("this operating system has no confinement profile yet")
}

/// Refuses a program that is not an absolute path inside the profile's root.
pub(crate) fn check_inside_root(profile: &Profile, program: &Path) -> Result<(), Unavailable> {
    // `starts_with` compares components lexically, so `<root>/../bin/sh` would pass it.
    let escapes = program
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir));
    if !program.is_absolute() || escapes || !program.starts_with(profile.root()) {
        return Err(Unavailable::new(format!(
            "{} is not inside the environment root {}",
            program.display(),
            profile.root().display()
        )));
    }
    Ok(())
}

/// The lookup profile runs its one program and needs its packs folder; nothing starts where
/// either is missing.
fn check_lookup(profile: &Profile, only: &Path, program: &Path) -> Result<(), Unavailable> {
    if !program.is_absolute() || resolve(program) != only {
        return Err(Unavailable::new(format!(
            "{} is not the program of this profile",
            program.display()
        )));
    }
    if !profile.root().is_dir() {
        return Err(Unavailable::new("the packs folder does not exist"));
    }
    Ok(())
}

/// The command line that runs `program` (inside `profile`'s root, an absolute path) with `args`
/// in the sandbox. It never returns an unconfined command: where the sandbox cannot be built,
/// it is an error.
pub fn launch(
    profile: &Profile,
    program: impl AsRef<Path>,
    args: impl IntoIterator<Item = impl Into<OsString>>,
) -> Result<Launch, Unavailable> {
    let program = program.as_ref();
    match profile.program() {
        None => check_inside_root(profile, program)?,
        Some(only) => check_lookup(profile, only, program)?,
    }
    let program = profile.program().unwrap_or(program);
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if cfg!(target_os = "linux") {
        linux::launch(profile, program, &args)
    } else if cfg!(target_os = "macos") {
        macos::launch(profile, program, &args)
    } else if cfg!(windows) {
        windows_launch(profile, program, &args)
    } else {
        Err(no_profile())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_has_a_minimal_environment() {
        let profile = Profile::new("/opt/imperium/cas/env", "/opt/imperium/cas/tmp");
        let names: Vec<&str> = profile.env().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["PATH", "LANG"]);
        assert!(profile.env()[0].1.ends_with("bin"));
    }

    #[test]
    fn launch_refuses_a_program_outside_the_root() {
        let profile = Profile::new("/opt/imperium/cas/env", "/opt/imperium/cas/tmp");
        let error = launch(&profile, "/usr/bin/env", ["x"]).unwrap_err();
        assert!(error.reason.contains("not inside"), "{error}");
    }

    // Unix only: on Windows `/opt/...` is not absolute, so the test would pass for another reason.
    #[cfg(unix)]
    #[test]
    fn launch_refuses_a_program_that_climbs_out_of_the_root() {
        let profile = Profile::new("/opt/imperium/cas/env", "/opt/imperium/cas/tmp");
        let error = launch(&profile, "/opt/imperium/cas/env/../../bin/sh", ["x"]).unwrap_err();
        assert!(error.reason.contains("not inside"), "{error}");
    }

    #[test]
    fn into_command_clears_the_environment() {
        let launch = Launch {
            program: "/x/y".into(),
            args: vec!["a".into()],
            env: vec![("K".into(), "V".into())],
            cwd: "/".into(),
        };
        let command = launch.into_command();
        let envs: Vec<_> = command.get_envs().collect();
        assert_eq!(envs.len(), 1);
        assert_eq!(command.get_program(), "/x/y");
    }
}
