//! The Linux profile: bubblewrap, found at a fixed path by the lookup the OS tier uses
//! ([`imperium_sandbox::bubblewrap_program`], never through `PATH`), started from an empty root. Only the environment root (at its own path) and the system library folders are
//! bound, read-only; there is no `/home` and no `/etc`. The builders are plain functions over
//! values so they are tested on every OS; only the parts that run `bwrap` are Linux-only.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use imperium_sandbox::{BWRAP_FIXED_PATHS, PROBE_TIME_LIMIT, output_within};

use super::{Launch, Profile, Unavailable};

/// The system folders a dynamically linked program needs, bound as they exist.
const SYSTEM: [&str; 4] = ["/usr", "/lib", "/lib64", "/lib32"];

/// One system folder as the host has it: a folder to bind, or (merged `/usr`) a link to recreate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SystemEntry {
    Bind(PathBuf),
    Link { path: PathBuf, target: PathBuf },
}

/// The refusal where there is no bubblewrap to run.
fn missing() -> Unavailable {
    Unavailable::new(format!(
        "bubblewrap was not found as a root-owned program at {}; install the bubblewrap package",
        BWRAP_FIXED_PATHS.join(", ")
    ))
}

/// The system folders that exist on this host, folder or link.
pub(crate) fn system_entries() -> Vec<SystemEntry> {
    SYSTEM
        .iter()
        .filter_map(|name| {
            let path = PathBuf::from(name);
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).ok()?;
                Some(SystemEntry::Link { path, target })
            } else if meta.is_dir() {
                Some(SystemEntry::Bind(path))
            } else {
                None
            }
        })
        .collect()
}

fn os(value: impl Into<OsString>) -> OsString {
    value.into()
}

/// The arguments every sandbox gets: every namespace unshared, nothing inherited, the system
/// folders, a fresh `/proc` and `/dev` and an empty `/tmp`.
fn base_args(system: &[SystemEntry]) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]
    .iter()
    .map(|arg| os(*arg))
    .collect();
    for entry in system {
        match entry {
            SystemEntry::Bind(path) => {
                args.extend([os("--ro-bind"), path.into(), path.into()]);
            }
            SystemEntry::Link { path, target } => {
                args.extend([os("--symlink"), target.into(), path.into()]);
            }
        }
    }
    args
}

/// The `bwrap` arguments (after the `bwrap` program itself) that run `program` with `args`.
/// The environment root is bound at its own absolute path, so paths inside and out agree.
pub(crate) fn bwrap_args(
    profile: &Profile,
    system: &[SystemEntry],
    program: &Path,
    args: &[OsString],
) -> Vec<OsString> {
    let mut out = base_args(system);
    let root = profile.root();
    out.extend([os("--ro-bind"), root.into(), root.into()]);
    if let Some(binary) = profile.program() {
        out.extend([os("--ro-bind"), binary.into(), binary.into()]);
    }
    for (name, value) in profile.env() {
        out.extend([os("--setenv"), os(name), os(value)]);
    }
    out.extend([os("--setenv"), os("TMPDIR"), os("/tmp")]);
    out.extend([os("--chdir"), os("/"), os("--"), program.into()]);
    out.extend(args.iter().cloned());
    out
}

/// The arguments that run a trivial program in a sandbox, to find out whether `bwrap` can create
/// its namespaces here.
fn probe_args(system: &[SystemEntry], program: &Path) -> Vec<OsString> {
    let mut args = base_args(system);
    args.extend([os("--"), program.into()]);
    args
}

/// A `true` the probe can run: `/usr/bin/true`, else `/bin/true` (whichever is present; on a
/// merged `/usr` they are the same file).
pub(crate) fn probe_program(is_file: impl Fn(&Path) -> bool) -> PathBuf {
    ["/usr/bin/true", "/bin/true"]
        .iter()
        .map(PathBuf::from)
        .find(|candidate| is_file(candidate))
        .unwrap_or_else(|| PathBuf::from("/usr/bin/true"))
}

