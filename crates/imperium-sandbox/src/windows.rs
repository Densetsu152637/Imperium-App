//! The Windows backend: an AppContainer with a restricted token.
//!
//! A command runs in the AppContainer `Imperium.Sandbox`, at Low integrity, with every privilege
//! but one removed. Windows then checks each access a second time, against the container's own
//! SIDs: whatever names none of them (the user's files, Imperium's folders, the Credential Manager,
//! other processes) is closed to it, although the user may open it. It has no network capability,
//! so it reaches neither the network nor the host's loopback.
//!
//! Every run shares that container, so what opens a run's folder is not the container's package
//! SID but a capability of the run's own, derived from `Imperium.Sandbox.<run id>`, which only its
//! commands' tokens carry. The run folder's access list is protected and holds three entries, which
//! everything in it inherits: the system and the user (full control) and that capability (modify).
//! Its label is Low, so that a Low process may write there. The list is set while the folder is
//! still empty ([`secure`]), so nothing has to be passed down to a copy that may hold links. The
//! run's processes are open to the same three SIDs, so another run cannot open them either.
//!
//! Where a process outside a package cannot carry such a capability, each run gets an AppContainer
//! profile of its own instead ([`RunRoot::use_own_profiles`]), and its package SID takes the
//! capability's place. A marker beside the run folder says so, and the profile is deleted with the
//! folder, by the run or by the sweep.
//!
//! What a [`Backend::command`] returns is a launcher: this program again, which ends in
//! [`run_if_launcher`]. It starts the command confined and waits for it. The launcher runs in the
//! caller's cap unit, so the confined tree does too. It hands over its three standard streams and no
//! other handle; a console is relayed through a pipe, because a console handle would let the command
//! type into the user's terminal or read it.
//!
//! Limits: there is no per-file size limit, so the disk cap is the folder's poll alone. The job has
//! no UI restrictions (Windows refuses them in a job nested in the unit's), so what keeps the
//! desktop and the clipboard away is the container. Runs share the container's registry keys and
//! named objects, so two hostile runs could signal each other. With the network on, the host's
//! loopback stays closed: only an administrator can open it to an AppContainer. A command can make a
//! folder whose access list denies even its owner (`OWNER RIGHTS`); its run folder then stays until an
//! administrator removes it.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal as _, Read, Write},
    os::windows::{
        fs::OpenOptionsExt as _,
        io::{AsHandle, AsRawHandle as _, BorrowedHandle, OwnedHandle},
        process::CommandExt as _,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    thread::JoinHandle,
};

use imperium_script::windows::{
    appcontainer::{self, Sid},
    current_user_sid, labels,
    launch::{self, TreeLaunch},
};

use crate::{
    Backend, HostPaths, PROBE_TIME_LIMIT, Probe, ProbeReason, Run, RunPaths, RunRoot, SandboxError,
    SandboxSpec, check_read_grant, output_within,
    paths::{canonical, key, within},
};

mod cleanup;

pub(crate) use cleanup::{forget_orphan, forget_profile, is_folder, lock_file, open_up};

/// The container every run shares; a run's capability (or its own profile) is this name with a dot
/// and the run's id.
const CONTAINER: &str = "Imperium.Sandbox";

/// The label of a run folder: Low, inherited, so that Low processes may write there.
const LOW_LABEL: &str = "S:(ML;OICI;NW;;;LW)";

/// "Modify" (read, write, execute and delete, not the access list), as SDDL writes it.
const MODIFY: &str = "0x1301bf";

/// `internetClient`, `internetClientServer` and `privateNetworkClientServer`.
const NETWORK_CAPABILITIES: [&str; 3] = ["S-1-15-3-1", "S-1-15-3-2", "S-1-15-3-3"];

/// The launcher's first argument.
const LAUNCH: &str = "imperium-appcontainer-launch";

/// Set for the launcher by [`AppContainer::command`] alone, and not passed on to the command. The
/// arguments of `imperium sandbox exec` are the untrusted command's own, so they alone must never
/// make this program the launcher.
const LAUNCH_ENV: &str = "IMPERIUM_SANDBOX_LAUNCHER";

/// The launcher's exit code when the command could not be started; the reason is on stderr.
const REFUSED: i32 = 125;

