//! The macOS backend: Seatbelt (`sandbox-exec`) with an allow list.
//!
//! Unlike the `os` tier's profile, which allows by default, this one starts from
//! `(deny default)` and adds Apple's own rules for starting a program, the system's program
//! folders read-only, the run's `workspace/`, `home/` and `tmp/`, the read grants, and the few
//! system calls and services a POSIX tool chain needs. The run folder itself (the manifest and
//! the lock) is never opened, and neither is the home folder, so the login keychain's files stay
//! unreadable; the keychain's services are not on the list of services either.
//!
//! Seatbelt matches the path the kernel resolved, so every path goes into the profile in its
//! canonical form (`/private/var/folders/...`, not `/var/folders/...`). The environment and the
//! working folder keep the caller's spelling, which resolves to the same place.
//!
//! What runs is `/bin/dash` (with an empty environment) → `sandbox-exec` → `/usr/bin/env -i`
//! with the command's variables → the program. The shell is there to set `RLIMIT_FSIZE`, so one
//! file cannot pass the disk cap and the write fails with `EFBIG`, not a signal. It is `dash`
//! rather than `sh` because `ulimit -f` counts 512-byte blocks there, whichever shell the user
//! chose as `sh`. The variables are set by the last step, inside the sandbox, so none of them can
//! change how the first two run.
//!
//! The three run folders are plain folders here, not the mount points bubblewrap makes, and every
//! command of a run uses the same ones. So no command may remove, rename or replace them, and one
//! that is not its own plain folder in the run folder any more is refused before it is opened: a
//! link left in its place would otherwise open what it leads to for the next command.
//!
//! Limits: macOS has no process or IPC namespace, so a command shares the host's (it cannot
//! signal or inspect a process outside its sandbox), and it has no private `/tmp`: writing there
//! fails and `TMPDIR` names the run's own folder.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{
    Backend, PROBE_TIME_LIMIT, Probe, ProbeReason, Run, RunRoot, SandboxError, SandboxSpec,
    output_within,
    paths::{canonical, key, within},
    system_program_folders,
};

/// Protected by System Integrity Protection, so no project can put another in its place.
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const SHELL: &str = "/bin/dash";
const ENV: &str = "/usr/bin/env";

/// The shell's script. Arguments: the file-size limit in 512-byte blocks (`0`: none), then
/// `sandbox-exec` and its arguments. A limit that cannot be set refuses the start; nothing runs
/// uncapped. `SIGXFSZ` (25) is ignored, which the sandboxed programs inherit, so a write past the
/// limit fails with `EFBIG`.
const WRAPPER: &str = r#"if [ "$1" != 0 ]; then ulimit -f "$1" || exit 125; fi
trap '' 25
shift
exec "$@""#;

/// The probe's script: the marker in the run folder must be out of sight (1 when it is not), and
/// the workspace writable (2 when it is not), so neither a program that confines nothing nor a
/// profile that opens nothing passes.
const PROBE: &str = r#"test ! -e "$1" || exit 1
echo ok > "$2" || exit 2"#;

/// Places outside the program folders that programs read to start: which shell `sh` is, the time
/// zone, the developer folder Apple's `git` and `python3` look up, and the loader's caches.
const SYSTEM_READS: [&str; 4] = [
    "/private/var/select",
    "/private/var/db/timezone",
    "/private/var/db/xcode_select_link",
    "/private/var/db/dyld",
];

/// Links programs follow, and the devices' folder: they may be looked up, no more. What a link
/// leads to is judged by its own path.
const LOOKED_UP: [&str; 7] = [
    "/etc",
    "/tmp",
    "/var",
    "/dev",
    "/dev/stdin",
    "/dev/stdout",
    "/dev/stderr",
];

/// Devices with no state of the host's.
const DEVICES: [&str; 4] = ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];

/// Closed whatever else is open: the system keychain, and the data volume's second name, through
/// which every user file could be spelled as a path under `/System`.
const NEVER_OPENED: [&str; 2] = ["/Library/Keychains", "/System/Volumes/Data"];