/// Runs the probe with `bwrap`, for at most [`PROBE_TIME_LIMIT`]; the reason on failure.
pub(crate) fn run_probe(bwrap: &Path, system: &[SystemEntry]) -> Result<(), String> {
    let mut command = std::process::Command::new(bwrap);
    command
        .env_clear()
        .args(probe_args(system, &probe_program(Path::is_file)));
    let output = output_within(&mut command, PROBE_TIME_LIMIT)
        .map_err(|error| format!("{} could not be run: {error}", bwrap.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "{} could not create a sandbox ({}): {}. On Ubuntu 24.04 unprivileged user namespaces \
         are restricted by AppArmor unless bwrap has a profile that allows them",
        bwrap.display(),
        output.status,
        stderr.trim()
    ))
}

/// [`super::available`] with the lookup and the probe replaceable (tests).
pub(crate) fn available_with(
    locate: impl Fn() -> Option<PathBuf>,
    probe: impl Fn(&Path) -> Result<(), String>,
) -> Result<(), Unavailable> {
    let Some(bwrap) = locate() else {
        return Err(missing());
    };
    probe(&bwrap).map_err(Unavailable::new)
}

#[cfg(target_os = "linux")]
pub(crate) fn available() -> Result<(), Unavailable> {
    let system = system_entries();
    available_with(imperium_sandbox::bubblewrap_program, |bwrap| {
        run_probe(bwrap, &system)
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn launch(
    profile: &Profile,
    program: &Path,
    args: &[OsString],
) -> Result<Launch, Unavailable> {
    let bwrap = imperium_sandbox::bubblewrap_program().ok_or_else(missing)?;
    if profile.program().is_some() {
        return launch_without_processes(profile, bwrap, program, args);
    }
    Ok(Launch {
        program: bwrap,
        args: bwrap_args(profile, &system_entries(), program, args),
        env: Vec::new(),
        cwd: profile.root().to_path_buf(),
    })
}

/// `sh` opens the seccomp program on descriptor 9, which bubblewrap reads, and becomes
/// bubblewrap. `$1` is the program's path.
#[cfg(target_os = "linux")]
const WITH_FILTER: &str = r#"f=$1; shift; exec "$@" 9<"$f""#;

/// The lookup launch: the CAS sandbox plus a seccomp filter that refuses every new process.
/// Without the filter, or a sandbox that runs, nothing starts.
#[cfg(target_os = "linux")]
fn launch_without_processes(
    profile: &Profile,
    bwrap: PathBuf,
    program: &Path,
    args: &[OsString],
) -> Result<Launch, Unavailable> {
    available()?;
    let filter = imperium_sandbox::no_process_filter()
        .ok_or_else(|| Unavailable::new("no seccomp filter is written for this architecture"))?;
    let path = profile.temp().join("lookup-filter.bpf");
    std::fs::create_dir_all(profile.temp())
        .and_then(|()| std::fs::write(&path, filter))
        .map_err(|error| {
            Unavailable::new(format!("the seccomp program cannot be written: {error}"))
        })?;
    let mut full: Vec<OsString> = vec![
        "-c".into(),
        WITH_FILTER.into(),
        "sh".into(),
        path.into(),
        bwrap.into(),
        "--seccomp".into(),
        "9".into(),
    ];
    full.extend(bwrap_args(profile, &system_entries(), program, args));
    Ok(Launch {
        program: "/bin/sh".into(),
        args: full,
        env: Vec::new(),
        cwd: profile.root().to_path_buf(),
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn available() -> Result<(), Unavailable> {
    Err(Unavailable::new("bubblewrap runs on Linux only"))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn launch(
    _profile: &Profile,
    _program: &Path,
    _args: &[OsString],
) -> Result<Launch, Unavailable> {
    Err(Unavailable::new("bubblewrap runs on Linux only"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    /// Whether `args` holds `sequence` as consecutive arguments.
    fn has(args: &[String], sequence: &[&str]) -> bool {
        args.windows(sequence.len()).any(|window| {
            window
                .iter()
                .map(String::as_str)
                .eq(sequence.iter().copied())
        })
    }

    fn sample() -> Vec<String> {
        let profile = Profile::new("/opt/imperium/runtimes/cas/abc", "/opt/imperium/tmp");
        let system = [
            SystemEntry::Bind("/usr".into()),
            SystemEntry::Link {
                path: "/lib".into(),
                target: "usr/lib".into(),
            },
        ];
        text(&bwrap_args(
            &profile,
            &system,
            Path::new("/opt/imperium/runtimes/cas/abc/bin/python"),
            &[os("-I"), os("-m"), os("imperium_cas")],
        ))
    }

    #[test]
    fn the_allowlist_has_no_home_and_no_etc() {
        let args = sample();
        assert!(
            args.iter()
                .all(|arg| !arg.starts_with("/home") && !arg.starts_with("/etc")),
            "{args:?}"
        );
    }

    #[test]
    fn everything_is_unshared_and_the_environment_cleared() {
        let args = sample();
        for flag in [
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "{flag} in {args:?}");
        }
        // The environment is set only after it is cleared, and holds only the minimal variables.
        let clear = args.iter().position(|arg| arg == "--clearenv").unwrap();
        let names: Vec<(&str, &str)> = args
            .windows(3)
            .filter(|w| w[0] == "--setenv")
            .map(|w| (w[1].as_str(), w[2].as_str()))
            .collect();
        assert!(args.iter().position(|arg| arg == "--setenv").unwrap() > clear);
        assert_eq!(
            names.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            ["PATH", "LANG", "TMPDIR"]
        );
        // (`join` writes a backslash on Windows, where only these builders are tested.)
        assert_eq!(
            names[0].1.replace('\\', "/"),
            "/opt/imperium/runtimes/cas/abc/bin"
        );
    }

    #[test]
    fn the_root_is_bound_read_only_at_its_own_path() {
        let args = sample();
        let root = "/opt/imperium/runtimes/cas/abc";
        assert!(has(&args, &["--ro-bind", root, root]), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "--bind"), "{args:?}");
    }

    #[test]
    fn system_folders_are_bound_or_linked_and_the_program_comes_last() {
        let args = sample();
        assert!(has(&args, &["--ro-bind", "/usr", "/usr"]));
        assert!(has(&args, &["--symlink", "usr/lib", "/lib"]));
        assert!(has(&args, &["--tmpfs", "/tmp"]));
        let dashes = args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(
            args[dashes + 1..],
            [
                "/opt/imperium/runtimes/cas/abc/bin/python",
                "-I",
                "-m",
                "imperium_cas"
            ]
        );
        assert!(has(&args, &["--chdir", "/"]));
    }

    #[test]
    fn the_probe_program_falls_back_to_bin_true() {
        assert_eq!(
            probe_program(|path| path == Path::new("/bin/true")),
            PathBuf::from("/bin/true")
        );
        assert_eq!(
            probe_program(|_| true),
            PathBuf::from("/usr/bin/true"),
            "the first present one wins"
        );
        let args = probe_args(&[], Path::new("/bin/true"));
        assert_eq!(args.last().unwrap(), "/bin/true");
    }

    #[test]
    fn a_missing_bwrap_is_unavailable_with_a_reason() {
        let error = available_with(|| None, |_| Ok(())).unwrap_err();
        assert!(error.reason.contains("bubblewrap was not found"), "{error}");
        for path in BWRAP_FIXED_PATHS {
            assert!(error.reason.contains(path), "{error}");
        }
    }

    #[test]
    fn a_failing_probe_is_unavailable_with_its_reason() {
        let error = available_with(
            || Some("/usr/bin/bwrap".into()),
            |_| Err("bwrap: setting up uid map: Permission denied".into()),
        )
        .unwrap_err();
        assert!(error.reason.contains("Permission denied"), "{error}");
        assert!(error.to_string().contains("unavailable"));
    }

    #[cfg(unix)]
    #[test]
    fn an_injected_failing_command_reports_why_unsharing_failed() {
        // `false` stands in for a `bwrap` that cannot unshare (an AppArmor restriction); macOS
        // has it only under /usr/bin.
        let error = run_probe(
            Path::new("/usr/bin/false"),
            &[SystemEntry::Bind("/usr".into())],
        )
        .unwrap_err();
        assert!(error.contains("could not create a sandbox"), "{error}");
        assert!(error.contains("AppArmor"), "{error}");
        let missing = run_probe(Path::new("/nonexistent/bwrap"), &[]).unwrap_err();
        assert!(missing.contains("could not be run"), "{missing}");
    }
}