const FILE_SHARE_READ_WRITE: u32 = 0x3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn scoped_name(id: &str) -> String {
    format!("{CONTAINER}.{id}")
}

/// The container a run's commands start in, and the capability that opens its folder to them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    container: String,
    /// `None` when the container is the run's own, whose package SID opens the folder.
    capability: Option<String>,
}

impl Identity {
    fn of(id: &str, own_profile: bool) -> Self {
        if own_profile {
            Self {
                container: scoped_name(id),
                capability: None,
            }
        } else {
            Self {
                container: CONTAINER.to_owned(),
                capability: Some(scoped_name(id)),
            }
        }
    }

    /// The SID the run folder's access list names, which no other run's commands carry.
    fn own_sid(&self) -> io::Result<Sid> {
        match &self.capability {
            Some(name) => appcontainer::capability_sid(name),
            None => appcontainer::profile_sid(&self.container),
        }
    }
}

/// The run folder's access list as SDDL.
fn folder_access(user: &str, own: &str) -> String {
    format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})(A;OICI;{MODIFY};;;{own})")
}

/// The access list of a folder closed to everyone but the system and the user, as SDDL.
fn user_only(user: &str) -> String {
    format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{user})")
}

/// How Windows writes the SID `user` in an access list: some users have a two-letter alias.
fn listed_as(user: &str) -> &str {
    if user == "S-1-5-18" {
        "SY"
    } else if user.starts_with("S-1-5-21-") && user.ends_with("-500") {
        "LA"
    } else {
        user
    }
}

/// Whether `actual` (read back from Windows) is the list [`folder_access`] makes, and nothing more.
fn is_folder_access(actual: &str, user: &str, own: &str) -> bool {
    let expected = folder_access(listed_as(user), own);
    let entries = |sddl: &str| {
        sddl.find('(')
            .map_or_else(String::new, |at| sddl[at..].to_ascii_lowercase())
    };
    appcontainer::is_protected(actual) && entries(actual) == entries(&expected)
}

/// Gives a run folder just made, still empty, its access list and its label. With `own_profile`,
/// also makes the run's AppContainer profile, and the marker that deletes it with the folder.
pub(crate) fn secure(folder: &Path, id: &str, own_profile: bool) -> io::Result<()> {
    let identity = Identity::of(id, own_profile);
    let own = identity.own_sid()?.to_text()?;
    let access = folder_access(&current_user_sid()?, &own);
    appcontainer::set_protected(folder, &access).map_err(io::Error::other)?;
    labels::set_label(folder, LOW_LABEL)?;
    if own_profile {
        // The marker first: a crash in between leaves a marker without a profile, which is harmless.
        fs::write(cleanup::profile_marker(folder), b"")?;
        make_profile(&identity.container)?;
    }
    Ok(())
}

/// Holds the run's folders open so that nothing can rename, remove or replace them while it lives
/// (a command of the run may otherwise, since it may modify what is in the run folder), and makes
/// the folders Windows points an AppContainer's `LOCALAPPDATA` and `TEMP` at, inside `home`.
pub(crate) fn pin(paths: &RunPaths, id: &str, own_profile: bool) -> io::Result<Vec<File>> {
    let container = Identity::of(id, own_profile).container;
    fs::create_dir_all(
        paths
            .home
            .join("Packages")
            .join(container)
            .join("AC")
            .join("Temp"),
    )?;
    let mut held = Vec::new();
    for folder in [&paths.workspace, &paths.home, &paths.tmp] {
        held.push(
            OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(folder)?,
        );
    }
    Ok(held)
}

/// Whether `id` has the form of a run's id, so no other name ever reaches a profile call.
fn is_run_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Makes the profile `name` (or finds it, or remakes a half-made one) and closes the folder Windows gives it to its commands:
/// it lies outside the run folder, and in the shared container it would outlive the run.
fn make_profile(name: &str) -> io::Result<Sid> {
    let (package, folder) =
        appcontainer::make_profile_with_folder(name, "Imperium throwaway sandbox")?;
    let package_text = package.to_text()?;
    let closed = user_only(&current_user_sid()?);
    let mut pending = vec![folder];
    while let Some(folder) = pending.pop() {
        if labels::access_of(&folder)?.contains(&package_text) {
            appcontainer::set_protected(&folder, &closed).map_err(io::Error::other)?;
        }
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() && !kind.is_symlink() {
                pending.push(entry.path());
            }
        }
    }
    Ok(package)
}