/// Grants refused when they are, hold or lie under one of these: the places above, the devices,
/// and the folder of the system services' sockets.
const NEVER_GRANTED: [&str; 4] = [
    "/Library/Keychains",
    "/System/Volumes/Data",
    "/dev",
    "/private/var/run",
];

/// The Mach services a command may look up, each with its reason. Anything added needs one too.
/// Never here: `com.apple.SecurityServer` and `com.apple.securityd` (the keychain), the
/// pasteboard, and LaunchServices or `launchd` (they start programs outside the sandbox).
const SERVICES: [&str; 1] = [
    // `getpwuid`: `id`, Python's `expanduser`, and git's fallback for an unset name.
    "com.apple.system.opendirectoryd.libinfo",
];

/// Further services with the network on: the resolver's configuration.
const NETWORK_SERVICES: [&str; 2] = [
    "com.apple.SystemConfiguration.DNSConfiguration",
    "com.apple.SystemConfiguration.configd",
];

/// The kernel values a command may read by name: the machine's shape and the system's version.
/// `kern.proc*` is left out, which holds the host's process list and, in `kern.procargs2`, every
/// process's arguments and environment; [`profile`] denies it by name as well.
const SYSCTL_NAMES: [&str; 16] = [
    "kern.argmax",
    "kern.bootargs",
    "kern.clockrate",
    "kern.hostname",
    "kern.maxfiles",
    "kern.maxfilesperproc",
    "kern.maxproc",
    "kern.ngroups",
    "kern.osproductversion",
    "kern.osrelease",
    "kern.ostype",
    "kern.osvariant_status",
    "kern.osversion",
    "kern.secure_kernel",
    "kern.usrstack64",
    "kern.version",
];
const SYSCTL_PREFIXES: [&str; 4] = ["hw.", "machdep.cpu.", "sysctl.proc_", "vm.loadavg"];

/// The Seatbelt rule every profile of Imperium's holds, after each rule that allows a value: the
/// arguments and environments of other processes (`kern.procargs`, `kern.procargs2`) are not read.
/// These are distinct kernel nodes. Deny each name and its PID-qualified form explicitly,
/// retaining the broader prefix as well. The process list is a separate node.
pub const SEATBELT_PROCESS_ARGUMENTS: &str = "(deny sysctl-read \
    (sysctl-name \"kern.procargs\") (sysctl-name-prefix \"kern.procargs.\") \
    (sysctl-name \"kern.procargs2\") (sysctl-name-prefix \"kern.procargs2.\") \
    (sysctl-name-prefix \"kern.procargs\"))";

/// The rule for the profiles that deny by default: nor is the process list (`kern.proc.all`,
/// `kern.proc.pid` and the like). The profile of ordinary commands leaves it out, since `ps`,
/// `pgrep` and build tools read that list, which holds no arguments or environments.
pub const SEATBELT_PROCESS_LIST: &str = "(deny sysctl-read (sysctl-name-prefix \"kern.proc.\"))";

/// The Seatbelt backend.
#[derive(Clone, Debug)]
pub struct Seatbelt {
    sandbox_exec: PathBuf,
    /// Where the probe makes its scratch run.
    root: RunRoot,
}

/// What a profile opens, every path canonical.
struct Opened {
    writable: Vec<PathBuf>,
    readable: Vec<PathBuf>,
    /// Paths whose parent folders may be looked up (their metadata only).
    reached: Vec<PathBuf>,
    network: bool,
}

/// A path as a Seatbelt string literal. One that is not UTF-8 or holds a control character
/// cannot be written so that it surely names the same file, so it is refused.
fn quoted(path: &Path) -> Result<String, SandboxError> {
    let text = path
        .to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .ok_or_else(|| {
            SandboxError::Invalid(format!(
                "{} cannot be written in a Seatbelt profile",
                path.display()
            ))
        })?;
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// `(<filter> "<path>")` for each path.
fn filters<P: AsRef<Path>>(filter: &str, paths: &[P]) -> Result<String, SandboxError> {
    paths
        .iter()
        .map(|path| Ok(format!(" ({filter} {})", quoted(path.as_ref())?)))
        .collect()
}

/// `(<filter> "<name>")` for each of this file's own names.
fn names(filter: &str, names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!(" ({filter} \"{name}\")"))
        .collect()
}

