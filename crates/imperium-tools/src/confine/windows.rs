//! The CAS profile on Windows: the daemon starts itself as `imperium-core confine --profile cas
//! -- ...` (the launcher), which creates the AppContainer, the server's job and the front, and
//! serves the broker that starts the workers (`imperium_ipc::confine`). All the Win32 calls are
//! in `imperium-ipc`; nothing here is `unsafe`.
//!
//! The profile's folder grant (read and execute on the environment root, to the container's SID)
//! is made at setup (`imperium runtime cas setup`, through `imperium_ipc::confine::grant_read_execute`),
//! not at launch. The profile's temporary folder is the container's own (`AC\Temp`), so
//! `Profile::temp` is not used here.

use std::ffi::OsString;
use std::path::Path;

use imperium_ipc::confine::{
    AppContainer, CAS_CONTAINER, FrontLaunch, IsolatedLaunch, LOOKUP_CONTAINER, run_front,
    run_isolated,
};

use super::launcher::{LauncherArgs, is_lookup_launch, parse_launcher_args, parse_lookup_args};
use super::{Launch, Profile, Unavailable};

/// The workers' command line after the interpreter: isolated, no bytecode, the worker module, and
/// the limits (the broker's own choice, never a request's).
fn worker_args(cpu_seconds: u32, memory_mib: u32) -> Vec<OsString> {
    ["-I", "-B", "-m", "imperium_cas.worker", "--cpu-seconds"]
        .into_iter()
        .map(OsString::from)
        .chain([
            cpu_seconds.to_string().into(),
            "--memory-mib".into(),
            memory_mib.to_string().into(),
        ])
        .collect()
}

/// Whether the AppContainer can be created here, or why not.
pub(crate) fn available() -> Result<(), Unavailable> {
    AppContainer::open_or_create(CAS_CONTAINER)
        .map(|_| ())
        .map_err(|error| {
            Unavailable::new(format!(
                "the AppContainer profile cannot be opened: {error}"
            ))
        })
}

/// The launch through `launcher`, which must be a program that runs [`run_launcher`] when its
/// first argument is `confine` (the daemon itself, in production).
pub fn launch_via(
    launcher: &Path,
    profile: &Profile,
    program: &Path,
    args: &[OsString],
) -> Result<Launch, Unavailable> {
    let lookup = profile.program().is_some();
    if let Some(only) = profile.program() {
        super::check_lookup(profile, only, program)?;
        AppContainer::open_or_create(LOOKUP_CONTAINER).map_err(|error| {
            Unavailable::new(format!(
                "the AppContainer profile cannot be opened: {error}"
            ))
        })?;
    } else {
        super::check_inside_root(profile, program)?;
    }
    let system_root = std::env::var_os("SystemRoot")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Unavailable::new("SystemRoot is not set"))?;
    let limits = profile.limits();
    let mut launch_args: Vec<OsString> = vec![
        "confine".into(),
        "--profile".into(),
        "cas".into(),
        "--".into(),
        limits.cpu_seconds.to_string().into(),
        limits.memory_mib.to_string().into(),
        limits.wall_seconds.to_string().into(),
        program.as_os_str().to_owned(),
    ];
    if lookup {
        launch_args = vec![
            "confine".into(),
            "--profile".into(),
            "lookup".into(),
            "--".into(),
            limits.memory_mib.to_string().into(),
            profile.root().as_os_str().to_owned(),
            program.as_os_str().to_owned(),
        ];
    }
    launch_args.extend(args.iter().cloned());
    Ok(Launch {
        program: launcher.to_path_buf(),
        args: launch_args,
        // The launcher starts from nothing too, but it needs the system folder's name.
        env: vec![("SystemRoot".into(), system_root)],
        cwd: profile.root().to_path_buf(),
    })
}

/// The launch through the running program, which the daemon re-executes (`imperium-core confine`).
pub(crate) fn launch(
    profile: &Profile,
    program: &Path,
    args: &[OsString],
) -> Result<Launch, Unavailable> {
    let launcher = std::env::current_exe()
        .map_err(|error| Unavailable::new(format!("the launcher cannot be found: {error}")))?;
    launch_via(&launcher, profile, program, args)
}

/// The launcher: runs the command line after `confine` and returns the exit code of the process.
/// The front's exit code when it ran; 64 for a refused command line, 71 when the sandbox could not
/// be built (nothing then runs unconfined).
pub fn run_launcher<I>(args: I) -> i32
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    if is_lookup_launch(&args) {
        return run_lookup(&args);
    }
    let LauncherArgs {
        cpu_seconds,
        memory_mib,
        wall_seconds,
        program,
        args,
    } = match parse_launcher_args(args) {
        Ok(parsed) => parsed,
        Err(reason) => {
            eprintln!("imperium-core confine: {reason}");
            return 64;
        }
    };
    let launch = FrontLaunch {
        container: CAS_CONTAINER.to_owned(),
        program,
        args,
        worker_args: worker_args(cpu_seconds, memory_mib),
        cpu_seconds,
        memory_mib,
        wall_seconds,
    };
    match run_front(&launch) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("imperium-core confine: {error}");
            71
        }
    }
}

/// The lookup server: alone in its own container, no broker and no workers.
fn run_lookup(args: &[OsString]) -> i32 {
    let parsed = match parse_lookup_args(args) {
        Ok(parsed) => parsed,
        Err(reason) => {
            eprintln!("imperium-core confine: {reason}");
            return 64;
        }
    };
    let launch = IsolatedLaunch {
        container: LOOKUP_CONTAINER.to_owned(),
        program: parsed.program,
        args: parsed.args,
        read_folders: vec![parsed.packs],
        memory_mib: parsed.memory_mib,
    };
    match run_isolated(&launch) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("imperium-core confine: {error}");
            71
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workers_command_line_is_fixed_and_carries_the_limits() {
        let args: Vec<String> = worker_args(15, 1024)
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-I",
                "-B",
                "-m",
                "imperium_cas.worker",
                "--cpu-seconds",
                "15",
                "--memory-mib",
                "1024"
            ]
        );
    }
}