/// Makes the shared container's profile, once per process.
fn shared_profile() -> Result<&'static Sid, ProbeReason> {
    static SHARED: OnceLock<Result<Sid, String>> = OnceLock::new();
    SHARED
        .get_or_init(|| make_profile(CONTAINER).map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| ProbeReason::AppContainer {
            stage: "profile".to_owned(),
            error: error.clone(),
        })
}

/// Lets the sandbox's commands read and run what `folder` holds, until the entry is removed: a tool
/// chain installed for one user is otherwise closed to every AppContainer. A folder no read grant
/// may name is refused, and so is a whole drive.
///
/// # Errors
///
/// A refused folder, or its access list cannot be changed.
pub fn allow_read(host: &HostPaths, folder: &Path) -> Result<(), SandboxError> {
    let folder = check_read_grant(host, folder)?;
    if folder.parent().is_none() {
        return Err(SandboxError::GrantRefused {
            path: folder,
            reason: "it is a whole drive".to_owned(),
        });
    }
    let package = shared_profile().map_err(SandboxError::Unavailable)?;
    if readable(&folder, package)? {
        return Ok(());
    }
    appcontainer::add_read_execute(&folder, folder.is_dir(), package)
        .map_err(|error| SandboxError::io(format!("opening {}", folder.display()), error))
}

/// Whether the access list of `path` lets the container `package` read it.
fn readable(path: &Path, package: &Sid) -> Result<bool, SandboxError> {
    let everyone = Sid::parse(appcontainer::ALL_APPLICATION_PACKAGES)
        .map_err(|error| SandboxError::io("reading a well-known SID", error))?;
    appcontainer::lets_read(path, &[package, &everyone]).map_err(SandboxError::Invalid)
}

/// The AppContainer backend.
#[derive(Clone, Debug)]
pub struct AppContainer {
    /// The program that ends in [`run_if_launcher`], and the arguments that lead it there.
    launcher: (PathBuf, Vec<OsString>),
    /// Where the runs are, and the probe makes its scratch run.
    root: RunRoot,
}

impl AppContainer {
    /// The backend for the runs in `root`. `launcher` is a program that calls [`run_if_launcher`]
    /// with the arguments after the ones given here.
    #[must_use]
    pub fn new(root: RunRoot, launcher: (PathBuf, Vec<OsString>)) -> Self {
        Self { launcher, root }
    }

    /// Checks that the run folder is this run's, still closed to every other run, and returns what
    /// opens it.
    fn identity(&self, paths: &RunPaths) -> Result<Identity, SandboxError> {
        let id = paths
            .folder
            .file_name()
            .and_then(OsStr::to_str)
            .filter(|id| is_run_id(id))
            .ok_or_else(|| {
                SandboxError::Invalid(format!("{} is not a run folder", paths.folder.display()))
            })?;
        let identity = Identity::of(id, self.root.has_own_profiles());
        let failed = |error| {
            SandboxError::io(
                format!("reading the access list of {}", paths.folder.display()),
                error,
            )
        };
        let own = identity
            .own_sid()
            .and_then(|sid| sid.to_text())
            .map_err(failed)?;
        let user = current_user_sid().map_err(failed)?;
        let access = labels::access_of(&paths.folder).map_err(failed)?;
        let label = labels::label_of(&paths.folder).map_err(failed)?;
        if !is_folder_access(&access, &user, &own) || !label.contains("(ML;OICI;NW;;;LW)") {
            return Err(SandboxError::Invalid(format!(
                "the run folder {} is not closed to other runs ({access}{label})",
                paths.folder.display()
            )));
        }
        Ok(identity)
    }