/// The folders above `paths`, each once, `/` included.
fn ancestors(paths: &[PathBuf]) -> Vec<&Path> {
    let mut out: Vec<&Path> = paths
        .iter()
        .flat_map(|path| path.ancestors().skip(1))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The profile. Seatbelt takes the last rule that matches, so what is never opened comes last.
/// `subpath` matches the folder itself too, so the rule before that one keeps the writable folders
/// where they are: what is in them may be removed and renamed, they may not.
fn profile(opened: &Opened) -> Result<String, SandboxError> {
    let readable = filters("subpath", &opened.readable)?;
    let writable = filters("subpath", &opened.writable)?;
    let devices = names("literal", &DEVICES);
    let mut rules = vec![
        "(version 1)".to_owned(),
        "(deny default)".to_owned(),
        // Apple's rules for starting a program (the loader and its shared cache).
        "(import \"dyld-support.sb\")".to_owned(),
        "(allow process-fork)".to_owned(),
        format!("(allow process-exec* file-map-executable{readable}{writable})"),
        format!(
            "(allow file-read*{readable}{writable}{}{devices} (subpath \"/dev/fd\"))",
            names("subpath", &SYSTEM_READS)
        ),
        // Programs `stat` every folder above a path they open (`realpath`, the working folder).
        format!(
            "(allow file-read-metadata{}{})",
            filters("literal", &ancestors(&opened.reached))?,
            names("literal", &LOOKED_UP)
        ),
        format!("(allow file-write* file-link{writable})"),
        "(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (subpath \"/dev/fd\"))"
            .to_owned(),
        // Its own processes only: no host process is signalled or read.
        "(allow signal (target same-sandbox))".to_owned(),
        "(allow process-info* (target same-sandbox))".to_owned(),
        format!(
            "(allow sysctl-read{}{})",
            names("sysctl-name", &SYSCTL_NAMES),
            names("sysctl-name-prefix", &SYSCTL_PREFIXES)
        ),
        // By name too, after every rule that allows a value: the imported rules are the system's and
        // differ between versions.
        SEATBELT_PROCESS_ARGUMENTS.to_owned(),
        SEATBELT_PROCESS_LIST.to_owned(),
        format!("(allow mach-lookup{})", names("global-name", &SERVICES)),
    ];
    if opened.network {
        // Addresses only: a socket file (the daemon's, an agent's) stays closed, except the
        // resolver's.
        rules.extend([
            "(allow system-socket)".to_owned(),
            "(allow network* (local ip) (remote ip))".to_owned(),
            "(allow network-outbound (literal \"/private/var/run/mDNSResponder\"))".to_owned(),
            "(allow file-read* (literal \"/private/var/run/resolv.conf\"))".to_owned(),
            format!(
                "(allow mach-lookup{})",
                names("global-name", &NETWORK_SERVICES)
            ),
        ]);
    } else {
        rules.push("(deny network*)".to_owned());
    }
    rules.push(format!(
        "(deny file-write-unlink file-write-create{})",
        filters("literal", &opened.writable)?
    ));
    rules.push(format!(
        "(deny file-read* file-write* file-link file-map-executable process-exec*{})",
        names("subpath", &NEVER_OPENED)
    ));
    Ok(rules.join("\n"))
}

/// The canonical form of a path in the spec, which must be absolute and exist.
fn resolved(path: &Path) -> Result<PathBuf, SandboxError> {
    if !path.is_absolute() {
        return Err(SandboxError::Invalid(format!(
            "{} is not an absolute path",
            path.display()
        )));
    }
    canonical(path).map_err(|error| SandboxError::io(format!("reading {}", path.display()), error))
}

/// The canonical form of one of the run's folders, refused unless it is a real folder directly in
/// `folder` (the run folder's canonical form) under its own name. An earlier command of the run
/// could write there, so a link in its place, or a path that leads elsewhere, is never opened.
fn run_folder(path: &Path, folder: &Path) -> Result<PathBuf, SandboxError> {
    let found = resolved(path)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|error| SandboxError::io(format!("reading {}", path.display()), error))?;
    let expected = path.file_name().map(|name| folder.join(name));
    if !meta.is_dir() || expected.as_ref() != Some(&found) {
        return Err(SandboxError::Invalid(format!(
            "{} is not the run's own folder (it was replaced, or lies outside the run folder)",
            path.display()
        )));
    }
    Ok(found)
}

