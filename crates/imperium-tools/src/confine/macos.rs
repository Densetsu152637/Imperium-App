//! The macOS profile: `/usr/bin/env -i <minimal variables> /usr/bin/sandbox-exec -p <profile>
//! -- <program> ...`, both by absolute path. `env -i` starts the program from an empty
//! environment whatever the launcher had. The Seatbelt profile denies everything and allows only
//! the environment root (read and execute), the system's own libraries and the rules Apple's
//! `dyld-support.sb` gives the loader to start a program, metadata of the folders
//! above those roots, a private temporary folder, and the process calls the sandbox's own
//! processes need. Seatbelt is inherited by every child, and `process-exec` outside the root is
//! denied, so a child cannot start `/usr/bin/env` or a shell either. The builders are plain
//! functions, tested on every OS.

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::{Launch, Profile, Unavailable};

const ENV: &str = "/usr/bin/env";
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
/// The system profile with the rules a program needs to start (macOS 13 and later).
const DYLD_SUPPORT: &str = "(import \"dyld-support.sb\")";

/// A Seatbelt string literal.
fn quoted(path: &Path) -> String {
    let text = path.display().to_string();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The folders above `paths` (each as its own entry, `/` included), shallowest first.
fn ancestors(paths: &[&Path]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in paths {
        for ancestor in path.ancestors().skip(1) {
            if !out.iter().any(|known| known == ancestor) {
                out.push(ancestor.to_path_buf());
            }
        }
    }
    out.sort_by_key(|path| path.components().count());
    out
}

/// The deny-default profile for `profile`.
pub(crate) fn seatbelt_profile(profile: &Profile) -> String {
    let root = quoted(profile.root());
    let temp = quoted(profile.temp());
    let mut text = String::from("(version 1)(deny default)(deny network*)");
    // Apple's own rules for starting a program: dyld finds its shared cache through the OS
    // cryptex (`libignition`), and without these a Mach-O dies with SIGABRT before `main`, even
    // with `/System` readable. Its rules cover the loader and its shared cache (the cryptexes).
    text.push_str(DYLD_SUPPORT);
    // The lookup profile runs and reads one program besides its packs folder.
    let binary = profile
        .program()
        .map(|p| format!("(literal {})", quoted(p)));
    let exec = binary
        .clone()
        .unwrap_or_else(|| format!("(subpath {root})"));
    let binary = binary.map(|rule| format!(" {rule}")).unwrap_or_default();
    text.push_str(&format!("(allow process-exec {exec})"));
    text.push_str(&format!(
        "(allow file-read* (subpath {root}) (subpath {temp}) (subpath \"/usr/lib\") \
         (subpath \"/System\") (subpath \"/private/var/db/dyld\") (literal \"/dev/null\") \
         (literal \"/dev/urandom\") (literal \"/dev/random\"){binary})"
    ));
    text.push_str(&format!(
        "(allow file-map-executable (subpath {root}) (subpath \"/usr/lib\") (subpath \"/System\"){binary})"
    ));
    // Python and Rust both `stat` every folder above a path they open (`realpath`, the working
    // folder, `current_exe`), so the ancestors' metadata is readable, one `literal` each.
    let mut roots = vec![profile.root(), profile.temp()];
    roots.extend(profile.program());
    for ancestor in ancestors(&roots) {
        text.push_str(&format!(
            "(allow file-read-metadata (literal {}))",
            quoted(&ancestor)
        ));
    }
    // The only place anything can be written: the private temporary folder (and the null device).
    text.push_str(&format!(
        "(allow file-write* (subpath {temp}) (literal \"/dev/null\"))"
    ));
    if profile.program().is_none() {
        text.push_str("(allow process-fork)");
    }
    // Every value but the process list and the arguments and environments of other processes.
    text.push_str("(allow sysctl-read)");
    text.push_str(imperium_sandbox::SEATBELT_PROCESS_ARGUMENTS);
    text.push_str(imperium_sandbox::SEATBELT_PROCESS_LIST);
    // So the front can kill a worker and read its resource usage, and nothing outside the sandbox.
    text.push_str("(allow signal (target same-sandbox))");
    text.push_str("(allow process-info* (target same-sandbox))");
    text
}

/// The arguments (after the `env` program) that run `program` in the sandbox.
pub(crate) fn env_args(profile: &Profile, program: &Path, args: &[OsString]) -> Vec<OsString> {
    let mut out: Vec<OsString> = vec!["-i".into()];
    for (name, value) in profile.env() {
        out.push(format!("{name}={value}").into());
    }
    out.push(format!("TMPDIR={}", profile.temp().display()).into());
    out.extend([
        SANDBOX_EXEC.into(),
        "-p".into(),
        seatbelt_profile(profile).into(),
        "--".into(),
        program.into(),
    ]);
    out.extend(args.iter().cloned());
    out
}

/// Runs a trivial program under `sandbox_exec`; the reason on failure.
pub(crate) fn run_probe(sandbox_exec: &Path) -> Result<(), String> {
    // The import too, so a system without it is unavailable rather than failing each launch.
    let profile = format!("(version 1)(allow default)(deny network*){DYLD_SUPPORT}");
    let mut command = std::process::Command::new(sandbox_exec);
    command
        .args(["-p", profile.as_str(), "/usr/bin/true"])
        .env_clear();
    let output = imperium_sandbox::output_within(&mut command, imperium_sandbox::PROBE_TIME_LIMIT)
        .map_err(|error| format!("{} could not be run: {error}", sandbox_exec.display()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{} could not apply a profile ({}): {}",
        sandbox_exec.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

#[cfg(target_os = "macos")]
pub(crate) fn available() -> Result<(), Unavailable> {
    for tool in [ENV, SANDBOX_EXEC] {
        if !Path::new(tool).is_file() {
            return Err(Unavailable::new(format!("{tool} was not found")));
        }
    }
    run_probe(Path::new(SANDBOX_EXEC)).map_err(Unavailable::new)
}

#[cfg(target_os = "macos")]
pub(crate) fn launch(
    profile: &Profile,
    program: &Path,
    args: &[OsString],
) -> Result<Launch, Unavailable> {
    for tool in [ENV, SANDBOX_EXEC] {
        if !Path::new(tool).is_file() {
            return Err(Unavailable::new(format!("{tool} was not found")));
        }
    }
    if profile.program().is_some() {
        available()?;
        std::fs::create_dir_all(profile.temp()).map_err(|error| {
            Unavailable::new(format!("the temporary folder cannot be made: {error}"))
        })?;
    }
    Ok(Launch {
        program: ENV.into(),
        args: env_args(profile, program, args),
        env: Vec::new(),
        cwd: profile.root().to_path_buf(),
    })
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn available() -> Result<(), Unavailable> {
    Err(Unavailable::new("Seatbelt runs on macOS only"))
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn launch(
    _profile: &Profile,
    _program: &Path,
    _args: &[OsString],
) -> Result<Launch, Unavailable> {
    Err(Unavailable::new("Seatbelt runs on macOS only"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        Profile::new("/opt/imperium/runtimes/cas/abc", "/opt/imperium/tmp/cas")
    }

    #[test]
    fn the_profile_denies_by_default_and_denies_the_network() {
        let text = seatbelt_profile(&profile());
        assert!(text.starts_with("(version 1)(deny default)"));
        assert!(text.contains("(deny network*)"));
        assert!(text.contains("(import \"dyld-support.sb\")"));
        assert!(!text.contains("(allow default)"));
        assert!(!text.contains("/Users") && !text.contains("/home") && !text.contains("/etc"));
    }

    #[test]
    fn exec_and_read_are_limited_to_the_root_and_the_system() {
        let text = seatbelt_profile(&profile());
        assert!(text.contains("(allow process-exec (subpath \"/opt/imperium/runtimes/cas/abc\"))"));
        assert!(text.contains("(subpath \"/usr/lib\")"));
        assert!(text.contains("(subpath \"/System\")"));
        assert!(text.contains("(allow process-fork)"));
        assert!(text.contains(&format!(
            "(allow sysctl-read){}{}",
            imperium_sandbox::SEATBELT_PROCESS_ARGUMENTS,
            imperium_sandbox::SEATBELT_PROCESS_LIST
        )));
    }

    #[test]
    fn writes_go_to_the_private_temporary_folder_only() {
        let text = seatbelt_profile(&profile());
        let writes: Vec<&str> = text
            .split("(allow ")
            .filter(|rule| rule.starts_with("file-write*"))
            .collect();
        assert_eq!(writes.len(), 1, "{text}");
        assert!(writes[0].contains("/opt/imperium/tmp/cas"));
        assert!(!writes[0].contains("/opt/imperium/runtimes"));
    }

    #[test]
    fn ancestors_get_metadata_access_as_literals() {
        let text = seatbelt_profile(&profile());
        for ancestor in [
            "/",
            "/opt",
            "/opt/imperium",
            "/opt/imperium/runtimes",
            "/opt/imperium/runtimes/cas",
            "/opt/imperium/tmp",
        ] {
            assert!(
                text.contains(&format!(
                    "(allow file-read-metadata (literal \"{ancestor}\"))"
                )),
                "{ancestor} in {text}"
            );
        }
        assert_eq!(text.matches("literal \"/opt\"").count(), 1);
    }

    #[test]
    fn signals_and_process_info_stay_inside_the_sandbox() {
        let text = seatbelt_profile(&profile());
        assert!(text.contains("(allow signal (target same-sandbox))"));
        assert!(text.contains("(allow process-info* (target same-sandbox))"));
    }

    #[test]
    fn the_command_is_env_dash_i_then_sandbox_exec_by_absolute_path() {
        let args = env_args(
            &profile(),
            Path::new("/opt/imperium/runtimes/cas/abc/bin/python"),
            &[OsString::from("-I")],
        );
        let args: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-i");
        assert!(args[1].starts_with("PATH=/opt/imperium/runtimes/cas/abc"));
        assert_eq!(args[2], "LANG=C.UTF-8");
        assert_eq!(args[3], "TMPDIR=/opt/imperium/tmp/cas");
        assert_eq!(args[4], "/usr/bin/sandbox-exec");
        assert_eq!(args[5], "-p");
        assert_eq!(args[7], "--");
        assert_eq!(args[8], "/opt/imperium/runtimes/cas/abc/bin/python");
        assert_eq!(args[9], "-I");
        assert!(ENV.starts_with('/') && SANDBOX_EXEC.starts_with('/'));
    }

    #[test]
    fn quotes_in_paths_are_escaped() {
        assert_eq!(quoted(Path::new("/a\"b\\c")), "\"/a\\\"b\\\\c\"");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_sandbox_exec_reports_its_status() {
        let error = run_probe(Path::new("/usr/bin/false")).unwrap_err();
        assert!(error.contains("could not apply a profile"), "{error}");
    }
}
