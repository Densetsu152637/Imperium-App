//! The Linux backend: bubblewrap with an allow list.
//!
//! Unlike the `os` tier, which binds the whole filesystem read-only, this builder starts from an
//! empty root and adds the system's program folders read-only, a minimal `/dev` and `/proc`, the
//! run's `workspace/` and `home/` each at its own path, its `tmp/` at `/tmp`, and the read
//! grants. Nothing under `/home`, `/root`, `/run`, `/var` or any other `/tmp` entry exists in it,
//! and the run folder itself (the manifest and the lock) is never bound.
//!
//! bubblewrap is started through a short shell wrapper that the host's `/bin/sh` runs with an
//! empty environment, for three things bubblewrap cannot do itself and the standard library
//! cannot do without `unsafe`: set `RLIMIT_FSIZE` (so one file cannot pass the disk cap and the
//! write fails with `EFBIG`, not a signal), open the seccomp program on a descriptor bubblewrap
//! reads, and leave bubblewrap a child rather than the group leader (it cannot `setsid` as one).
//! Every descriptor above 2 the wrapper inherits is marked close-on-exec as it starts, so only
//! the standard streams and the seccomp program reach bubblewrap, and only the streams the
//! command. The memory and process caps come from the `imperium-limits` unit the caller starts
//! this command in, and the cgroup it joins is inherited by everything in the sandbox.
//!
//! bubblewrap is the root-owned program at a fixed path that every part of the workspace uses
//! ([`bubblewrap_program`]), never one found through `PATH`, so a folder a project puts on `PATH`
//! cannot supply it; [`BWRAP_ENV`] names it outright.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{
    BWRAP_FIXED_PATHS, Backend, PROBE_TIME_LIMIT, Probe, ProbeReason, Run, RunRoot, SandboxError,
    SandboxSpec, bubblewrap_program, output_within, seccomp, system_program_folders,
};

/// The descriptor bubblewrap reads its seccomp program from.
const SECCOMP_FD: &str = "9";

/// Names the bubblewrap program outright (an absolute path), in place of the search; a path that
/// is not an absolute path to a file leaves the sandbox without one (`bubblewrap missing`).
pub const BWRAP_ENV: &str = "IMPERIUM_SANDBOX_BWRAP";

/// Grants the Linux backend refuses when they are, hold or lie under one of these: the kernel's
/// and the session's live interfaces (`/proc`, `/sys`, `/dev`), the runtime folders that hold
/// sockets to the user's services (`/run`, `/var/run`), and `/tmp`, which the sandbox replaces.
const NEVER_GRANTED: [&str; 6] = ["/proc", "/sys", "/dev", "/run", "/var/run", "/tmp"];

/// The shell wrapper's script. Arguments: the file-size limit in 512-byte blocks (`0`: none), the
/// seccomp program's path (`-`: none), then bubblewrap and its arguments. A limit that cannot be
/// set refuses the start; nothing runs uncapped. `SIGXFSZ` (25) is ignored, which the sandboxed
/// programs inherit, so a write past the limit fails with `EFBIG`.
const WRAPPER: &str = r#"if [ "$1" != 0 ]; then ulimit -f "$1" || exit 125; fi
trap '' 25
filter=$2
shift 2
if [ "$filter" = - ]; then "$@"; else "$@" 9<"$filter"; fi"#;

/// bubblewrap's version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BubblewrapVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl BubblewrapVersion {
    /// Reads `bubblewrap 0.6.1` (or `bwrap 0.9.0`).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let number = text.split_whitespace().last()?;
        let mut parts = number.split('.').map(|part| part.parse::<u32>().ok());
        Some(Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next().flatten().unwrap_or(0),
        })
    }

    /// Whether bubblewrap has `--disable-userns` (0.8 and later).
    #[must_use]
    pub fn has_disable_userns(self) -> bool {
        (self.major, self.minor) >= (0, 8)
    }
}

impl std::fmt::Display for BubblewrapVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The bubblewrap backend.
#[derive(Clone, Debug)]
pub struct Bubblewrap {
    program: Option<PathBuf>,
    version: Option<BubblewrapVersion>,
    system_folders: Vec<PathBuf>,
    /// Where the probe makes its scratch run.
    root: RunRoot,
    /// Why the program found is not used, when it is not (see [`untrusted_reason`]).
    refused: Option<String>,
}