/// The canonical form of a read grant, refused when it touches the run folder or a place that is
/// never granted, or when it is not a file or a folder (a socket, a pipe, a device).
fn checked_grant(grant: &Path, folder: &Path) -> Result<PathBuf, SandboxError> {
    let path = resolved(grant)?;
    let refuse = |reason: String| SandboxError::GrantRefused {
        path: grant.to_path_buf(),
        reason,
    };
    let here = key(&path);
    let touches = |place: &Path| {
        let place = key(place);
        within(&here, &place) || within(&place, &here)
    };
    if touches(folder) {
        return Err(refuse("it is, holds or lies in a run folder".to_owned()));
    }
    if let Some(place) = NEVER_GRANTED.iter().find(|place| touches(Path::new(place))) {
        return Err(refuse(format!(
            "it is, holds or lies under {place}, which the sandbox never opens"
        )));
    }
    let meta = fs::metadata(&path)
        .map_err(|error| SandboxError::io(format!("reading {}", path.display()), error))?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(refuse("only files and folders are granted".to_owned()));
    }
    Ok(path)
}

/// What `spec` opens, checked.
fn opened(spec: &SandboxSpec) -> Result<Opened, SandboxError> {
    let run = &spec.run;
    let folder = resolved(&run.folder)?;
    let workspace = run_folder(&run.workspace, &folder)?;
    let cwd = resolved(&spec.cwd)?;
    if !within(&key(&cwd), &key(&workspace)) {
        return Err(SandboxError::Invalid(format!(
            "the working folder {} is not inside the run's workspace",
            spec.cwd.display()
        )));
    }
    let writable = vec![
        workspace,
        run_folder(&run.home, &folder)?,
        run_folder(&run.tmp, &folder)?,
    ];
    let grants = spec
        .read_grants
        .iter()
        .map(|grant| checked_grant(grant, &folder))
        .collect::<Result<Vec<_>, _>>()?;
    let mut readable: Vec<PathBuf> = system_program_folders()
        .iter()
        .filter_map(|path| canonical(path).ok())
        .collect();
    readable.extend(grants);
    let mut reached: Vec<PathBuf> = SYSTEM_READS.iter().map(PathBuf::from).collect();
    reached.extend(readable.iter().chain(&writable).cloned());
    // The caller's spelling too: a program follows it to the canonical path.
    reached.extend([&run.workspace, &run.home, &run.tmp].map(PathBuf::clone));
    reached.extend(spec.read_grants.iter().cloned());
    Ok(Opened {
        writable,
        readable,
        reached,
        network: spec.network,
    })
}

/// The arguments `env` takes: `-i`, the variables, the program and its arguments.
fn env_arguments(spec: &SandboxSpec) -> Result<Vec<OsString>, SandboxError> {
    // `env` reads every leading word with a `=` in it as a variable, and has no way to end them.
    if spec.program.to_string_lossy().contains('=') {
        return Err(SandboxError::Invalid(format!(
            "the program {} has a = in its name, which cannot be started in the sandbox",
            spec.program.to_string_lossy()
        )));
    }
    let mut out: Vec<OsString> = vec!["-i".into()];
    out.extend(spec.env.iter().map(|(name, value)| {
        let mut pair = name.clone();
        pair.push("=");
        pair.push(value);
        pair
    }));
    out.push(spec.program.clone());
    out.extend(spec.args.iter().cloned());
    Ok(out)
}