    /// Runs the probe's command in a scratch run; why it failed, if it did.
    fn try_out(&self) -> Result<(), ProbeReason> {
        let other = |what: &str, error: &dyn std::fmt::Display| {
            ProbeReason::Other(format!("{what}: {error}"))
        };
        let run = Run::create(&self.root)
            .map_err(|error| other("cannot make a scratch run for the probe", &error))?;
        // Beside the run folder, where only the user may read.
        let marker = Marker(self.root.path().join(format!("probe-{}", run.id())));
        fs::write(&marker.0, b"probe")
            .map_err(|error| other("cannot write the probe's marker", &error))?;
        // 1: the marker was readable, so nothing is confined. 2: the workspace is not writable.
        let script = format!(
            r#"(type "{}" >nul 2>nul && exit 1) & (echo ok>probe-write || exit 2) & exit 0"#,
            marker.0.display()
        );
        let spec = SandboxSpec::new(
            run.paths().clone(),
            "cmd.exe".into(),
            vec!["/D".into(), "/C".into(), script.into()],
        );
        let mut command = self.command(&spec).map_err(|error| match error {
            SandboxError::Unavailable(reason) => reason,
            error => ProbeReason::Other(error.to_string()),
        })?;
        // A probe that hangs has failed, as on Linux.
        let output = output_within(&mut command, PROBE_TIME_LIMIT)
            .map_err(|error| other("cannot start the launcher", &error))?;
        if output.status.success() {
            return if run.paths().workspace.join("probe-write").is_file() {
                Ok(())
            } else {
                Err(ProbeReason::Other("the probe did not run".to_owned()))
            };
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(match output.status.code() {
            Some(1) => ProbeReason::Other(
                "the AppContainer did not confine the probe: it read the user's file".to_owned(),
            ),
            Some(REFUSED) => refusal(stderr.trim()),
            _ => ProbeReason::AppContainer {
                stage: "command".to_owned(),
                error: format!("{} {}", output.status, stderr.trim()),
            },
        })
    }
}

/// The probe's file outside the run, removed when dropped.
struct Marker(PathBuf);

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The launcher's `<stage>: <error>` as a reason.
fn refusal(line: &str) -> ProbeReason {
    let line = line.strip_prefix("appcontainer: ").unwrap_or(line);
    let (stage, error) = line.split_once(": ").unwrap_or(("launch", line));
    ProbeReason::AppContainer {
        stage: stage.to_owned(),
        error: error.to_owned(),
    }
}

/// The program `program` names, as `cmd` would find it: a path (from `cwd`), else in the folders of
/// `path`. Only `.exe` and `.com` files start a process; a batch file needs `cmd /C`.
fn resolve_program(program: &OsStr, cwd: &Path, path: &OsStr) -> Result<PathBuf, SandboxError> {
    let named = Path::new(program);
    let places: Vec<PathBuf> = if named.components().count() > 1 || named.is_absolute() {
        vec![cwd.join(named)]
    } else {
        std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(named))
            .collect()
    };
    let ends_with = |path: &Path, extensions: &[&str]| {
        path.extension().is_some_and(|found| {
            extensions
                .iter()
                .any(|extension| found.eq_ignore_ascii_case(extension))
        })
    };
    for place in places {
        if ends_with(&place, &["exe", "com"]) {
            if place.is_file() {
                return Ok(place);
            }
            continue;
        }
        for extension in [".exe", ".com"] {
            let mut name = place.clone().into_os_string();
            name.push(extension);
            let candidate = PathBuf::from(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        if ends_with(&place, &["bat", "cmd"]) && place.is_file() {
            return Err(SandboxError::Invalid(format!(
                "{} is a batch file: run it with cmd /C",
                place.display()
            )));
        }
    }
    Err(SandboxError::Invalid(format!(
        "the program {} was not found",
        program.to_string_lossy()
    )))
}

/// The command line of `program`. `cmd` does not read quotes the way other programs do: with `/S` it
/// takes everything after `/C` between the first and the last quote as it stands.
fn command_line(program: &Path, args: &[OsString]) -> String {
    let is_cmd = program
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("cmd"));
    let switch = args
        .iter()
        .position(|arg| arg.eq_ignore_ascii_case("/C") || arg.eq_ignore_ascii_case("/K"));
    let (true, Some(at)) = (is_cmd, switch) else {
        return launch::command_line(program, args);
    };
    let (before, after) = args.split_at(at);
    let command = match &after[1..] {
        [command] => command.to_string_lossy().into_owned(),
        words => words
            .iter()
            .map(|word| {
                let word = word.to_string_lossy();
                if word.is_empty() || word.contains([' ', '\t']) {
                    format!("\"{word}\"")
                } else {
                    word.into_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    };
    format!(
        "{} /S {} \"{command}\"",
        launch::command_line(program, before),
        after[0].to_string_lossy()
    )
}

impl Backend for AppContainer {
    fn name(&self) -> &'static str {
        "appcontainer"
    }

    /// Tries the shared container with a capability per run; where that does not start, a profile
    /// per run, which this and every clone of the run root then use.
    fn probe(&self) -> Probe {
        let available = |version: Option<&str>| Probe::Available {
            backend: self.name().to_owned(),
            version: version.map(str::to_owned),
        };
        let own_profiles = Some("(one profile per run)");
        if self.root.has_own_profiles() {
            return match self.try_out() {
                Ok(()) => available(own_profiles),
                Err(reason) => Probe::Unavailable(reason),
            };
        }
        match self.try_out() {
            Ok(()) => available(None),
            // Only a launch Windows refused is retried another way, not a probe that got out.
            Err(ProbeReason::AppContainer { stage, error }) => {
                self.root.use_own_profiles(true);
                if self.try_out().is_ok() {
                    return available(own_profiles);
                }
                self.root.use_own_profiles(false);
                Probe::Unavailable(ProbeReason::AppContainer { stage, error })
            }
            Err(reason) => Probe::Unavailable(reason),
        }
    }

    fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError> {
        let identity = self.identity(&spec.run)?;
        let resolved = |path: &Path| {
            canonical(path)
                .map_err(|error| SandboxError::io(format!("reading {}", path.display()), error))
        };
        let cwd = resolved(&spec.cwd)?;
        if !within(&key(&cwd), &key(&resolved(&spec.run.workspace)?)) {
            return Err(SandboxError::Invalid(format!(
                "the working folder {} is not inside the run's workspace",
                spec.cwd.display()
            )));
        }
        let own_package;
        let package = if identity.capability.is_some() {
            shared_profile().map_err(SandboxError::Unavailable)?
        } else {
            own_package = appcontainer::profile_sid(&identity.container)
                .map_err(|error| SandboxError::io("reading the container's SID", error))?;
            &own_package
        };
        for grant in &spec.read_grants {
            if !readable(grant, package)? {
                let sid = package
                    .to_text()
                    .map_err(|error| SandboxError::io("reading the container's SID", error))?;
                return Err(SandboxError::GrantRefused {
                    path: grant.clone(),
                    reason: format!(
                        "its access list does not let the sandbox read it, and a run does not \
                         change it; to allow it for every run: icacls \"{}\" /grant \
                         \"*{sid}:(OI)(CI)RX\"",
                        grant.display()
                    ),
                });
            }
        }

        let system = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let system32 = system.join("System32");
        let path = spec
            .env
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
            .map_or_else(
                || system32.clone().into_os_string(),
                |(_, path)| path.clone(),
            );
        let program = resolve_program(&spec.program, &cwd, &path)?;

        let mut command = Command::new(&self.launcher.0);
        command
            .args(&self.launcher.1)
            .arg(LAUNCH)
            .arg(&identity.container)
            .arg(identity.capability.as_deref().unwrap_or("-"))
            .arg(if spec.network { "on" } else { "off" })
            .arg(&cwd)
            .arg(program)
            .args(&spec.args)
            // The launcher itself never starts in a folder a command may write: programs load
            // libraries from there.
            .current_dir(&system32)
            .creation_flags(CREATE_NO_WINDOW)
            .env_clear()
            .env("SystemRoot", &system)
            .env("USERPROFILE", &spec.run.home)
            .env("APPDATA", &spec.run.home)
            .env("LOCALAPPDATA", &spec.run.home)
            .env("TEMP", &spec.run.tmp)
            .env("TMP", &spec.run.tmp)
            .envs(spec.env.iter().map(|(name, value)| (name, value)))
            .env(LAUNCH_ENV, "1");
        Ok(command)
    }
}

/// The launcher: when [`AppContainer::command`] started this process, starts the command `args` name
/// in its AppContainer, waits for it and returns its exit code (125 when it could not be started,
/// with the reason on stderr). `None` when something else started it, whatever `args` say.
#[must_use]
pub fn run_if_launcher(args: &[OsString]) -> Option<i32> {
    let (first, rest) = args.split_first()?;
    if first != LAUNCH || std::env::var_os(LAUNCH_ENV).is_none() {
        return None;
    }
    Some(launch_command(rest).unwrap_or_else(|error| {
        eprintln!("appcontainer: {error}");
        REFUSED
    }))
}

fn launch_command(args: &[OsString]) -> Result<i32, String> {
    let [container, capability, network, cwd, program, args @ ..] = args else {
        return Err("arguments: some are missing".to_owned());
    };
    let text = |arg: &OsString| arg.to_string_lossy().into_owned();
    let identity = Identity {
        container: text(container),
        capability: (capability != "-").then(|| text(capability)),
    };
    let sid = |result: io::Result<Sid>| result.map_err(|error| format!("identity: {error}"));
    let package = sid(appcontainer::profile_sid(&identity.container))?;
    let own = sid(identity.own_sid())?;
    let mut capabilities = Vec::new();
    if identity.capability.is_some() {
        capabilities.push(sid(identity.own_sid())?);
    }
    if network == "on" {
        for name in NETWORK_CAPABILITIES {
            capabilities.push(sid(Sid::parse(name))?);
        }
    }
    // Windows keeps each drive's folder in variables that start with `=`.
    let environment: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| {
            !name.to_string_lossy().starts_with('=') && !name.eq_ignore_ascii_case(LAUNCH_ENV)
        })
        .collect();
    let program = Path::new(program);
    let streams = |error: io::Error| format!("streams: {error}");
    let input = Stream::input().map_err(streams)?;
    let output = Stream::output(io::stdout()).map_err(streams)?;
    let errors = Stream::output(io::stderr()).map_err(streams)?;
    let process = launch::spawn_tree(&TreeLaunch {
        container: &package,
        capabilities: &capabilities,
        own: &own,
        program,
        command: &command_line(program, args),
        folder: Path::new(cwd),
        environment: &environment,
        stdio: [input.end(), output.end(), errors.end()],
    })?;
    // The command has its own copies; ours would keep the relays waiting.
    let relays = [output.release(), errors.release()];
    drop(input.release());
    let code = process
        .wait_blocking()
        .ok_or("wait: the command's exit code could not be read")?;
    // Ends what the command left running, and with it the last writers of the pipes.
    drop(process);
    for relay in relays.into_iter().flatten() {
        let _ = relay.join();
    }
    // An exit code such as 0xC0000005 is the same bits as a negative one.
    Ok(code.cast_signed())
}

/// One standard stream as the command gets it: this process's own handle, or, for a console, a pipe
/// a thread relays.
struct Stream {
    end: OwnedHandle,
    relay: Option<JoinHandle<()>>,
}

impl Stream {
    fn input() -> io::Result<Self> {
        let Some(own) = own_handle(&io::stdin())? else {
            return Ok(Self {
                end: File::open("NUL")?.into(),
                relay: None,
            });
        };
        if !is_console(&own) {
            return Ok(Self {
                end: own,
                relay: None,
            });
        }
        let (reader, writer) = io::pipe()?;
        // Never joined: it may wait for a key long after the command ended.
        let relay = std::thread::spawn(move || copy(File::from(own), writer));
        Ok(Self {
            end: reader.into(),
            relay: Some(relay),
        })
    }

    fn output(stream: impl AsHandle) -> io::Result<Self> {
        let Some(own) = own_handle(&stream)? else {
            return Ok(Self {
                end: OpenOptions::new().write(true).open("NUL")?.into(),
                relay: None,
            });
        };
        if !is_console(&own) {
            return Ok(Self {
                end: own,
                relay: None,
            });
        }
        let (reader, writer) = io::pipe()?;
        let relay = std::thread::spawn(move || copy(reader, File::from(own)));
        Ok(Self {
            end: writer.into(),
            relay: Some(relay),
        })
    }

    fn end(&self) -> BorrowedHandle<'_> {
        self.end.as_handle()
    }

    /// Closes this process's copy of the command's end; the relay ends when the last copy closes.
    fn release(self) -> Option<JoinHandle<()>> {
        self.relay
    }
}

/// This process's own handle for a standard stream; `None` when it was started without one.
fn own_handle(stream: &impl AsHandle) -> io::Result<Option<OwnedHandle>> {
    let handle = stream.as_handle();
    // `INVALID_HANDLE_VALUE` too: as a handle to copy, it means this whole process.
    if handle.as_raw_handle().is_null() || handle.as_raw_handle().addr() == usize::MAX {
        return Ok(None);
    }
    handle.try_clone_to_owned().map(Some)
}

/// Whether a handle may be a console's. Any character device counts, so one that does not say it is
/// a terminal is relayed too rather than handed over.
fn is_console(handle: &OwnedHandle) -> bool {
    handle.is_terminal() || launch::is_character_device(handle.as_handle())
}

/// Copies `from` to `to` as it arrives, until either ends.
fn copy(mut from: impl Read, mut to: impl Write) {
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        match from.read(&mut chunk) {
            Ok(0) => return,
            Ok(count) => {
                if to.write_all(&chunk[..count]).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1-2-3-1001";
    const OWN: &str = "S-1-15-3-1024-5-6";

    fn line(program: &str, args: &[&str]) -> String {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        command_line(Path::new(program), &args)
    }

    #[test]
    fn only_the_three_entries_are_a_run_folders_access_list() {
        let listed = |entries: &str| is_folder_access(entries, USER, OWN);
        let exact = "(A;OICI;FA;;;SY)(A;OICI;FA;;;S-1-5-21-1-2-3-1001)\
                     (A;OICI;0x1301bf;;;S-1-15-3-1024-5-6)";
        assert!(listed(&format!("D:PAI{exact}")));
        assert!(!listed(&format!("D:AI{exact}")), "not protected");
        assert!(!listed(&format!("D:PAI{exact}(A;OICI;FA;;;AC)")));
        assert!(!listed("D:PAI(A;OICI;FA;;;SY)"));
        assert!(!listed(""));
        assert!(!is_folder_access(
            &format!("D:PAI{exact}"),
            USER,
            "S-1-15-3-1024-7-8"
        ));
        // The built-in administrator is written by its alias.
        assert!(is_folder_access(
            "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;LA)(A;OICI;0x1301bf;;;S-1-15-3-1024-5-6)",
            "S-1-5-21-1-2-3-500",
            OWN
        ));
    }

    #[test]
    fn cmd_gets_its_command_as_written_and_other_programs_get_quoted_arguments() {
        let cmd = r"C:\Windows\System32\cmd.exe";
        assert_eq!(
            line(cmd, &["/D", "/C", r#"type "a b.txt" && exit 3"#]),
            r#"C:\Windows\System32\cmd.exe /D /S /C "type "a b.txt" && exit 3""#
        );
        assert_eq!(
            line(cmd, &["/c", "type", "a b.txt"]),
            r#"C:\Windows\System32\cmd.exe /S /c "type "a b.txt"""#
        );
        assert_eq!(
            line(r"C:\py\python.exe", &["-c", r#"print("x y")"#]),
            r#"C:\py\python.exe -c "print(\"x y\")""#
        );
    }

    #[test]
    fn a_program_is_found_on_the_path_and_a_batch_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("tools");
        fs::create_dir(&tools).unwrap();
        for name in ["tool.exe", "script.bat", "bare"] {
            fs::write(tools.join(name), b"").unwrap();
        }
        let find = |name: &str| resolve_program(OsStr::new(name), dir.path(), tools.as_os_str());
        assert_eq!(find("tool").unwrap(), tools.join("tool.exe"));
        assert_eq!(find("tool.exe").unwrap(), tools.join("tool.exe"));
        assert_eq!(
            find(r"tools\tool").unwrap(),
            dir.path().join(r"tools\tool.exe")
        );
        assert!(find("script.bat").is_err());
        assert!(find("bare").is_err());
        assert!(find("missing").is_err());
    }

    #[test]
    fn the_launchers_refusal_is_read_back_with_its_stage() {
        assert_eq!(
            refusal("appcontainer: process: Access is denied. (os error 5)"),
            ProbeReason::AppContainer {
                stage: "process".to_owned(),
                error: "Access is denied. (os error 5)".to_owned(),
            }
        );
    }

    #[test]
    fn arguments_alone_do_not_make_a_launcher() {
        assert_eq!(run_if_launcher(&["python".into()]), None);
        assert_eq!(run_if_launcher(&[]), None);
        // This process was not started by the backend, so the launcher's own words mean nothing.
        assert_eq!(run_if_launcher(&[LAUNCH.into()]), None);
    }
}