fn find_program(name: &str, search: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Why `program` must not be run as bubblewrap: it lies inside one of `untrusted` (a folder a
/// sandboxed command or the project can write), or a user other than its owner can change it.
fn untrusted_reason(program: &Path, untrusted: &[&Path]) -> Option<String> {
    let resolved = fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    for place in untrusted {
        let place = fs::canonicalize(place).unwrap_or_else(|_| place.to_path_buf());
        if resolved.starts_with(&place) {
            return Some(format!(
                "{} lies inside {}, which a sandboxed command or the project can write",
                resolved.display(),
                place.display()
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(meta) = fs::metadata(&resolved)
            && meta.permissions().mode() & 0o022 != 0
        {
            return Some(format!(
                "{} is writable by its group or by others",
                resolved.display()
            ));
        }
    }
    None
}

impl Bubblewrap {
    /// Takes the program [`BWRAP_ENV`] names, else the one at a fixed path
    /// ([`bubblewrap_program`]).
    #[must_use]
    pub fn discover(root: RunRoot) -> Self {
        Self::discover_excluding(root, &[])
    }

    /// As [`Bubblewrap::discover`], refusing a program inside one of `untrusted` (the workspace
    /// and the current folder, say) as well as inside the run root, or one a user other than its
    /// owner can change. A refused program is never run; the probe says why.
    #[must_use]
    pub fn discover_excluding(root: RunRoot, untrusted: &[&Path]) -> Self {
        match std::env::var_os(BWRAP_ENV) {
            Some(named) => {
                let named = PathBuf::from(named);
                let program = (named.is_absolute() && named.is_file()).then_some(named);
                Self::with_program(root, program, untrusted)
            }
            None => Self::discover_in_excluding(root, None, untrusted),
        }
    }

    /// Looks for `bwrap` on `search` alone (a `PATH`-shaped list), or, when `None`, only at the
    /// fixed paths ([`bubblewrap_program`]). A test seam for "bubblewrap is not installed".
    #[must_use]
    pub fn discover_in(root: RunRoot, search: Option<&OsStr>) -> Self {
        Self::discover_in_excluding(root, search, &[])
    }

    /// [`Bubblewrap::discover_in`] with the refusals of [`Bubblewrap::discover_excluding`].
    #[must_use]
    pub fn discover_in_excluding(
        root: RunRoot,
        search: Option<&OsStr>,
        untrusted: &[&Path],
    ) -> Self {
        let program = match search {
            Some(search) => find_program("bwrap", search),
            None => bubblewrap_program(),
        };
        Self::with_program(root, program, untrusted)
    }

    fn with_program(root: RunRoot, program: Option<PathBuf>, untrusted: &[&Path]) -> Self {
        let mut places = vec![root.path()];
        places.extend_from_slice(untrusted);
        let refused = program
            .as_deref()
            .and_then(|program| untrusted_reason(program, &places));
        // A refused program is not even asked for its version.
        let version = if refused.is_none() {
            program.as_deref().and_then(read_version)
        } else {
            None
        };
        Self {
            program,
            version,
            system_folders: system_program_folders(),
            root,
            refused,
        }
    }

    fn refusal(&self) -> Option<ProbeReason> {
        self.refused
            .as_ref()
            .map(|reason| ProbeReason::Other(format!("bubblewrap refused: {reason}")))
    }

    #[must_use]
    pub fn version(&self) -> Option<BubblewrapVersion> {
        self.version
    }

    /// The bubblewrap program in use, if one was found.
    #[must_use]
    pub fn program(&self) -> Option<&Path> {
        self.program.as_deref()
    }

    /// Whether the program in use was named by [`BWRAP_ENV`] (or found on a test's search list)
    /// rather than at one of [`BWRAP_FIXED_PATHS`], or where one of them links to.
    #[must_use]
    pub fn program_is_from_path(&self) -> bool {
        self.program.as_deref().is_some_and(|program| {
            !BWRAP_FIXED_PATHS.iter().any(|fixed| {
                program == Path::new(fixed)
                    || fs::canonicalize(fixed).is_ok_and(|resolved| resolved == program)
            })
        })
    }

    /// The system program folders bound read-only (a test seam).
    #[must_use]
    pub fn with_system_folders(mut self, folders: Vec<PathBuf>) -> Self {
        self.system_folders = folders;
        self
    }

    /// The arguments `bwrap` takes for `spec` (everything before the program), without the
    /// seccomp option, which depends on a file the command writes.
    ///
    /// # Errors
    ///
    /// A spec bubblewrap cannot express: a relative path, a grant that is or holds the run folder,
    /// a run folder under `/tmp` (the run's own `tmp/` is mounted over `/tmp`, which would hide
    /// the workspace and home bound beneath it). A grant that is, holds or lies under `/proc`,
    /// `/sys`, `/dev`, `/run`, `/var/run` or `/tmp`, or that is a socket or another special file
    /// (a binding of it would let the command talk to whatever listens there).
    pub fn arguments(&self, spec: &SandboxSpec) -> Result<Vec<OsString>, SandboxError> {
        let run = &spec.run;
        for path in [&run.folder, &run.workspace, &run.home, &run.tmp, &spec.cwd] {
            if !path.is_absolute() {
                return Err(SandboxError::Invalid(format!(
                    "{} is not an absolute path",
                    path.display()
                )));
            }
        }
        if !spec.cwd.starts_with(&run.workspace) {
            return Err(SandboxError::Invalid(format!(
                "the working folder {} is not inside the run's workspace",
                spec.cwd.display()
            )));
        }
        if run.workspace.starts_with("/tmp") || run.home.starts_with("/tmp") {
            return Err(SandboxError::Invalid(format!(
                "the run folder {} is under /tmp, which the sandbox replaces with the run's own \
                 tmp folder; set the sandbox root to a folder on disk",
                run.folder.display()
            )));
        }
        for grant in &spec.read_grants {
            if !grant.is_absolute() {
                return Err(SandboxError::Invalid(format!(
                    "the read grant {} is not an absolute path",
                    grant.display()
                )));
            }
            if run.folder.starts_with(grant) || grant.starts_with(&run.folder) {
                return Err(SandboxError::GrantRefused {
                    path: grant.clone(),
                    reason: "it is or holds a run folder".to_owned(),
                });
            }
            refuse_live_grant(grant)?;
        }

        let mut args: Vec<OsString> = Vec::new();
        let mut push = |parts: &[&OsStr]| args.extend(parts.iter().map(|part| (*part).to_owned()));
        push(&["--unshare-all".as_ref()]);
        if spec.network {
            push(&["--share-net".as_ref()]);
        }
        push(&[
            "--die-with-parent".as_ref(),
            "--new-session".as_ref(),
            "--cap-drop".as_ref(),
            "ALL".as_ref(),
        ]);
        if self.disables_userns() {
            // `--unshare-all` only tries a user namespace; `--disable-userns` needs one made.
            push(&["--unshare-user".as_ref(), "--disable-userns".as_ref()]);
        }
        // The launcher's environment is already empty except for the secrets, which must not
        // be written on a command line; `--clearenv` would drop them.
        if spec.secret_env.0.is_empty() {
            push(&["--clearenv".as_ref()]);
        }
        for (name, value) in &spec.env {
            // The run's tmp/ is /tmp inside.
            let value: &OsStr = if ["TMPDIR", "TEMP", "TMP"]
                .iter()
                .any(|tmp| name.to_string_lossy().eq_ignore_ascii_case(tmp))
            {
                "/tmp".as_ref()
            } else {
                value
            };
            push(&["--setenv".as_ref(), name, value]);
        }
        for folder in &self.system_folders {
            match fs::read_link(folder) {
                // `/bin` → `usr/bin` and the like: the same link in the new root.
                Ok(target) => push(&["--symlink".as_ref(), target.as_ref(), folder.as_ref()]),
                Err(_) => push(&["--ro-bind".as_ref(), folder.as_ref(), folder.as_ref()]),
            }
        }
        push(&[
            "--dev".as_ref(),
            "/dev".as_ref(),
            "--proc".as_ref(),
            "/proc".as_ref(),
        ]);
        let bind = if spec.read_only_workspace {
            "--ro-bind"
        } else {
            "--bind"
        };
        push(&[
            bind.as_ref(),
            run.workspace.as_ref(),
            run.workspace.as_ref(),
        ]);
        push(&["--bind".as_ref(), run.home.as_ref(), run.home.as_ref()]);
        push(&["--bind".as_ref(), run.tmp.as_ref(), "/tmp".as_ref()]);
        for grant in &spec.read_grants {
            push(&["--ro-bind".as_ref(), grant.as_ref(), grant.as_ref()]);
        }
        push(&["--chdir".as_ref(), spec.cwd.as_ref()]);
        Ok(args)
    }
}

impl Bubblewrap {
    fn disables_userns(&self) -> bool {
        self.version
            .is_some_and(BubblewrapVersion::has_disable_userns)
    }
}

/// Refuses a grant of the kernel's or the session's live places, or of a special file.
fn refuse_live_grant(grant: &Path) -> Result<(), SandboxError> {
    let refuse = |reason: String| SandboxError::GrantRefused {
        path: grant.to_path_buf(),
        reason,
    };
    for place in NEVER_GRANTED {
        let place = Path::new(place);
        if grant.starts_with(place) || place.starts_with(grant) {
            return Err(refuse(format!(
                "it is, holds or lies under {}, which the sandbox never binds",
                place.display()
            )));
        }
    }
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(grant) {
        use std::os::unix::fs::FileTypeExt as _;
        let kind = meta.file_type();
        let special = if kind.is_socket() {
            Some("a socket")
        } else if kind.is_fifo() {
            Some("a pipe")
        } else if kind.is_char_device() || kind.is_block_device() {
            Some("a device")
        } else {
            None
        };
        if let Some(what) = special {
            return Err(refuse(format!(
                "it is {what}; only files and folders are granted"
            )));
        }
    }
    Ok(())
}

fn read_version(program: &Path) -> Option<BubblewrapVersion> {
    let mut command = Command::new(program);
    command.arg("--version").env_clear();
    let output = output_within(&mut command, PROBE_TIME_LIMIT).ok()?;
    BubblewrapVersion::parse(String::from_utf8_lossy(&output.stdout).trim())
}

/// `ulimit -f` counts 512-byte blocks in `sh`.
fn blocks(bytes: u64) -> u64 {
    bytes.div_ceil(512)
}

impl Backend for Bubblewrap {
    fn name(&self) -> &'static str {
        "bwrap"
    }

    fn probe(&self) -> Probe {
        if !cfg!(target_os = "linux") {
            return Probe::Unavailable(ProbeReason::Other(
                "bubblewrap runs on Linux only".to_owned(),
            ));
        }
        if self.program.is_none() {
            return Probe::Unavailable(ProbeReason::BubblewrapMissing);
        }
        if let Some(reason) = self.refusal() {
            return Probe::Unavailable(reason);
        }
        let run = match Run::create(&self.root) {
            Ok(run) => run,
            Err(error) => {
                return Probe::Unavailable(ProbeReason::Other(format!(
                    "cannot make a scratch run for the probe: {error}"
                )));
            }
        };
        // The probe proves confinement rather than that something ran: a file in the run folder,
        // which the sandbox never binds, must not be visible inside it. A program that only
        // passes its command through (no sandbox) sees it and fails.
        let marker = run.paths().folder.join("probe-marker");
        if let Err(error) = fs::write(&marker, b"") {
            return Probe::Unavailable(ProbeReason::Other(format!(
                "cannot write the probe's marker: {error}"
            )));
        }
        let mut spec = SandboxSpec::new(
            run.paths().clone(),
            "/bin/sh".into(),
            vec![
                "-c".into(),
                r#"test ! -e "$1""#.into(),
                "sh".into(),
                marker.into_os_string(),
            ],
        );
        spec.disk_cap_bytes = 1 << 20;
        let outcome = self
            .command(&spec)
            .map_err(|error| ProbeReason::Other(error.to_string()))
            .and_then(|mut command| {
                output_within(&mut command, PROBE_TIME_LIMIT)
                    .map_err(|error| ProbeReason::Other(format!("cannot run it: {error}")))
            });
        drop(run);
        match outcome {
            Ok(output) if output.status.success() => Probe::Available {
                backend: self.name().to_owned(),
                version: self.version.map(|version| version.to_string()),
            },
            // `test` failed and said nothing: the marker was visible, so nothing was confined.
            Ok(output)
                if output.status.code() == Some(1)
                    && String::from_utf8_lossy(&output.stderr).trim().is_empty() =>
            {
                Probe::Unavailable(ProbeReason::Other(
                    "bubblewrap did not confine the probe: it saw the run folder".to_owned(),
                ))
            }
            Ok(output) => Probe::Unavailable(classify(&String::from_utf8_lossy(&output.stderr))),
            Err(reason) => Probe::Unavailable(reason),
        }
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError> {
        let Some(bwrap) = &self.program else {
            return Err(SandboxError::Unavailable(ProbeReason::BubblewrapMissing));
        };
        if let Some(reason) = self.refusal() {
            return Err(SandboxError::Unavailable(reason));
        }
        let mut args = self.arguments(spec)?;
        // Where the filter's numbers are not known, a version that cannot refuse nested user
        // namespaces by itself is refused; one that can runs without the filter's second line.
        let mut filter = OsString::from("-");
        match seccomp::filter() {
            Some(program) => {
                // In the run folder, outside every bound folder.
                let path = spec.run.folder.join("filter.bpf");
                fs::write(&path, program)
                    .map_err(|error| SandboxError::io("writing the seccomp program", error))?;
                filter = path.into_os_string();
                args.splice(0..0, ["--seccomp".into(), SECCOMP_FD.into()]);
            }
            None if self.disables_userns() => {}
            None => {
                return Err(SandboxError::Unavailable(ProbeReason::Other(
                    "this bubblewrap has no --disable-userns and the seccomp filter is not \
                     written for this architecture"
                        .to_owned(),
                )));
            }
        }
        let mut command = Command::new("/bin/sh");
        command
            .env_clear()
            .envs(spec.secret_env.0.iter().map(|(name, value)| (name, value)))
            .args(["-c", WRAPPER, "sh"])
            .arg(blocks(spec.disk_cap_bytes).to_string())
            .arg(filter)
            .arg(bwrap)
            .args(args)
            .arg("--")
            .arg(&spec.program)
            .args(&spec.args);
        imperium_ipc::close_inherited_on_exec(&mut command);
        Ok(command)
    }
}

/// Why bubblewrap's own message says it could not start.
fn classify(stderr: &str) -> ProbeReason {
    let line = stderr
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    let refused = [
        "namespace",
        "uid map",
        "Operation not permitted",
        "Permission denied",
    ];
    if refused.iter().any(|needle| stderr.contains(needle)) {
        ProbeReason::UserNamespacesRefused(line.to_owned())
    } else {
        ProbeReason::Other(format!("bubblewrap failed: {line}"))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::run::RunPaths;

    fn spec(root: &str) -> SandboxSpec {
        let folder = PathBuf::from(root).join("abc");
        let run = RunPaths {
            workspace: folder.join("workspace"),
            home: folder.join("home"),
            tmp: folder.join("tmp"),
            folder,
        };
        let mut spec = SandboxSpec::new(run, "sh".into(), vec!["-c".into(), "true".into()]);
        spec.env = vec![
            ("PATH".into(), "/usr/bin".into()),
            ("TMPDIR".into(), "/anywhere".into()),
        ];
        spec
    }

    /// A scratch folder next to the test binary: not under `/tmp`, which the backend refuses for
    /// a run folder and a grant alike.
    fn scratch() -> tempfile::TempDir {
        let exe = std::env::current_exe().unwrap();
        tempfile::Builder::new()
            .prefix("linux-backend-")
            .tempdir_in(exe.parent().unwrap())
            .unwrap()
    }

    fn backend(version: Option<&str>) -> Bubblewrap {
        Bubblewrap {
            program: Some(PathBuf::from("/usr/bin/bwrap")),
            version: version.and_then(BubblewrapVersion::parse),
            system_folders: vec![PathBuf::from("/usr"), PathBuf::from("/etc")],
            root: RunRoot::new(PathBuf::from("/var/empty")),
            refused: None,
        }
    }

    fn text(args: &[OsString]) -> String {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn versions_parse() {
        let parsed = BubblewrapVersion::parse("bubblewrap 0.6.1").unwrap();
        assert_eq!(parsed.to_string(), "0.6.1");
        assert!(!parsed.has_disable_userns());
        assert!(
            BubblewrapVersion::parse("bubblewrap 0.8.0")
                .unwrap()
                .has_disable_userns()
        );
        assert!(
            BubblewrapVersion::parse("bwrap 0.11")
                .unwrap()
                .has_disable_userns()
        );
        assert!(
            BubblewrapVersion::parse("bubblewrap 1.0.0")
                .unwrap()
                .has_disable_userns()
        );
        assert!(BubblewrapVersion::parse("nonsense").is_none());
    }

    #[test]
    fn the_filesystem_is_an_allow_list_with_tmp_mounted_last() {
        let args = text(
            &backend(Some("bubblewrap 0.6.1"))
                .arguments(&spec("/cache/sb"))
                .unwrap(),
        );
        assert!(args.starts_with("--unshare-all --die-with-parent --new-session --cap-drop ALL"));
        assert!(args.contains("--clearenv --setenv PATH /usr/bin --setenv TMPDIR /tmp"));
        // No whole-filesystem bind, and the run folder itself is never bound.
        assert!(!args.contains("--ro-bind / /"));
        assert!(!args.contains("--bind /cache/sb/abc /cache/sb/abc "));
        assert!(!args.contains("--bind /cache/sb /"));
        let order = [
            "--ro-bind /usr /usr",
            "--ro-bind /etc /etc",
            "--dev /dev --proc /proc",
            "--bind /cache/sb/abc/workspace /cache/sb/abc/workspace",
            "--bind /cache/sb/abc/home /cache/sb/abc/home",
            "--bind /cache/sb/abc/tmp /tmp",
            "--chdir /cache/sb/abc/workspace",
        ];
        let mut at = 0;
        for part in order {
            let found = args[at..]
                .find(part)
                .unwrap_or_else(|| panic!("{part} in {args}"));
            at += found + part.len();
        }
        assert!(!args.contains("--share-net"));
        assert!(!args.contains("--disable-userns"));
    }

    #[test]
    fn the_network_is_shared_only_when_asked_and_new_bubblewrap_refuses_user_namespaces() {
        let mut shared = spec("/cache/sb");
        shared.network = true;
        let args = text(
            &backend(Some("bubblewrap 0.8.0"))
                .arguments(&shared)
                .unwrap(),
        );
        assert!(args.starts_with("--unshare-all --share-net --die-with-parent"));
        // bubblewrap 0.8 and later refuse `--disable-userns` without a user namespace made.
        assert!(args.contains("--cap-drop ALL --unshare-user --disable-userns --clearenv"));
        let old = text(
            &backend(Some("bubblewrap 0.6.1"))
                .arguments(&shared)
                .unwrap(),
        );
        assert!(!old.contains("--unshare-user"));
        assert!(!old.contains("--disable-userns"));
    }

    #[test]
    fn read_grants_are_read_only_and_after_the_run_folders() {
        let mut with = spec("/cache/sb");
        with.read_grants = vec![PathBuf::from("/opt/tool")];
        let args = text(&backend(None).arguments(&with).unwrap());
        let tmp = args.find("--bind /cache/sb/abc/tmp /tmp").unwrap();
        let grant = args.find("--ro-bind /opt/tool /opt/tool").unwrap();
        assert!(tmp < grant);
    }

    #[test]
    fn a_grant_that_holds_a_run_folder_is_refused() {
        let mut bad = spec("/cache/sb");
        bad.read_grants = vec![PathBuf::from("/cache/sb")];
        assert!(matches!(
            backend(None).arguments(&bad),
            Err(SandboxError::GrantRefused { .. })
        ));
        bad.read_grants = vec![PathBuf::from("/cache/sb/abc/workspace")];
        assert!(backend(None).arguments(&bad).is_err());
    }

    #[test]
    fn a_grant_of_a_live_system_place_is_refused() {
        for refused in [
            "/proc",
            "/proc/self",
            "/sys/fs/cgroup",
            "/dev",
            "/dev/shm",
            "/run",
            "/run/user/1000",
            "/var/run",
            "/var/run/dbus",
            "/var",
            "/tmp",
            "/tmp/.X11-unix",
            "/",
        ] {
            let mut bad = spec("/cache/sb");
            bad.read_grants = vec![PathBuf::from(refused)];
            assert!(
                matches!(
                    backend(None).arguments(&bad),
                    Err(SandboxError::GrantRefused { .. })
                ),
                "{refused}"
            );
        }
        // Neighbours by name only are fine.
        let mut fine = spec("/cache/sb");
        fine.read_grants = vec![PathBuf::from("/opt/procedures"), PathBuf::from("/devtools")];
        assert!(backend(None).arguments(&fine).is_ok());
    }

    #[test]
    fn a_grant_of_a_socket_is_refused() {
        // Not under /tmp, which is refused before the file's kind is looked at. A socket path
        // must fit in sun_path (108 bytes), which the scratch folder's may not, so the socket is
        // bound through the folder's descriptor in /proc/self/fd.
        let dir = scratch();
        let socket = dir.path().join("agent.sock");
        let handle = fs::File::open(dir.path()).unwrap();
        let short = format!(
            "/proc/self/fd/{}/agent.sock",
            std::os::fd::AsRawFd::as_raw_fd(&handle)
        );
        let _listener = std::os::unix::net::UnixListener::bind(&short).unwrap();
        assert!(socket.exists(), "the socket is bound in the scratch folder");
        let mut bad = spec("/cache/sb");
        bad.read_grants = vec![socket];
        let error = backend(None).arguments(&bad).unwrap_err();
        assert!(error.to_string().contains("a socket"), "{error}");
    }

    #[test]
    fn a_run_folder_under_tmp_or_a_relative_path_is_refused() {
        assert!(backend(None).arguments(&spec("/tmp/sb")).is_err());
        assert!(backend(None).arguments(&spec("relative/sb")).is_err());
        let mut outside = spec("/cache/sb");
        outside.cwd = PathBuf::from("/cache");
        assert!(backend(None).arguments(&outside).is_err());
    }

    #[test]
    fn the_command_is_the_wrapper_around_bubblewrap_and_never_the_program_itself() {
        // The run folder does not exist, so the filter file cannot be written there.
        if seccomp::filter().is_some() {
            assert!(
                backend(Some("bubblewrap 0.8.0"))
                    .command(&spec("/nonexistent-root/sb"))
                    .is_err()
            );
        }
        let base = scratch();
        let root = base.path().join("sb");
        fs::create_dir_all(root.join("abc")).unwrap();
        let root = root.to_str().unwrap().to_owned();
        for version in ["bubblewrap 0.6.1", "bubblewrap 0.8.0"] {
            let command = backend(Some(version)).command(&spec(&root)).unwrap();
            assert_eq!(command.get_program(), "/bin/sh");
            let args: Vec<_> = command
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            assert_eq!(&args[0..3], ["-c", WRAPPER, "sh"]);
            // No disk cap: no limit asked for beyond the default of zero blocks.
            assert_eq!(args[3], "0");
            assert_eq!(args[5], "/usr/bin/bwrap");
            if seccomp::filter().is_some() {
                // The filter on every version, as bubblewrap's first option.
                assert!(args[4].ends_with("/abc/filter.bpf"), "{args:?}");
                assert_eq!(args[6..8], ["--seccomp", SECCOMP_FD]);
                assert!(Path::new(&args[4]).is_file());
            } else {
                assert_eq!(args[4], "-");
            }
            assert!(args.ends_with(&["--".into(), "sh".into(), "-c".into(), "true".into()]));
            assert_eq!(command.get_envs().count(), 0);
        }
    }

    #[test]
    fn only_a_fixed_path_supplies_bubblewrap() {
        let mut found = backend(None);
        assert!(!found.program_is_from_path());
        found.program = Some(PathBuf::from("/home/me/project/bin/bwrap"));
        assert!(found.program_is_from_path());
        assert_eq!(
            found.program(),
            Some(Path::new("/home/me/project/bin/bwrap"))
        );
        // With no search list given, it is the shared lookup's program or none.
        let discovered = Bubblewrap::discover_in(RunRoot::new(PathBuf::from("/var/empty")), None);
        assert_eq!(discovered.program(), bubblewrap_program().as_deref());
        assert!(!discovered.program_is_from_path());
    }

    #[test]
    fn missing_bubblewrap_is_unavailable_with_its_reason() {
        let none = Bubblewrap::discover_in(
            RunRoot::new(PathBuf::from("/var/empty")),
            Some(OsStr::new("/nonexistent-dir")),
        );
        assert_eq!(
            none.probe(),
            Probe::Unavailable(ProbeReason::BubblewrapMissing)
        );
        assert!(matches!(
            none.command(&spec("/cache/sb")),
            Err(SandboxError::Unavailable(ProbeReason::BubblewrapMissing))
        ));
    }

    /// A "bubblewrap" that answers `--version` and then runs its command on the host as it is.
    const PASS_THROUGH: &str = "#!/bin/sh
if [ \"$1\" = --version ]; then echo 'bubblewrap 0.9.0'; exit 0; fi
while [ $# -gt 0 ] && [ \"$1\" != -- ]; do shift; done
shift
exec \"$@\"
";

    fn fake_bwrap(dir: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("bwrap");
        fs::write(&path, PASS_THROUGH).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pass_through_bubblewrap_fails_the_probe() {
        let base = scratch();
        let bin = base.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fake_bwrap(&bin, 0o755);
        let root = RunRoot::new(base.path().join("runs"));
        let fake = Bubblewrap::discover_in(root, Some(bin.as_os_str()));
        assert!(fake.refused.is_none());
        match fake.probe() {
            Probe::Unavailable(ProbeReason::Other(reason)) => {
                assert!(reason.contains("did not confine"), "{reason}");
            }
            other => panic!("a pass-through program was taken for bubblewrap: {other:?}"),
        }
    }

    #[test]
    fn a_bubblewrap_others_can_change_or_inside_the_project_is_refused() {
        let base = scratch();
        let root = RunRoot::new(base.path().join("runs"));
        // Writable by others.
        let shared = base.path().join("shared");
        fs::create_dir_all(&shared).unwrap();
        fake_bwrap(&shared, 0o777);
        let found = Bubblewrap::discover_in(root.clone(), Some(shared.as_os_str()));
        let reason = found.refused.clone().expect("refused");
        assert!(reason.contains("writable"), "{reason}");
        assert!(found.version().is_none(), "a refused program was run");
        assert!(matches!(
            found.command(&spec("/cache/sb")),
            Err(SandboxError::Unavailable(_))
        ));
        if cfg!(target_os = "linux") {
            assert!(
                matches!(found.probe(), Probe::Unavailable(ProbeReason::Other(r)) if r.contains("refused"))
            );
        }
        // Inside the workspace (or the current folder, or the run root).
        let project = base.path().join("project");
        let bin = project.join("node_modules/.bin");
        fs::create_dir_all(&bin).unwrap();
        fake_bwrap(&bin, 0o755);
        let found =
            Bubblewrap::discover_in_excluding(root.clone(), Some(bin.as_os_str()), &[&project]);
        let reason = found.refused.clone().expect("refused");
        assert!(reason.contains("lies inside"), "{reason}");
        let in_root = base.path().join("runs/bin");
        fs::create_dir_all(&in_root).unwrap();
        fake_bwrap(&in_root, 0o755);
        let found = Bubblewrap::discover_in(root, Some(in_root.as_os_str()));
        assert!(found.refused.is_some());
    }

    #[test]
    fn failures_are_classified() {
        assert!(matches!(
            classify("bwrap: setting up uid map: Permission denied\n"),
            ProbeReason::UserNamespacesRefused(_)
        ));
        assert!(matches!(
            classify(
                "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.\n"
            ),
            ProbeReason::UserNamespacesRefused(_)
        ));
        assert!(matches!(
            classify("bwrap: Can't mount proc on /newroot/proc"),
            ProbeReason::Other(_)
        ));
    }

    #[test]
    fn blocks_round_up() {
        assert_eq!(blocks(0), 0);
        assert_eq!(blocks(1), 1);
        assert_eq!(blocks(1024), 2);
    }
}