impl Seatbelt {
    /// The system's `sandbox-exec`; the probe makes its scratch run in `root`.
    #[must_use]
    pub fn discover(root: RunRoot) -> Self {
        Self::with_program(root, PathBuf::from(SANDBOX_EXEC))
    }

    /// As [`Seatbelt::discover`] with another program: a test seam for "`sandbox-exec` is not
    /// there" and for one that confines nothing.
    #[must_use]
    pub fn with_program(root: RunRoot, sandbox_exec: PathBuf) -> Self {
        Self { sandbox_exec, root }
    }

    /// The `sandbox-exec` program in use.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.sandbox_exec
    }

    /// Runs the probe's command in a scratch run; why it failed, if it did.
    fn try_out(&self) -> Result<(), ProbeReason> {
        let other = |what: &str, error: &dyn std::fmt::Display| {
            ProbeReason::Other(format!("{what}: {error}"))
        };
        let run = Run::create(&self.root)
            .map_err(|error| other("cannot make a scratch run for the probe", &error))?;
        let paths = run.paths();
        let marker = paths.folder.join("probe-marker");
        fs::write(&marker, b"")
            .map_err(|error| other("cannot write the probe's marker", &error))?;
        let mut spec = SandboxSpec::new(
            paths.clone(),
            "/bin/sh".into(),
            vec![
                "-c".into(),
                PROBE.into(),
                "sh".into(),
                marker.into_os_string(),
                paths.workspace.join("probe-write").into_os_string(),
            ],
        );
        spec.disk_cap_bytes = 1 << 20;
        let mut command = self.command(&spec).map_err(|error| match error {
            SandboxError::Unavailable(reason) => reason,
            error => ProbeReason::Other(error.to_string()),
        })?;
        // A probe that hangs has failed, as on Linux.
        let output = output_within(&mut command, PROBE_TIME_LIMIT)
            .map_err(|error| other("cannot start it", &error))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr.lines().map(str::trim).find(|line| !line.is_empty());
        Err(match (output.status.code(), line) {
            // `test` failed and said nothing: the marker was visible, so nothing was confined.
            (Some(1), None) => ProbeReason::Other(
                "sandbox-exec did not confine the probe: it saw the run folder".to_owned(),
            ),
            (_, Some(line)) => ProbeReason::ProfileRefused(line.to_owned()),
            (_, None) => ProbeReason::ProfileRefused(output.status.to_string()),
        })
    }
}

impl Backend for Seatbelt {
    fn name(&self) -> &'static str {
        "seatbelt"
    }

    fn probe(&self) -> Probe {
        if !cfg!(target_os = "macos") {
            return Probe::Unavailable(ProbeReason::Other(
                "Seatbelt runs on macOS only".to_owned(),
            ));
        }
        match self.try_out() {
            Ok(()) => Probe::Available {
                backend: self.name().to_owned(),
                version: None,
            },
            Err(reason) => Probe::Unavailable(reason),
        }
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError> {
        if !self.sandbox_exec.is_file() {
            return Err(SandboxError::Unavailable(ProbeReason::SandboxExecMissing));
        }
        let profile = profile(&opened(spec)?)?;
        let arguments = env_arguments(spec)?;
        let mut command = Command::new(SHELL);
        command
            .env_clear()
            .current_dir(&spec.cwd)
            .args(["-c", WRAPPER, "sh"])
            .arg(spec.disk_cap_bytes.div_ceil(512).to_string())
            .arg(&self.sandbox_exec)
            .args(["-p", &profile, "--", ENV])
            .args(arguments);
        imperium_ipc::close_inherited_on_exec(&mut command);
        Ok(command)
    }
}

// The builders are plain functions, so these run on Linux too; what the profile really confines
// is the escape suite's (`tests/escape.rs`), on macOS.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Fixture {
        _base: tempfile::TempDir,
        base: PathBuf,
        run: Run,
    }

    fn fixture() -> Fixture {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().canonicalize().unwrap();
        Fixture {
            run: Run::create(&RunRoot::new(path.join("runs"))).unwrap(),
            base: path,
            _base: base,
        }
    }

    impl Fixture {
        fn spec(&self) -> SandboxSpec {
            let mut spec = SandboxSpec::new(
                self.run.paths().clone(),
                "sh".into(),
                vec!["-c".into(), "true".into()],
            );
            spec.env = vec![
                ("PATH".into(), "/usr/bin".into()),
                ("ODD".into(), "a b=c".into()),
            ];
            spec
        }

        /// A backend whose program exists on every Unix; nothing here starts it.
        fn backend(&self) -> Seatbelt {
            Seatbelt::with_program(
                RunRoot::new(self.base.join("runs")),
                PathBuf::from("/bin/sh"),
            )
        }
    }

    fn text(spec: &SandboxSpec) -> String {
        profile(&opened(spec).unwrap()).unwrap()
    }

    /// The rules of `text` that name `path` whole.
    fn rules<'a>(text: &'a str, path: &Path) -> Vec<&'a str> {
        let named = format!("\"{}\"", path.display());
        text.lines().filter(|rule| rule.contains(&named)).collect()
    }

    #[test]
    fn the_profile_denies_by_default_and_never_opens_the_run_folder() {
        let fixture = fixture();
        let text = text(&fixture.spec());
        assert!(text.starts_with("(version 1)\n(deny default)\n"));
        assert!(!text.contains("(allow default)"));
        assert!(text.contains("\n(deny network*)\n"));
        assert!(!text.contains("(allow network") && !text.contains("system-socket"));
        // The run folder may be looked up, nothing more.
        let folder = rules(&text, &fixture.run.paths().folder);
        assert_eq!(folder.len(), 1, "{text}");
        assert!(folder[0].starts_with("(allow file-read-metadata "));
        // What is never opened is the last word.
        let last = text.lines().last().unwrap();
        assert!(last.starts_with("(deny file-read* file-write* "), "{last}");
        for place in NEVER_OPENED {
            assert!(last.contains(place), "{last}");
        }
    }

    #[test]
    fn only_the_runs_three_folders_are_writable() {
        let fixture = fixture();
        let text = text(&fixture.spec());
        let writes: Vec<&str> = text
            .lines()
            .filter(|rule| rule.starts_with("(allow file-write*"))
            .collect();
        let paths = fixture.run.paths();
        assert_eq!(writes.len(), 2, "{text}");
        assert_eq!(writes[0].matches("(subpath ").count(), 3);
        for folder in [&paths.workspace, &paths.home, &paths.tmp] {
            assert!(!rules(writes[0], folder).is_empty(), "{folder:?}");
        }
        assert!(writes[1].contains("/dev/null"));
    }

    #[test]
    fn the_runs_folders_cannot_be_removed_or_replaced() {
        let fixture = fixture();
        let text = text(&fixture.spec());
        let paths = fixture.run.paths();
        let lines: Vec<&str> = text.lines().collect();
        let at = |start: &str| {
            lines
                .iter()
                .rposition(|rule| rule.starts_with(start))
                .unwrap_or_else(|| panic!("no {start}: {text}"))
        };
        let kept = at("(deny file-write-unlink file-write-create ");
        // The last rule that matches wins, so it stands after every rule that allows a write.
        assert!(kept > at("(allow file-write*"), "{text}");
        for folder in [&paths.workspace, &paths.home, &paths.tmp] {
            let literal = format!("(literal \"{}\")", folder.display());
            assert!(lines[kept].contains(&literal), "{}", lines[kept]);
        }
    }

    /// Whatever put it there, a link in a run folder's place is never opened.
    #[test]
    fn a_run_folder_replaced_by_a_link_or_lying_elsewhere_is_refused() {
        type Pick = fn(&mut crate::RunPaths) -> &mut PathBuf;
        let picks: [Pick; 3] = [
            |paths| &mut paths.workspace,
            |paths| &mut paths.home,
            |paths| &mut paths.tmp,
        ];
        for pick in picks {
            let fixture = fixture();
            let host = fixture.base.join("host");
            fs::create_dir(&host).unwrap();

            // Named as somewhere else.
            let mut elsewhere = fixture.spec();
            pick(&mut elsewhere.run).clone_from(&host);
            elsewhere.cwd.clone_from(&elsewhere.run.workspace);
            assert!(matches!(opened(&elsewhere), Err(SandboxError::Invalid(_))));

            let mut spec = fixture.spec();
            assert!(opened(&spec).is_ok());
            let place = pick(&mut spec.run).clone();
            fs::remove_dir(&place).unwrap();
            // To a host folder, to the whole disk, and to another folder of the same run.
            for target in [
                host.as_path(),
                Path::new("/"),
                fixture.run.paths().folder.as_path(),
            ] {
                std::os::unix::fs::symlink(target, &place).unwrap();
                assert!(
                    matches!(opened(&spec), Err(SandboxError::Invalid(_))),
                    "{place:?} -> {target:?}"
                );
                assert!(fixture.backend().command(&spec).is_err());
                fs::remove_file(&place).unwrap();
            }
        }
    }

    #[test]
    fn the_keychain_and_the_process_list_are_not_on_the_lists() {
        let text = text(&fixture().spec());
        for closed in [
            "SecurityServer",
            "securityd",
            "pasteboard",
            "launchservices",
        ] {
            assert!(!text.contains(closed), "{closed}");
        }
        let processes: Vec<&str> = text
            .lines()
            .filter(|rule| rule.contains("kern.proc"))
            .collect();
        let denied = SEATBELT_PROCESS_ARGUMENTS;
        for node in ["kern.procargs", "kern.procargs2"] {
            assert!(denied.contains(&format!("(sysctl-name \"{node}\")")));
            assert!(denied.contains(&format!("(sysctl-name-prefix \"{node}.\")")));
        }
        assert_eq!(processes, [denied, SEATBELT_PROCESS_LIST], "{text}");
        // The last rule that matches decides.
        assert!(
            text.rfind("(allow sysctl-read") < text.find(denied),
            "{text}"
        );
        assert!(text.find("(import ") < text.find(denied), "{text}");
        assert!(!text.contains("(allow sysctl-read)"), "{text}");
        assert!(text.contains("(allow process-info* (target same-sandbox))"));
        assert!(text.contains("(allow signal (target same-sandbox))"));
    }

    #[test]
    fn the_network_opens_addresses_and_no_socket_file_but_the_resolvers() {
        let fixture = fixture();
        let mut spec = fixture.spec();
        spec.network = true;
        let text = text(&spec);
        assert!(!text.contains("(deny network*)"));
        let network: Vec<&str> = text
            .lines()
            .filter(|rule| rule.starts_with("(allow network"))
            .collect();
        assert_eq!(
            network,
            [
                "(allow network* (local ip) (remote ip))",
                "(allow network-outbound (literal \"/private/var/run/mDNSResponder\"))",
            ]
        );
    }

    #[test]
    fn a_grant_is_readable_and_never_writable() {
        let fixture = fixture();
        let tool = fixture.base.join("tool");
        fs::create_dir(&tool).unwrap();
        let mut spec = fixture.spec();
        spec.read_grants = vec![tool.clone()];
        let text = text(&spec);
        let named = rules(&text, &tool);
        assert_eq!(named.len(), 2, "{text}");
        assert!(named.iter().all(|rule| !rule.contains("file-write")));
    }

    #[test]
    fn a_grant_that_touches_a_run_or_a_live_place_is_refused() {
        let fixture = fixture();
        let paths = fixture.run.paths();
        // A file system the test does not control may lack the later ones.
        let refused = [
            fixture.base.clone(),
            paths.folder.clone(),
            paths.workspace.clone(),
            PathBuf::from("/"),
            PathBuf::from("/dev"),
            PathBuf::from("/dev/null"),
        ];
        for grant in refused {
            let mut spec = fixture.spec();
            spec.read_grants = vec![grant.clone()];
            assert!(
                matches!(opened(&spec), Err(SandboxError::GrantRefused { .. })),
                "{grant:?}"
            );
        }
        let mut spec = fixture.spec();
        spec.read_grants = vec![fixture.base.join("missing")];
        assert!(opened(&spec).is_err());
    }

    #[test]
    fn a_linked_spelling_goes_into_the_profile_in_its_canonical_form() {
        let fixture = fixture();
        let link = fixture.base.join("link");
        std::os::unix::fs::symlink(fixture.base.join("runs"), &link).unwrap();
        let folder = link.join(fixture.run.id());
        let mut spec = fixture.spec();
        spec.run.workspace = folder.join("workspace");
        spec.run.home = folder.join("home");
        spec.run.tmp = folder.join("tmp");
        spec.run.folder = folder;
        spec.cwd = spec.run.workspace.clone();
        let text = text(&spec);
        assert!(rules(&text, &spec.run.workspace).is_empty(), "{text}");
        assert!(!rules(&text, &fixture.run.paths().workspace).is_empty());
        // The link itself may be followed.
        let link = rules(&text, &link);
        assert_eq!(link.len(), 1, "{text}");
        assert!(link[0].starts_with("(allow file-read-metadata "));
    }

    #[test]
    fn a_working_folder_outside_the_workspace_or_a_relative_path_is_refused() {
        let fixture = fixture();
        let mut outside = fixture.spec();
        outside.cwd = fixture.run.paths().home.clone();
        assert!(opened(&outside).is_err());
        let mut relative = fixture.spec();
        relative.run.home = PathBuf::from("home");
        assert!(opened(&relative).is_err());
    }

    #[test]
    fn paths_are_quoted_or_refused() {
        assert_eq!(quoted(Path::new("/a\"b\\c")).unwrap(), r#""/a\"b\\c""#);
        assert!(quoted(Path::new("/a\nb")).is_err());
        use std::os::unix::ffi::OsStrExt as _;
        assert!(quoted(Path::new(std::ffi::OsStr::from_bytes(b"/a\xff"))).is_err());
    }

    #[test]
    fn the_command_is_the_wrapper_with_an_empty_environment() {
        let fixture = fixture();
        let mut spec = fixture.spec();
        spec.disk_cap_bytes = 1025;
        let command = fixture.backend().command(&spec).unwrap();
        assert_eq!(command.get_program(), SHELL);
        assert_eq!(command.get_envs().count(), 0);
        assert_eq!(command.get_current_dir(), Some(spec.cwd.as_path()));
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[..6], ["-c", WRAPPER, "sh", "3", "/bin/sh", "-p"]);
        assert_eq!(
            args[7..],
            [
                "--",
                ENV,
                "-i",
                "PATH=/usr/bin",
                "ODD=a b=c",
                "sh",
                "-c",
                "true"
            ]
        );
        spec.program = "a=b".into();
        assert!(fixture.backend().command(&spec).is_err());
    }

    #[test]
    fn a_missing_sandbox_exec_is_unavailable_with_its_reason() {
        let fixture = fixture();
        let none = Seatbelt::with_program(
            RunRoot::new(fixture.base.join("runs")),
            fixture.base.join("sandbox-exec"),
        );
        assert!(matches!(
            none.command(&fixture.spec()),
            Err(SandboxError::Unavailable(ProbeReason::SandboxExecMissing))
        ));
        assert!(!none.probe().is_available());
        if cfg!(target_os = "macos") {
            assert_eq!(
                none.probe(),
                Probe::Unavailable(ProbeReason::SandboxExecMissing)
            );
        }
    }

    /// A "sandbox-exec" that runs its command on the host as it is.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_pass_through_sandbox_exec_fails_the_probe() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = fixture();
        let fake = fixture.base.join("sandbox-exec");
        fs::write(&fake, "#!/bin/sh\nshift 3\nexec \"$@\"\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let backend = Seatbelt::with_program(RunRoot::new(fixture.base.join("runs")), fake);
        match backend.probe() {
            Probe::Unavailable(ProbeReason::Other(reason)) => {
                assert!(reason.contains("did not confine"), "{reason}");
            }
            other => panic!("a pass-through program was taken for sandbox-exec: {other:?}"),
        }
    }
}
