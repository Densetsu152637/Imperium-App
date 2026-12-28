//! Isolation tiers for commands agents run. Tier 0 (policy) confines only the file tools; the
//! OS tier runs commands in an OS sandbox that can write only inside the workspace (bubblewrap
//! on Linux, Seatbelt on macOS); the container tier runs them in a container with only the
//! workspace mounted. A tier that is not available fails the command rather than silently
//! running it with less isolation.
//!
//! Path grants carry over where the tier can express them: the OS sandbox makes writable grants
//! writable (everything is readable there already), and the container tier bind-mounts every
//! grant, read-only ones with `:ro`. Tier 0 runs commands with the user's own rights, so grants
//! (and their read-only mode) bind only the file tools there.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::process::Command;

use crate::GrantedPath;
use crate::WorktreeGit;

use crate::ToolError;
use crate::exec::{SPAWNED_MARK, shell};
use crate::sandbox_landlock::{self, Confinement};

/// What the daemon keeps out of the OS tier's reach: the files and folders that hold its
/// credentials or its local socket, and the loopback ports it listens on. A command in the OS
/// sandbox that could read the access token (or open the socket) could drive the unconfined
/// daemon, so these are hidden from it; see docs/05-tools-and-isolation.md.
#[derive(Debug)]
struct Hidden {
    paths: Vec<PathBuf>,
    /// Folders no command may write, whatever folder or grant contains them.
    guarded: Vec<PathBuf>,
    /// Folders inside a guarded one that stay writable (the workspaces root).
    open: Vec<PathBuf>,
    /// The guarded folders and required files (the daemon's endpoint file): while any is
    /// missing, every command in the OS and container tiers is refused (see [`missing_among`]).
    present: Vec<PathBuf>,
    /// Hidden folders in which a session's own folder, granted read-only, stays readable (see
    /// [`reopen_read_grants_under`]).
    reopenable: Vec<PathBuf>,
    loopback_ports: Vec<u16>,
}

static HIDDEN: Mutex<Hidden> = Mutex::new(Hidden {
    paths: Vec::new(),
    guarded: Vec::new(),
    open: Vec::new(),
    present: Vec::new(),
    reopenable: Vec::new(),
    loopback_ports: Vec::new(),
});

/// Registers folders (the daemon's configuration and data folders) that commands in the OS and
/// container tiers must not write, even when a session folder or a writable grant contains them
/// (a workspace of `~`): the OS tier mounts them read-only, the container tier mounts an empty
/// folder over them. Only the folders registered with [`leave_writable_in_guards`] stay writable
/// inside them.
pub fn guard_from_commands(paths: impl IntoIterator<Item = PathBuf>) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        // A folder that does not exist cannot be guarded (a mount needs it), and a command could
        // create it and write what the daemon then runs: it is made here.
        // If it cannot be made it is recorded all the same: it is missing, so commands are refused
        // rather than run without the guard.
        let _ = std::fs::create_dir_all(&path);
        if !hidden.present.contains(&path) {
            hidden.present.push(path.clone());
        }
        if !hidden.guarded.contains(&path) {
            hidden.guarded.push(path);
        }
    }
}

/// Like [`guard_from_commands`] for folders the operator names (plugin folders): one that does
/// not exist and cannot be made (an unmounted drive, a folder of a removed environment) is left
/// unguarded and returned, instead of refusing every command in the OS and container tiers
/// until the daemon restarts. A command cannot reach what is not there to write.
pub fn guard_from_commands_if_made(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let (made, unmade): (Vec<PathBuf>, Vec<PathBuf>) = paths
        .into_iter()
        .partition(|path| std::fs::create_dir_all(path).is_ok());
    guard_from_commands(made);
    unmade
}

/// Registers files that must exist while the daemon runs (its endpoint file). While one that
/// existed here is missing, every command in the OS and container tiers is refused: a missing
/// path cannot be masked, and a folder renamed away is how it would go missing.
pub fn require_present(paths: impl IntoIterator<Item = PathBuf>) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        if path.exists() && !hidden.present.contains(&path) {
            hidden.present.push(path);
        }
    }
}

/// The first of `present` that no longer exists. Daemon-wide, not limited to a command's own
/// folders: a command in one session can move a folder out of the way (`mv ~/.local/share
/// ~/projects/x/`) that a later command, in another session with other folders, would then find
/// unmasked at its new place.
fn missing_among(present: &[PathBuf]) -> Option<PathBuf> {
    present.iter().find(|path| !path.exists()).cloned()
}

/// Refuses a command in the OS or container tier while something the daemon guards, or its
/// endpoint file, is missing: it could not be masked.
fn require_intact() -> Result<(), ToolError> {
    let present = HIDDEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .present
        .clone();
    match missing_among(&present) {
        Some(path) => Err(ToolError::Io(format!(
            "{} is missing, so the sandbox cannot keep the daemon's files from commands; a folder \
             around it was probably renamed or removed. Put it back (or restart the daemon) before \
             running commands in this isolation tier",
            path.display()
        ))),
        None => Ok(()),
    }
}

/// Registers folders that stay writable inside a guarded one: the workspaces root (the default
/// sessions workspace and every session's scratch folder are under it) and the folders agents
/// work in. A writable folder or grant anywhere else in a guarded folder, such as `<config>/sub`
/// or `<data>/sessions`, stays read-only.
pub fn leave_writable_in_guards(paths: impl IntoIterator<Item = PathBuf>) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        if !hidden.open.contains(&path) {
            hidden.open.push(path);
        }
    }
}

/// A path under its own name and, on Unix, its resolved one (`/home` may be a link to
/// `/var/home`): the mount namespace and Seatbelt see the resolved one, a setting holds the other.
fn names_of(path: &Path) -> Vec<PathBuf> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut names = vec![path.to_path_buf()];
    #[cfg(unix)]
    {
        if let Ok(resolved) = std::fs::canonicalize(path)
            && resolved.as_path() != path
        {
            names.push(resolved);
        }
    }
    names
}

/// The folders commands must not write, and the folders inside them that stay writable.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Guards {
    folders: Vec<PathBuf>,
    open: Vec<PathBuf>,
}

impl Guards {
    /// Whether a writable `path` inside the guarded `guard` stays writable: only under an open
    /// folder, never anywhere else in it (`<config>`, `<data>/sessions`, `<data>/packs`, …).
    fn leaves_writable(&self, path: &Path, guard: &Path) -> bool {
        path.starts_with(guard)
            && path != guard
            && self.open.iter().any(|open| path.starts_with(open))
    }

    /// Whether `source`, mounted into a container, is inside (or is) a guarded folder and not
    /// under an open one: it is mounted read-only.
    fn guards(&self, source: &Path) -> bool {
        self.folders.iter().any(|guard| source.starts_with(guard))
            && !self.open.iter().any(|open| source.starts_with(open))
    }
}

/// The registered guarded and open folders that exist now, each under every name it has.
fn current_guards() -> Guards {
    let (guarded, open) = {
        let hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
        (hidden.guarded.clone(), hidden.open.clone())
    };
    let existing = |paths: Vec<PathBuf>| {
        let mut out: Vec<PathBuf> = Vec::new();
        for path in paths.iter().filter(|path| path.is_dir()) {
            for name in names_of(path) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
        out
    };
    Guards {
        folders: existing(guarded),
        open: existing(open),
    }
}

/// Registers files and folders the OS sandbox hides from commands (the endpoint file holding the
/// access token, the local socket's folder, the secret store files). Only paths that exist when
/// a command starts are hidden; registering a path twice is harmless.
pub fn hide_from_os_sandbox(paths: impl IntoIterator<Item = PathBuf>) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        if !hidden.paths.contains(&path) {
            hidden.paths.push(path);
        }
    }
}

/// Registers hidden folders that hold one folder per session (the attachments, and the saved
/// tool results beside the transcripts). A read-only grant on a folder directly inside one stays
/// readable to commands: the session's own files, while its neighbours stay hidden. No other
/// grant reopens a hidden path.
pub fn reopen_read_grants_under(paths: impl IntoIterator<Item = PathBuf>) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        if !hidden.reopenable.contains(&path) {
            hidden.reopenable.push(path);
        }
    }
}

/// Whether `path` was registered with [`reopen_read_grants_under`]. For tests.
#[cfg(any(test, feature = "test-support"))]
pub fn is_reopenable_registered(path: &Path) -> bool {
    let hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    hidden.reopenable.iter().any(|known| known == path)
}

/// The grants that stay readable inside a hidden folder: read-only, and a folder directly
/// inside one registered with [`reopen_read_grants_under`], both resolved, so a link cannot
/// stand in for either. A folder no file tool may read (a session's scope store) is never
/// reopened, whatever was granted.
fn reopened_grants(grants: &[GrantedPath]) -> Vec<PathBuf> {
    let folders: Vec<PathBuf> = HIDDEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .reopenable
        .iter()
        .filter_map(|folder| std::fs::canonicalize(folder).ok())
        .collect();
    grants
        .iter()
        .filter(|grant| !grant.writable && grant.path.is_dir())
        .filter(|grant| {
            std::fs::canonicalize(&grant.path).is_ok_and(|resolved| {
                resolved == grant.path
                    && !imperium_policy::permissions::refused_access(&resolved.to_string_lossy())
                    && resolved
                        .parent()
                        .is_some_and(|parent| folders.iter().any(|folder| folder == parent))
            })
        })
        .map(|grant| grant.path.clone())
        .collect()
}

/// The bubblewrap arguments that bring `reopened` back, read-only. They go after the masks.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bwrap_reopen(reopened: &[PathBuf]) -> Vec<String> {
    reopened
        .iter()
        .map(|path| path.display().to_string())
        .flat_map(|path| ["--ro-bind".to_string(), path.clone(), path])
        .collect()
}

/// The Seatbelt rules that let `reopened` be read. They go after the denials, since the last
/// matching rule wins; writing stays denied.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn seatbelt_reopen(reopened: &[PathBuf]) -> String {
    let quoted = |path: &Path| {
        path.display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    };
    reopened
        .iter()
        .map(|path| {
            let folder = path.parent().map(quoted).unwrap_or_default();
            format!(
                "(allow file-read-metadata (literal \"{folder}\"))\
                 (allow file-read* (subpath \"{}\"))",
                quoted(path)
            )
        })
        .collect()
}

/// Forgets everything registered for `paths` (guarded, hidden, open, required). For tests that
/// register folders in a process-wide list and then delete them; the daemon never needs it, so it
/// exists only in tests and behind the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub fn forget_daemon_paths(paths: impl IntoIterator<Item = PathBuf>) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    for path in paths {
        hidden.paths.retain(|known| *known != path);
        hidden.guarded.retain(|known| *known != path);
        hidden.open.retain(|known| *known != path);
        hidden.present.retain(|known| *known != path);
        hidden.reopenable.retain(|known| *known != path);
    }
}

/// Whether `path` is registered in any of the process-wide lists (guarded, hidden, open,
/// required). For tests that must check their own registration without being misled by entries
/// a parallel test left behind; exists only in tests and behind the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub fn is_daemon_path_registered(path: &Path) -> bool {
    let hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    [
        &hidden.paths,
        &hidden.guarded,
        &hidden.open,
        &hidden.present,
    ]
    .iter()
    .any(|list| list.iter().any(|known| known == path))
}

/// Registers a loopback TCP port the daemon listens on. Seatbelt (macOS) denies commands
/// connections to it; bubblewrap on Linux cannot filter one port while the network is shared, so
/// there the port stays reachable and the access token's unreadability is the protection.
pub fn hide_loopback_port(port: u16) {
    let mut hidden = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
    if port != 0 && !hidden.loopback_ports.contains(&port) {
        hidden.loopback_ports.push(port);
    }
}

/// A path hidden inside the OS sandbox: a file is replaced by an empty one, a folder by an empty
/// one (so a socket inside it is gone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mask {
    path: String,
    dir: bool,
}

impl Mask {
    #[cfg(test)]
    fn file(path: &str) -> Self {
        Mask {
            path: path.into(),
            dir: false,
        }
    }

    #[cfg(test)]
    fn dir(path: &str) -> Self {
        Mask {
            path: path.into(),
            dir: true,
        }
    }
}

/// The masks for the registered paths that exist now (a missing path cannot be a mount point in
/// a read-only tree, and has nothing to hide), each also under its resolved name, plus the
/// desktop session's D-Bus socket and keyring sockets, through which the Secret Service would
/// hand a command the secrets the daemon stores.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn hidden_masks() -> Vec<Mask> {
    let mut paths: Vec<PathBuf> = HIDDEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .paths
        .clone();
    paths.extend(runtime_dirs());
    masks_for(&paths)
}

/// Variables that hand a command the GitHub CLI's login; dropped from a session's commands unless
/// its environment is in `github.session_gh`.
const GITHUB_ENV: [&str; 3] = ["GH_TOKEN", "GITHUB_TOKEN", "GH_CONFIG_DIR"];

/// Where `gh` keeps its login file (`hosts.yml`): `GH_CONFIG_DIR`, else `$XDG_CONFIG_HOME/gh`,
/// else `~/.config/gh`. Not the OS keyring, which a newer `gh` may use instead.
fn gh_config_dirs_from(
    gh_config_dir: Option<OsString>,
    xdg_config_home: Option<OsString>,
    home: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |dir: PathBuf| {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(dir) = gh_config_dir.filter(|dir| !dir.is_empty()) {
        add(PathBuf::from(dir));
    }
    if let Some(xdg) = xdg_config_home.filter(|dir| !dir.is_empty()) {
        add(PathBuf::from(xdg).join("gh"));
    }
    if let Some(home) = home {
        add(home.join(".config").join("gh"));
    }
    dirs
}

/// The masks that hide `gh`'s config folder from a command in the OS sandbox, none when the
/// session's environment keeps `gh`'s login.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn gh_masks(session_gh: bool) -> Vec<Mask> {
    let dirs = gh_config_dirs_from(
        std::env::var_os("GH_CONFIG_DIR"),
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    gh_masks_for(&dirs, session_gh)
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn gh_masks_for(dirs: &[PathBuf], session_gh: bool) -> Vec<Mask> {
    if session_gh {
        Vec::new()
    } else {
        masks_for(dirs)
    }
}

/// The user's runtime folder, hidden whole: it holds the session bus, the keyring, the systemd
/// user manager's private socket (`systemd-run --user` would start a process outside the
/// sandbox), the ssh and gpg agent sockets and a rootless container runtime's socket, and any one
/// of them hands a command more than the sandbox gives it. The cost is that a display server's
/// socket (X11 or Wayland) is hidden too, so graphical programs do not start in the OS tier.
/// `XDG_RUNTIME_DIR`, and `/run/user/<uid>` when it is unset.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn runtime_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        dirs.push(PathBuf::from(runtime));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(me) = std::fs::metadata("/proc/self") {
            let fallback = PathBuf::from(format!("/run/user/{}", me.uid()));
            if !dirs.contains(&fallback) {
                dirs.push(fallback);
            }
        }
    }
    dirs
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn masks_for(paths: &[PathBuf]) -> Vec<Mask> {
    let mut masks: Vec<Mask> = Vec::new();
    for path in paths {
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        let mut names = vec![path.clone()];
        if let Ok(resolved) = std::fs::canonicalize(path)
            && resolved != *path
        {
            names.push(resolved);
        }
        for name in names {
            let mask = Mask {
                path: name.display().to_string(),
                dir: metadata.is_dir(),
            };
            if !masks.contains(&mask) {
                masks.push(mask);
            }
        }
    }
    masks
}

/// Variables that point a command at the user's desktop session: its bus, agents, display
/// server and runtime folder, none of which an OS-tier command may reach.
const SESSION_ENV: [&str; 8] = [
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
    "GPG_AGENT_INFO",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "SWAYSOCK",
];

/// The inherited environment variables an OS-tier command must not see: everything named
/// `IMPERIUM_*` (the daemon's home folder, its secret-store passphrase file, port overrides: each
/// points a nested `imperium` at the daemon or its files) and the desktop session's
/// ([`SESSION_ENV`]).
fn daemon_env_names(names: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    names
        .into_iter()
        .filter(|name| {
            let name = name.to_string_lossy();
            name.starts_with("IMPERIUM_") || SESSION_ENV.contains(&name.as_ref())
        })
        .collect()
}

/// Where commands run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Sandbox {
    /// The user's own shell, in the workspace (tier 0).
    #[default]
    Policy,
    /// An OS sandbox: writes only inside the workspace (and temporary files).
    Os { network: bool },
    /// The OS tier through Landlock (`isolation.os_backend = "landlock"`, Linux only): the
    /// command restricts itself before it runs, with no namespace and no mount, so it works
    /// where bubblewrap cannot (inside a container under Docker's default profiles).
    OsLandlock { network: bool },
    /// A container with the workspace mounted at `/workspace`.
    Container {
        runtime: String,
        image: String,
        network: bool,
    },
    /// A headless run's throwaway sandbox: commands run against the run's private copy of the
    /// workspace, with an allow list of readable folders, a clean environment and (by default)
    /// no network, and nothing they do reaches the host except through the run's extraction.
    Throwaway(Throwaway),
}

/// What a command in a run's throwaway sandbox is built from ([`Sandbox::Throwaway`]): the OS
/// backend that confines it and everything of the run it needs. The run folder itself (the copy,
/// its manifest and its lock) belongs to whoever made the run; this only builds commands in it.
#[derive(Clone)]
pub struct Throwaway {
    backend: Arc<dyn imperium_sandbox::Backend>,
    run: imperium_sandbox::RunPaths,
    env: Vec<(OsString, OsString)>,
    network: bool,
    read_grants: Vec<PathBuf>,
    disk_cap_bytes: u64,
}

impl Throwaway {
    /// Commands for the run whose folders are `run`, confined by `backend`, with exactly the
    /// environment `env` ([`imperium_sandbox::build_environment`]), the checked read grants
    /// and the run folder's disk cap (one file is held to it by the backend).
    #[must_use]
    pub fn new(
        backend: Arc<dyn imperium_sandbox::Backend>,
        run: imperium_sandbox::RunPaths,
        env: Vec<(OsString, OsString)>,
        network: bool,
        read_grants: Vec<PathBuf>,
        disk_cap_bytes: u64,
    ) -> Self {
        Self {
            backend,
            run,
            env,
            network,
            read_grants,
            disk_cap_bytes,
        }
    }

    /// The run's copy of the workspace: the session's only folder.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        &self.run.workspace
    }

    /// The backend's name (`bwrap`, ...).
    #[must_use]
    pub fn backend(&self) -> &'static str {
        self.backend.name()
    }

    /// The confined process for `command` (`sh -c`; `cmd /C` on Windows), in `cwd`, which must be the run's copy or a
    /// folder inside it: a command is never built for a host folder, and never unconfined.
    fn command(&self, cwd: &Path, command: &str) -> Result<Command, ToolError> {
        let inside = |root: &Path| {
            let (Ok(cwd), Ok(root)) = (cwd.canonicalize(), root.canonicalize()) else {
                return false;
            };
            cwd.starts_with(root)
        };
        if !inside(&self.run.workspace) {
            return Err(ToolError::Io(format!(
                "the command was not run: {} is not inside the run's throwaway copy, and a \
                 headless run's commands run only there",
                cwd.display()
            )));
        }
        // The shell of an unsandboxed command on this OS ([`crate::CommandShell::HOST`]).
        let (program, flags): (&str, &[&str]) = if cfg!(windows) {
            ("cmd.exe", &["/D", "/C"])
        } else {
            ("/bin/sh", &["-c"])
        };
        let mut args: Vec<OsString> = flags.iter().map(OsString::from).collect();
        args.push(OsString::from(command));
        let mut spec =
            imperium_sandbox::SandboxSpec::new(self.run.clone(), OsString::from(program), args);
        spec.cwd = cwd.to_path_buf();
        spec.env.clone_from(&self.env);
        spec.network = self.network;
        spec.read_grants.clone_from(&self.read_grants);
        spec.disk_cap_bytes = self.disk_cap_bytes;
        let built = self.backend.command(&spec).map_err(|error| {
            ToolError::Io(format!(
                "the command was not run: the throwaway sandbox could not confine it ({error})"
            ))
        })?;
        Ok(Command::from(built))
    }
}

impl std::fmt::Debug for Throwaway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The environment's values stay out of logs.
        f.debug_struct("Throwaway")
            .field("backend", &self.backend.name())
            .field("run", &self.run.folder)
            .field("network", &self.network)
            .field("read_grants", &self.read_grants)
            .field("disk_cap_bytes", &self.disk_cap_bytes)
            .finish_non_exhaustive()
    }
}

impl PartialEq for Throwaway {
    fn eq(&self, other: &Self) -> bool {
        self.backend.name() == other.backend.name()
            && self.run.folder == other.run.folder
            && self.network == other.network
            && self.read_grants == other.read_grants
            && self.disk_cap_bytes == other.disk_cap_bytes
            && self.env == other.env
    }
}

impl Eq for Throwaway {}

impl Sandbox {
    /// A short label for the interface, such as `tier 2 · container ubuntu:24.04`.
    pub fn label(&self) -> String {
        match self {
            Sandbox::Policy => "tier 0 · folder policy".into(),
            Sandbox::Os { network } => format!(
                "tier 1 · OS sandbox{}",
                if *network { "" } else { ", no network" }
            ),
            Sandbox::OsLandlock { network } => format!(
                "tier 1 · OS sandbox (Landlock){}",
                if *network { "" } else { ", TCP blocked" }
            ),
            Sandbox::Container { image, network, .. } => format!(
                "tier 2 · container {image}{}",
                if *network { "" } else { ", no network" }
            ),
            Sandbox::Throwaway(throwaway) => format!(
                "throwaway sandbox · {}{}",
                throwaway.backend(),
                if throwaway.network {
                    ""
                } else {
                    ", no network"
                }
            ),
        }
    }

    /// The process that runs `command` under this tier, in the first of `roots` (the workspace's
    /// folders). The OS sandbox lets it write in every folder and writable grant; the container
    /// mounts them all and the grants.
    pub fn command(
        &self,
        roots: &[&Path],
        grants: &[GrantedPath],
        command: &str,
    ) -> Result<Command, ToolError> {
        self.named_command(roots, grants, command, None, false)
    }

    /// Like [`Sandbox::command`]; a container is given `name`, so a background command's
    /// container can be removed by name when it is stopped. With `read_only` the folders are a
    /// read-only mount: the OS sandbox and the container mount `roots` read-only (grants keep
    /// their own mode), and tier 0, which cannot keep a command from writing, refuses it.
    pub(crate) fn named_command(
        &self,
        roots: &[&Path],
        grants: &[GrantedPath],
        command: &str,
        name: Option<&str>,
        read_only: bool,
    ) -> Result<Command, ToolError> {
        self.named_command_for(roots, grants, command, name, read_only, true)
    }

    /// Like [`Sandbox::named_command`] for a session whose environment keeps `gh`'s login or
    /// not (`session_gh`, [`crate::Workspace::with_session_gh`]). Without it, the command's
    /// environment drops `GH_TOKEN`, `GITHUB_TOKEN` and `GH_CONFIG_DIR`, and the OS sandbox
    /// hides `gh`'s config folder (not the OS keyring; tier 0 hides nothing).
    pub(crate) fn named_command_for(
        &self,
        roots: &[&Path],
        grants: &[GrantedPath],
        command: &str,
        name: Option<&str>,
        read_only: bool,
        session_gh: bool,
    ) -> Result<Command, ToolError> {
        self.capped_command_for(
            roots,
            grants,
            command,
            name,
            read_only,
            session_gh,
            &[],
            &[],
        )
        .map(|(process, _)| process)
    }

    /// Like [`Sandbox::named_command_for`], with `container_flags` (the resource caps'
    /// `--memory`, `--pids-limit` and `--cpus`, and the run's `--cidfile`) added to a
    /// container-tier command's `run`. The Landlock tier also returns the confinement its hook
    /// applies, which a cap unit's launcher must apply instead (the hook does not survive the
    /// launcher).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn capped_command_for(
        &self,
        roots: &[&Path],
        grants: &[GrantedPath],
        command: &str,
        name: Option<&str>,
        read_only: bool,
        session_gh: bool,
        container_flags: &[String],
        worktree_git: &[WorktreeGit],
    ) -> Result<(Command, Option<Confinement>), ToolError> {
        let (mut process, confinement) = self.unscoped_command(
            roots,
            grants,
            command,
            name,
            read_only,
            session_gh,
            container_flags,
            worktree_git,
        )?;
        // Every tier: the command (or its sandbox or container runtime) inherits nothing beyond
        // stdio, so a descriptor not yet marked close-on-exec (a terminal pane's pseudo
        // terminal while it opens) cannot reach it.
        imperium_ipc::close_inherited_on_exec(process.as_std_mut());
        if !session_gh {
            for name in GITHUB_ENV {
                process.env_remove(name);
            }
        }
        Ok((process, confinement))
    }

    /// The process that runs `argv` itself (a program and its arguments, not a shell line) under
    /// the OS sandbox, with `write` folders writable and `read` paths readable. Only the OS
    /// sandbox tiers are served: any other tier is refused, never loosened.
    ///
    /// # Errors
    /// For another tier, an argument that cannot be quoted, or when the sandbox is unavailable.
    pub fn argv_command(
        &self,
        write: &[&Path],
        read: &[GrantedPath],
        argv: &[String],
    ) -> Result<Command, ToolError> {
        // Landlock is applied by a hook this path does not carry into a cap unit: refused.
        if cfg!(windows) || !matches!(self, Sandbox::Os { .. }) {
            return Err(ToolError::Io("no OS sandbox for this program".into()));
        }
        let quoted: Vec<String> = argv
            .iter()
            .map(|argument| format!("'{}'", argument.replace('\'', "'\\''")))
            .collect();
        let line = format!("exec {}", quoted.join(" "));
        self.named_command_for(write, read, &line, None, false, false)
    }

    /// The process that runs `command` for a tool call in `workspace`, under the workspace's
    /// tier, in its command roots, with its grants, mount and `gh` login (a container is given
    /// `name`). This is how `run_command` and background commands build their process. A
    /// workspace without host processes ([`crate::Workspace::without_host_processes`]) is
    /// refused here, before anything is built, whatever the tier and the permission mode.
    pub(crate) fn workspace_command(
        workspace: &crate::Workspace,
        command: &str,
        name: Option<&str>,
        container_flags: &[String],
    ) -> Result<(Command, Option<Confinement>), ToolError> {
        check_commands(workspace)?;
        let roots = workspace.command_roots();
        let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        workspace.sandbox().capped_command_for(
            &roots,
            workspace.grants(),
            command,
            name,
            workspace.is_read_only(),
            workspace.session_gh(),
            container_flags,
            workspace.worktree_git(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn unscoped_command(
        &self,
        roots: &[&Path],
        grants: &[GrantedPath],
        command: &str,
        name: Option<&str>,
        read_only: bool,
        session_gh: bool,
        container_flags: &[String],
        worktree_git: &[WorktreeGit],
    ) -> Result<(Command, Option<Confinement>), ToolError> {
        let Some(root) = roots.first() else {
            return Err(ToolError::Io("the workspace has no folder".into()));
        };
        // The throwaway sandbox binds none of the daemon's folders, so it needs no mask intact.
        if !matches!(self, Sandbox::Policy | Sandbox::Throwaway(_)) {
            require_intact()?;
        }
        match self {
            Sandbox::Policy => {
                if read_only {
                    return Err(ToolError::Io(READ_ONLY_TIER_0.into()));
                }
                let mut process = shell(command);
                process.current_dir(root);
                Ok((process, None))
            }
            Sandbox::Os { network } => {
                let mut writable: Vec<&Path> = if read_only {
                    Vec::new()
                } else {
                    roots.to_vec()
                };
                writable.extend(
                    grants
                        .iter()
                        .filter(|grant| grant.writable)
                        .map(|grant| grant.path.as_path()),
                );
                // A worktree session commits through its repository's git folder.
                if !read_only {
                    writable.extend(
                        worktree_git
                            .iter()
                            .flat_map(|git| git.writable.iter().map(PathBuf::as_path)),
                    );
                }
                let readable: Vec<&Path> = worktree_git
                    .iter()
                    .map(|git| git.common.as_path())
                    .collect();
                // A writable grant inside (or around) a read-only folder must not reopen it, and
                // what the daemon loads as a writable folder's own configuration stays read-only.
                if cfg!(not(target_os = "macos"))
                    && let Some(link) = linked_config(&writable)
                {
                    return Err(ToolError::Io(format!(
                        "{} is a symbolic link; the OS tier cannot keep a command from replacing it, so commands are refused until it is a plain file or folder",
                        link.display()
                    )));
                }
                let config = project_config_paths(&writable);
                // What tells git where a worktree's config is stays read-only in its own folder.
                let git_files: Vec<&Path> = if read_only {
                    Vec::new()
                } else {
                    worktree_git
                        .iter()
                        .flat_map(|git| git.read_only.iter().map(PathBuf::as_path))
                        // A worktree removed since has nothing left to bind.
                        .filter(|path| path.is_file())
                        .collect()
                };
                let protected: Vec<&Path> = if read_only {
                    roots.to_vec()
                } else {
                    config
                        .iter()
                        .map(PathBuf::as_path)
                        .chain(git_files.iter().copied())
                        .collect()
                };
                // The folders holding those files, which must not be renamed away and replaced.
                let pinned: Vec<&Path> =
                    git_files.iter().filter_map(|path| path.parent()).collect();
                os_command(
                    root,
                    &writable,
                    &readable,
                    &protected,
                    &pinned,
                    command,
                    *network,
                    gh_masks(session_gh),
                    &reopened_grants(grants),
                )
                .map(|process| (mark_as_spawned(process), None))
            }
            Sandbox::OsLandlock { network } => landlock_command(
                root,
                roots,
                grants,
                command,
                *network,
                read_only,
                session_gh,
                worktree_git,
            )
            .map(|(process, confinement)| (mark_as_spawned(process), Some(confinement))),
            Sandbox::Container {
                runtime,
                image,
                network,
            } => {
                if !read_only && let Some(link) = linked_config(roots) {
                    return Err(ToolError::Io(format!(
                        "{} is a symbolic link; the container tier cannot keep a command from                          replacing it, so commands are refused until it is a plain file or folder",
                        link.display()
                    )));
                }
                let mut process = Command::new(runtime);
                let mut args = container_args(roots, grants, image, *network, command, read_only);
                // After `run --rm -i`: the caps are the container's own, since its memory is
                // not in the unit of the client that started it.
                args.splice(3..3, container_flags.iter().cloned());
                if let Some(name) = name {
                    // After `run --rm -i`.
                    args.splice(3..3, ["--name".to_string(), name.to_string()]);
                }
                process.args(args).env(SPAWNED_MARK, "1");
                Ok((process, None))
            }
            // The copy is the run's to change (its changes come back only through extraction),
            // so a read-only mount, which it cannot keep, is refused rather than ignored.
            Sandbox::Throwaway(throwaway) => {
                if read_only {
                    return Err(ToolError::Io(
                        "this session's folders are a read-only mount, which the throwaway \
                         sandbox does not keep, so commands are refused"
                            .into(),
                    ));
                }
                throwaway
                    .command(root, command)
                    .map(|process| (process, None))
            }
        }
    }
}

/// What the daemon loads, unconfined, as a project folder's own configuration and extensions
/// (its `.imperium` settings, `.claude` skills, commands, agents, settings and hooks, a plugin
/// manifest, `.mcp.json`): a command in the OS tier may not write them, even in a folder it may
/// otherwise write, since the next session would run what it put there.
pub(crate) const PROJECT_CONFIG: [&str; 4] =
    [".imperium", ".claude", ".claude-plugin", ".mcp.json"];

/// The [`PROJECT_CONFIG`] paths that exist directly in the `writable` folders. bubblewrap can
/// only bind an existing path read-only (the Seatbelt profile also covers missing ones, see
/// [`project_config_rule`]); being a mount point, a bound one cannot be renamed away either.
fn project_config_paths(writable: &[&Path]) -> Vec<PathBuf> {
    writable
        .iter()
        .flat_map(|folder| PROJECT_CONFIG.iter().map(|name| folder.join(name)))
        .filter(|path| path.symlink_metadata().is_ok())
        .collect()
}

/// A [`PROJECT_CONFIG`] entry directly in a `writable` folder that is a symbolic link. A bind
/// mount lands on the link's target, so the link itself could be removed and replaced.
fn linked_config(writable: &[&Path]) -> Option<PathBuf> {
    writable
        .iter()
        .flat_map(|folder| PROJECT_CONFIG.iter().map(|name| folder.join(name)))
        .find(|path| {
            path.symlink_metadata()
                .is_ok_and(|found| found.file_type().is_symlink())
        })
}

/// The Seatbelt rule that denies writes to the [`PROJECT_CONFIG`] paths of `folder`, existing
/// or not and in any case (macOS volumes usually ignore case, so `.Claude` is `.claude`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn project_config_rule(folder: &str) -> String {
    let regex_escape = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c == '"' {
                    "\\\"".to_string()
                } else if ".^$*+?()[]{}|\\".contains(c) {
                    format!("\\{c}")
                } else {
                    c.to_string()
                }
            })
            .collect()
    };
    let any_case = |name: &str| -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphabetic() {
                    format!("[{}{}]", c.to_ascii_lowercase(), c.to_ascii_uppercase())
                } else {
                    regex_escape(&c.to_string())
                }
            })
            .collect()
    };
    let names: Vec<String> = PROJECT_CONFIG.iter().map(|name| any_case(name)).collect();
    format!(
        "(deny file-write* file-link (regex #\"^{}/(.*/)?({})(/|$)\"))",
        regex_escape(folder.trim_end_matches('/')),
        names.join("|")
    )
}

/// Refuses a command (`run_command`, a background command) the workspace may not start. A
/// workspace without host processes ([`crate::Workspace::without_host_processes`]) runs commands
/// only in a throwaway sandbox: with [`Sandbox::Throwaway`] they run confined in it, with any
/// other tier they are refused. Nothing else a workspace without host processes might start (a
/// remote runtime's client, a code-mode worker) is let through by this.
pub(crate) fn check_commands(workspace: &crate::Workspace) -> Result<(), ToolError> {
    if matches!(workspace.sandbox(), Sandbox::Throwaway(_)) {
        if workspace.runtime().is_some() {
            return Err(ToolError::Io(
                "a throwaway sandbox runs commands on this machine only, not in a remote runtime"
                    .into(),
            ));
        }
        return Ok(());
    }
    workspace.check_host_processes()
}

/// The error for a command that could not be started: a Landlock ruleset the child could not
/// apply gets the fail-closed message, anything else the system's own.
pub(crate) fn spawn_error(error: &std::io::Error) -> ToolError {
    sandbox_landlock::spawn_error(error)
}

/// Nothing that names the daemon or its files is inherited by an OS-tier command; the mark below
/// is the one `IMPERIUM_*` variable a command is meant to carry.
fn mark_as_spawned(mut process: Command) -> Command {
    for name in daemon_env_names(std::env::vars_os().map(|(name, _)| name)) {
        process.env_remove(name);
    }
    process.env(SPAWNED_MARK, "1");
    process
}

/// The Landlock backend's command: the session's folders and writable grants read and write
/// (read only in a read-only mount, for read-only grants, and inside the daemon's guarded
/// folders outside their open ones), everything the daemon hides unreachable.
#[allow(clippy::too_many_arguments)]
fn landlock_command(
    cwd: &Path,
    roots: &[&Path],
    grants: &[GrantedPath],
    command: &str,
    network: bool,
    read_only: bool,
    session_gh: bool,
    worktree_git: &[WorktreeGit],
) -> Result<(Command, Confinement), ToolError> {
    let guards = current_guards();
    let mut writable: Vec<PathBuf> = Vec::new();
    let mut readable: Vec<PathBuf> = Vec::new();
    // The git folder is listed as readable only where no folder already covers it: Landlock
    // cannot keep a folder inside a writable one read-only.
    let git_common = worktree_git
        .iter()
        .map(|git| git.common.as_path())
        .filter(|common| !roots.iter().any(|root| common.starts_with(root)))
        .map(|common| (common, false));
    let git_writable = worktree_git
        .iter()
        .flat_map(|git| git.writable.iter())
        .map(|path| (path.as_path(), !read_only));
    let candidates = roots
        .iter()
        .map(|root| (*root, !read_only))
        .chain(
            grants
                .iter()
                .map(|grant| (grant.path.as_path(), grant.writable)),
        )
        .chain(git_common)
        .chain(git_writable);
    for (path, may_write) in candidates {
        for name in names_of(path) {
            // Inside a guarded folder (the daemon's) only the open folders stay writable.
            let inside_guard = guards.guards(&name);
            let target = if may_write && !inside_guard {
                &mut writable
            } else {
                &mut readable
            };
            if !target.contains(&name) {
                target.push(name);
            }
        }
    }
    let mut hidden: Vec<PathBuf> = hidden_masks()
        .into_iter()
        .chain(gh_masks(session_gh))
        .map(|mask| PathBuf::from(mask.path))
        .collect();
    hidden.extend(guards.folders.iter().cloned());
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    let sockets = host_session_sockets(home.as_deref());
    let plan = sandbox_landlock::Plan {
        cwd,
        writable: &writable,
        readable: &readable,
        hidden: &hidden,
        home: home.as_deref(),
        network,
        sockets: &sockets,
    };
    sandbox_landlock::confined_command(&plan, command)
}

/// Why a read-only session cannot run commands under tier 0.
const READ_ONLY_TIER_0: &str = "this session's folders are a read-only mount, and tier 0 \
(folder policy) cannot keep a command from writing there, so commands are refused; set \
isolation.tier to \"container\" (or \"os\" on Linux and macOS) to run commands in a read-only \
session";

/// The first folder is mounted at `/workspace` (the working directory) and the others at
/// `/folders/2`, `/folders/3`, … in order, read-only (`:ro`) when `read_only`. Grants are
/// mounted at their own path when it is a POSIX path, else (a Windows path) at `/grants/1`,
/// `/grants/2`, …; read-only ones with `:ro`.
fn container_args(
    roots: &[&Path],
    grants: &[GrantedPath],
    image: &str,
    network: bool,
    command: &str,
    read_only: bool,
) -> Vec<String> {
    container_args_guarding(
        roots,
        grants,
        image,
        network,
        command,
        read_only,
        &current_guards(),
        &hidden_masks(),
        &reopened_grants(grants),
    )
}

/// Like [`container_args`], keeping the daemon out of the container. A mounted folder or grant
/// that is, or is inside, a hidden path is replaced by an empty tmpfs (unless it is one of the
/// `reopened` grants, mounted read-only); one that is a guarded
/// folder, or inside one but not under an open folder (the workspaces root), is mounted
/// read-only. Every guarded folder and hidden path that a mount contains is covered at its path
/// in the container, by an empty tmpfs or (a file) `/dev/null` mounted read-only, unless
/// another mount or cover already has that path (a container refuses a duplicate mount point).
/// A mounted folder inside a guarded one (the default workspace is inside `<data>`) mounts only
/// itself, so nothing around it is there.
#[allow(clippy::too_many_arguments)]
fn container_args_guarding(
    roots: &[&Path],
    grants: &[GrantedPath],
    image: &str,
    network: bool,
    command: &str,
    read_only: bool,
    guards: &Guards,
    hidden: &[Mask],
    reopened: &[PathBuf],
) -> Vec<String> {
    // (source, source as written, target in the container, read-only)
    let mut planned: Vec<(PathBuf, String, String, bool)> = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        let target = if index == 0 {
            "/workspace".to_string()
        } else {
            format!("/folders/{}", index + 1)
        };
        planned.push((
            root.to_path_buf(),
            root.display().to_string(),
            target,
            read_only,
        ));
    }
    for (index, grant) in grants.iter().enumerate() {
        let source = grant.display_path();
        let target = if source.starts_with('/') {
            source.clone()
        } else {
            format!("/grants/{}", index + 1)
        };
        // A writable grant that is inside a read-only folder, or around it, would reopen it at
        // the grant's own path: it is mounted read-only too.
        let reopens = read_only
            && roots
                .iter()
                .any(|root| grant.path.starts_with(root) || root.starts_with(&grant.path));
        planned.push((
            grant.path.clone(),
            source,
            target,
            !grant.writable || reopens,
        ));
    }
    let mut args = vec!["run".into(), "--rm".into(), "-i".into()];
    if !network {
        args.extend(["--network".into(), "none".into()]);
    }
    let mut mounted: Vec<String> = Vec::new();
    let mut covers: Vec<(String, bool)> = Vec::new();
    for (source, shown, target, ro) in &planned {
        mounted.push(target.clone());
        let hides_all = hidden.iter().any(|mask| {
            let path = Path::new(&mask.path);
            source.as_path() == path || (mask.dir && source.starts_with(path))
        });
        if hides_all && !reopened.contains(source) {
            args.extend(["--tmpfs".into(), target.clone()]);
            continue;
        }
        let mode = if *ro || guards.guards(source) {
            ":ro"
        } else {
            ""
        };
        args.extend(["-v".into(), format!("{shown}:{target}{mode}")]);
        if mode.is_empty() {
            // What the daemon loads as the folder's own configuration stays read-only inside
            // the writable mount, as in the other tiers (see `PROJECT_CONFIG`).
            for name in PROJECT_CONFIG {
                let is_plain = source
                    .join(name)
                    .symlink_metadata()
                    .is_ok_and(|found| !found.file_type().is_symlink());
                if is_plain {
                    args.extend([
                        "-v".into(),
                        format!(
                            "{}/{name}:{}/{name}:ro",
                            shown.trim_end_matches('/'),
                            target.trim_end_matches('/')
                        ),
                    ]);
                }
            }
        }
        let inside = |inner: &Path| -> Option<String> {
            let relative = inner.strip_prefix(source).ok()?;
            if relative.as_os_str().is_empty() {
                return None;
            }
            let parts: Vec<String> = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            Some(format!(
                "{}/{}",
                target.trim_end_matches('/'),
                parts.join("/")
            ))
        };
        for guard in &guards.folders {
            if let Some(at) = inside(guard) {
                covers.push((at, true));
            }
        }
        for mask in hidden {
            if let Some(at) = inside(Path::new(&mask.path)) {
                covers.push((at, mask.dir));
            }
        }
    }
    let folders: Vec<String> = covers
        .iter()
        .filter(|(_, dir)| *dir)
        .map(|(at, _)| at.clone())
        .collect();
    let mut done: Vec<String> = Vec::new();
    for (at, dir) in covers {
        let under_another = folders
            .iter()
            .any(|folder| *folder != at && at.starts_with(&format!("{folder}/")));
        if mounted.contains(&at) || done.contains(&at) || under_another {
            continue;
        }
        done.push(at.clone());
        if dir {
            args.extend(["--tmpfs".into(), at]);
        } else {
            args.extend(["-v".into(), format!("/dev/null:{at}:ro")]);
        }
    }
    args.extend([
        "-w".into(),
        "/workspace".into(),
        image.into(),
        "sh".into(),
        "-c".into(),
        command.into(),
    ]);
    args
}

/// The guarded folders that a writable path is, contains or is inside of: the others are
/// read-only already.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn relevant_guards(guards: Guards, writable: &[PathBuf]) -> Guards {
    Guards {
        folders: guards
            .folders
            .into_iter()
            .filter(|guard| {
                writable
                    .iter()
                    .any(|path| path.starts_with(guard) || guard.starts_with(path))
            })
            .collect(),
        open: guards.open,
    }
}

/// Every writable path under every name it has, so that a link in the way (`/home` to
/// `/var/home`) cannot make a guard and a workspace disagree about where one is.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn writable_names(writable: &[&Path]) -> Vec<PathBuf> {
    let mut names: Vec<PathBuf> = Vec::new();
    for path in writable {
        for name in names_of(path) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn shown(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect()
}

#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
fn displayed(roots: &[&Path]) -> Vec<String> {
    roots
        .iter()
        .map(|root| root.display().to_string())
        .collect()
}

/// Where `sandbox-exec` is: the system's own copy, never one found through `PATH`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const SANDBOX_EXEC_PATHS: [&str; 1] = ["/usr/bin/sandbox-exec"];

/// Runs `command` in `cwd` with writes allowed only in `writable` (and temporary files), and
/// never in `protected`, even where a writable path covers it. The `readable` folders are bound
/// read-only before the writable ones, so they stay visible under the private /tmp.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn os_command(
    cwd: &Path,
    writable: &[&Path],
    readable: &[&Path],
    protected: &[&Path],
    // A writable folder bound onto itself is a mount point, which cannot be renamed.
    _pinned: &[&Path],
    command: &str,
    network: bool,
    extra_hidden: Vec<Mask>,
    reopened: &[PathBuf],
) -> Result<Command, ToolError> {
    let bwrap = crate::os_probe::sandbox_program().ok_or_else(|| {
        ToolError::Io(format!(
            "bubblewrap (bwrap) was not found as a root-owned program at {}, so the OS sandbox \
             tier cannot run commands; install bubblewrap, or set isolation.tier = \"container\" \
             or \"policy\"",
            imperium_sandbox::BWRAP_FIXED_PATHS.join(", ")
        ))
    })?;
    let mut process = Command::new(bwrap);
    let mut hidden = hidden_masks();
    hidden.extend(extra_hidden);
    let writable = writable_names(writable);
    let guards = relevant_guards(current_guards(), &writable);
    let mut args = bwrap_args(
        &shown(&writable),
        &displayed(protected),
        &guards,
        &hidden,
        &cwd.display().to_string(),
        network,
    );
    // Right after the root, /dev, /proc and /tmp mounts, so every later mount wins over these.
    let binds = displayed(readable)
        .into_iter()
        .flat_map(|path| ["--ro-bind".to_string(), path.clone(), path]);
    args.splice(BASE_MOUNT_ARGS..BASE_MOUNT_ARGS, binds);
    process
        .args(args)
        .args(bwrap_reopen(reopened))
        .args(["sh", "-c", command]);
    process.current_dir(cwd);
    Ok(process)
}

/// The bubblewrap arguments the OS tier's probe runs `true` with ([`crate::probe_os_tier`]): a
/// command's own ([`bwrap_args`]) with no writable, protected, guarded or hidden path, in `/`,
/// with the network off, so the probe needs every namespace, bind and mount a command needs.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn probe_bwrap_args() -> Vec<String> {
    bwrap_args(&[], &[], &Guards::default(), &[], "/", false)
}

/// The session sockets the Landlock backend must keep commands from on this host.
fn host_session_sockets(home: Option<&Path>) -> Vec<PathBuf> {
    #[cfg(feature = "test-support")]
    if crate::landlock_test::sockets_ignored() {
        return Vec::new();
    }
    sandbox_landlock::session_sockets(&runtime_dirs(), home)
}

/// Runs `true` under the Landlock backend as a command would be ([`landlock_command`]), with no
/// folder, grant or hidden path: whether this kernel enforces what every command needs, the
/// denial of TCP (`network` false) and of the user's session sockets included.
pub(crate) fn probe_landlock(network: bool, limit: std::time::Duration) -> Result<(), String> {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    let sockets = host_session_sockets(home.as_deref());
    let plan = sandbox_landlock::Plan {
        cwd: Path::new("/"),
        writable: &[],
        readable: &[],
        hidden: &[],
        home: home.as_deref(),
        network,
        sockets: &sockets,
    };
    sandbox_landlock::probe(&plan, limit)
}

/// How many of [`bwrap_args`]' arguments mount the root, /dev, /proc and /tmp.
#[cfg(target_os = "linux")]
const BASE_MOUNT_ARGS: usize = 9;

/// bubblewrap: the whole filesystem read-only, the `writable` paths and a private /tmp
/// writable, its own process namespace, and optionally no network. Runs in `cwd`. The
/// `protected` paths are bound read-only last, so they stay read-only inside a writable one.
/// The `guarded` folders are bound read-only after the writable paths, then the writable paths
/// inside them again. The `hidden` paths are masked after every other mount, so no folder or
/// grant (even one around them) brings them back: a file is replaced by `/dev/null`, a folder by an empty tmpfs.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bwrap_args(
    writable: &[String],
    protected: &[String],
    guards: &Guards,
    hidden: &[Mask],
    cwd: &str,
    network: bool,
) -> Vec<String> {
    let mut args: Vec<String> = ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]
        .iter()
        .chain(&["--tmpfs", "/tmp"])
        .map(|arg| arg.to_string())
        .collect();
    for path in writable {
        args.extend(["--bind".into(), path.clone(), path.clone()]);
    }
    // Every folder between a writable path and a guarded or hidden path is bound onto itself, so it
    // is a mount point and cannot be renamed (`EBUSY`): without that, `mv ~/.local/share
    // ~/.local/sx` would carry the daemon's folders out of the masks' reach, since a mask is by
    // path. They stay writable. Outermost first, so each lies inside the one before.
    let mut ancestors: Vec<PathBuf> = Vec::new();
    let targets = guards
        .folders
        .iter()
        .map(|guard| guard.display().to_string())
        .chain(hidden.iter().map(|mask| mask.path.clone()));
    for target in targets {
        for ancestor in Path::new(&target).ancestors().skip(1) {
            let inside = writable
                .iter()
                .any(|path| ancestor.starts_with(path) && ancestor != Path::new(path));
            if inside && !ancestors.iter().any(|known| known == ancestor) {
                ancestors.push(ancestor.to_path_buf());
            }
        }
    }
    ancestors.sort_by_key(|ancestor| ancestor.components().count());
    for ancestor in ancestors {
        let ancestor = ancestor.display().to_string();
        args.extend(["--bind".into(), ancestor.clone(), ancestor]);
    }
    // The guarded folders are read-only even where a writable path contains them. Only after all
    // of them are bound (one may be another name for the same folder) are the writable paths that
    // stay writable inside them bound again.
    for guard in &guards.folders {
        let guard = guard.display().to_string();
        args.extend(["--ro-bind".into(), guard.clone(), guard]);
    }
    let mut rebound: Vec<&String> = Vec::new();
    for guard in &guards.folders {
        for path in writable {
            if guards.leaves_writable(Path::new(path), guard) && !rebound.contains(&path) {
                rebound.push(path);
                args.extend(["--bind".into(), path.clone(), path.clone()]);
            }
        }
    }
    for path in protected {
        args.extend(["--ro-bind".into(), path.clone(), path.clone()]);
    }
    for mask in hidden {
        if mask.dir {
            args.extend(["--tmpfs".into(), mask.path.clone()]);
        } else {
            args.extend(["--ro-bind".into(), "/dev/null".into(), mask.path.clone()]);
        }
    }
    args.extend(["--chdir".into(), cwd.to_string()]);
    // `--new-session`: no controlling terminal, so `/dev/tty`'s `ioctl` cannot inject keystrokes
    // into the terminal the daemon was started from.
    args.extend([
        "--unshare-pid".into(),
        "--die-with-parent".into(),
        "--new-session".into(),
    ]);
    if !network {
        args.push("--unshare-net".into());
    }
    args
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn os_command(
    cwd: &Path,
    writable: &[&Path],
    // Seatbelt allows every read but the hidden paths'.
    _readable: &[&Path],
    protected: &[&Path],
    pinned: &[&Path],
    command: &str,
    network: bool,
    extra_hidden: Vec<Mask>,
    reopened: &[PathBuf],
) -> Result<Command, ToolError> {
    let sandbox_exec = crate::os_probe::sandbox_program().ok_or_else(|| {
        ToolError::Io(
            "/usr/bin/sandbox-exec was not found as a root-owned program, so the OS sandbox tier \
             cannot run commands; set isolation.tier = \"container\" or \"policy\""
                .into(),
        )
    })?;
    let mut process = Command::new(sandbox_exec);
    let mut hidden = hidden_masks();
    hidden.extend(extra_hidden);
    let writable = writable_names(writable);
    let guards = relevant_guards(current_guards(), &writable);
    let mut profile = seatbelt_profile(
        &shown(&writable),
        &displayed(protected),
        &guards,
        &hidden,
        &HIDDEN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .loopback_ports,
        network,
    );
    profile.push_str(&seatbelt_reopen(reopened));
    // Last, so nothing before it lets these folders be renamed or removed.
    profile.push_str(&seatbelt_pins(&shown(&writable_names(pinned))));
    process.args(["-p", &profile]).args(["sh", "-c", command]);
    process.current_dir(cwd);
    Ok(process)
}

/// Seatbelt rules that keep each of `folders` itself from being removed or renamed, while what
/// is inside stays as the rules before say: a rule by path does not follow a renamed folder, so
/// another folder moved to its place would bring its own files.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn seatbelt_pins(folders: &[String]) -> String {
    folders
        .iter()
        .map(|folder| {
            let quoted = folder.replace('\\', "\\\\").replace('"', "\\\"");
            format!("(deny file-write* (literal \"{quoted}\"))")
        })
        .collect()
}

/// A Seatbelt profile allowing everything but writes outside the `writable` paths and
/// temporary folders, and optionally network access. Writes under the `protected` paths are
/// denied last, and the last matching rule wins. Writes under the `guarded` folders are denied
/// too, except under a writable path inside one. The `hidden` paths cannot be read (nor can a
/// local socket in a hidden folder be connected to), and connections to the daemon's loopback
/// `ports` are denied: a command can neither read the access token nor reach the daemon. The
/// services that would start a process outside the sandbox are denied last
/// ([`PROCESS_SPAWNING`]).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn seatbelt_profile(
    writable: &[String],
    protected: &[String],
    guards: &Guards,
    hidden: &[Mask],
    ports: &[u16],
    network: bool,
) -> String {
    let folders: String = writable
        .iter()
        .map(|root| {
            let quoted = root.replace('\\', "\\\\").replace('"', "\\\"");
            format!("(subpath \"{quoted}\") ")
        })
        .collect();
    let mut profile = format!(
        "(version 1)(allow default)(deny file-write*)\
         (allow file-write* {folders}(subpath \"/private/tmp\") \
         (subpath \"/private/var/folders\") (literal \"/dev/null\") (literal \"/dev/tty\"))"
    );
    // Guarded folders cannot be written even where a writable path contains them; only a writable
    // path under an open folder inside one is allowed again.
    for guard in &guards.folders {
        let quoted = guard
            .display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        // `file-link` too: a hard link to a guarded file made inside a writable folder
        // would be another name for it, writable there.
        profile.push_str(&format!(
            "(deny file-write* file-link (subpath \"{quoted}\"))"
        ));
    }
    for guard in &guards.folders {
        for path in writable {
            if guards.leaves_writable(Path::new(path), guard) {
                let inner = path.replace('\\', "\\\\").replace('"', "\\\"");
                profile.push_str(&format!("(allow file-write* (subpath \"{inner}\"))"));
            }
        }
    }
    // A project folder's own configuration is never written, existing or not.
    for path in writable {
        profile.push_str(&project_config_rule(path));
    }
    for path in protected {
        let quoted = path.replace('\\', "\\\\").replace('"', "\\\"");
        // `file-link` too: a hard link to a guarded file made inside a writable folder
        // would be another name for it, writable there.
        profile.push_str(&format!(
            "(deny file-write* file-link (subpath \"{quoted}\"))"
        ));
    }
    let mut ancestors: Vec<&Path> = Vec::new();
    for mask in hidden {
        let quoted = mask.path.replace('\\', "\\\\").replace('"', "\\\"");
        let filter = if mask.dir {
            format!("(subpath \"{quoted}\")")
        } else {
            format!("(literal \"{quoted}\")")
        };
        // Reading is denied by path, so writing, renaming (a rename away reopens the file under
        // another name) and linking are denied by the same path.
        profile.push_str(&format!(
            "(deny file-read* {filter})(deny file-write* {filter})(deny file-link {filter})"
        ));
        if mask.dir {
            profile.push_str(&format!(
                "(deny network-outbound (remote unix-socket (subpath \"{quoted}\")))"
            ));
        }
        for ancestor in Path::new(&mask.path).ancestors().skip(1) {
            if ancestor.parent().is_some() && !ancestors.contains(&ancestor) {
                ancestors.push(ancestor);
            }
        }
    }
    // Nor can a folder around them be renamed away, which would carry them to another path.
    for ancestor in ancestors {
        let quoted = ancestor
            .display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        profile.push_str(&format!("(deny file-write-unlink (literal \"{quoted}\"))"));
    }
    for port in ports {
        profile.push_str(&format!(
            "(deny network-outbound (remote tcp \"localhost:{port}\"))"
        ));
    }
    // Terminal devices: a command must not read the keystrokes of, or write into, a terminal
    // that is not its own (the user's terminal panes run on these). `/dev/tty`, the command's
    // own controlling terminal, stays, as do `/dev/null`, `/dev/zero` and `/dev/urandom`; every
    // other `/dev/tty...` (`ttys<n>`, the old `ttyp<n>`, serial lines), every `/dev/pty...` and
    // `/dev/ptmx` (which would make a new one) are refused. Last, so no allow above wins.
    profile.push_str(TERMINAL_DEVICES);
    // Services that would start a process outside the sandbox for the command. Last, so no
    // allow above wins.
    profile.push_str(PROCESS_SPAWNING);
    // Other processes' arguments and environments. The process list stays, for `ps` and the like.
    profile.push_str(imperium_sandbox::SEATBELT_PROCESS_ARGUMENTS);
    if !network {
        profile.push_str("(deny network*)");
    }
    profile
}

/// The Seatbelt rules that keep a command from having a process started outside its sandbox:
/// the profile allows by default (command-line tools need many system services, and an
/// allow-list of them would break tools in ways the tests cannot see), so the services that
/// launch programs are denied by name. Lookups of LaunchServices (`open`, which starts an app
/// unconfined), the Apple Events and Service Management daemons and the Dock; sending Apple
/// Events (scripting another app, such as a terminal, to run something); LaunchServices opens;
/// submitting launchd jobs; running `open`, `osascript`, `osacompile` and `launchctl`; and
/// connecting to the per-user launchd sockets in `/private/tmp` (the SSH agent's among them).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const PROCESS_SPAWNING: &str = concat!(
    "(deny mach-lookup",
    r#" (global-name "com.apple.coreservices.launchservicesd")"#,
    r#" (global-name "com.apple.CoreServices.coreservicesd")"#,
    r#" (global-name "com.apple.coreservices.appleevents")"#,
    r#" (global-name "com.apple.xpc.smd")"#,
    r#" (global-name "com.apple.dock.server")"#,
    r##" (global-name-regex #"^com\.apple\.lsd\."))"##,
    "(deny appleevent-send)",
    "(deny lsopen)",
    "(deny job-creation)",
    "(deny process-exec",
    r#" (literal "/usr/bin/open") (literal "/usr/bin/osascript")"#,
    r#" (literal "/usr/bin/osacompile") (literal "/bin/launchctl"))"#,
    r##"(deny network-outbound (remote unix-socket (regex #"^/private/tmp/com\.apple\.launchd\.")))"##,
);

/// The Seatbelt rule that refuses other terminals' devices (see [`seatbelt_profile`]).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const TERMINAL_DEVICES: &str = concat!(
    "(deny file-read* file-write* file-ioctl ",
    r##"(regex #"^/dev/tty.+") (regex #"^/dev/pty") (literal "/dev/ptmx"))"##,
);

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[allow(clippy::too_many_arguments)]
fn os_command(
    _cwd: &Path,
    _writable: &[&Path],
    _readable: &[&Path],
    _protected: &[&Path],
    _pinned: &[&Path],
    _command: &str,
    _network: bool,
    _extra_hidden: Vec<Mask>,
    _reopened: &[PathBuf],
) -> Result<Command, ToolError> {
    Err(ToolError::Io(
        "the OS sandbox tier is not available on this platform yet; set isolation.tier = \
         \"container\" or \"policy\""
            .into(),
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn gh_config_folder_is_hidden_unless_the_environment_keeps_the_login() {
        let config = tempfile::tempdir().unwrap();
        let dirs = vec![
            config.path().to_path_buf(),
            PathBuf::from("/does/not/exist/gh"),
        ];
        let hidden = gh_masks_for(&dirs, false);
        assert!(!hidden.is_empty(), "the existing config folder is masked");
        let name = config
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            hidden
                .iter()
                .all(|mask| mask.dir && mask.path.contains(&name))
        );
        assert!(
            gh_masks_for(&dirs, true).is_empty(),
            "github.session_gh keeps it"
        );
    }

    #[test]
    fn gh_config_folder_candidates_follow_ghs_own_lookup() {
        let dirs = gh_config_dirs_from(
            Some("/custom/gh".into()),
            Some("/xdg".into()),
            Some(PathBuf::from("/home/me")),
        );
        assert_eq!(
            dirs,
            [
                PathBuf::from("/custom/gh"),
                PathBuf::from("/xdg/gh"),
                PathBuf::from("/home/me/.config/gh")
            ]
        );
        assert!(gh_config_dirs_from(None, Some("".into()), None).is_empty());
    }

    #[test]
    fn a_session_command_drops_the_github_variables_unless_the_environment_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let removed = |session_gh: bool| -> Vec<String> {
            let process = Sandbox::Policy
                .named_command_for(&[dir.path()], &[], "true", None, false, session_gh)
                .unwrap();
            process
                .as_std()
                .get_envs()
                .filter(|(_, value)| value.is_none())
                .map(|(name, _)| name.to_string_lossy().into_owned())
                .collect()
        };
        let mut dropped = removed(false);
        dropped.sort();
        assert_eq!(dropped, ["GH_CONFIG_DIR", "GH_TOKEN", "GITHUB_TOKEN"]);
        assert!(removed(true).is_empty());
    }

    use super::*;

    #[test]
    fn container_commands_mount_only_the_workspace() {
        let args = container_args(
            &[Path::new("/home/me/project")],
            &[],
            "ubuntu:24.04",
            false,
            "make test",
            false,
        );
        assert_eq!(
            args.join(" "),
            "run --rm -i --network none -v /home/me/project:/workspace -w /workspace ubuntu:24.04 sh -c make test"
        );
        let networked = container_args(&[Path::new("/p")], &[], "img", true, "x", false);
        assert!(!networked.contains(&"--network".to_string()));
        let both = container_args(
            &[Path::new("/p"), Path::new("/q")],
            &[],
            "img",
            true,
            "x",
            false,
        )
        .join(" ");
        assert!(
            both.contains("-v /p:/workspace -v /q:/folders/2 -w /workspace"),
            "{both}"
        );
    }

    #[test]
    fn a_read_only_mount_is_mounted_read_only_in_a_container() {
        let grants = [GrantedPath {
            path: "/home/me/.cargo".into(),
            writable: true,
        }];
        let args = container_args(
            &[Path::new("/p"), Path::new("/q")],
            &grants,
            "img",
            true,
            "x",
            true,
        )
        .join(" ");
        assert!(
            args.contains("-v /p:/workspace:ro -v /q:/folders/2:ro"),
            "{args}"
        );
        // A writable grant (the scratch folder) stays writable.
        assert!(
            args.contains("-v /home/me/.cargo:/home/me/.cargo -w"),
            "{args}"
        );
    }

    /// The default tier's probe needs every namespace and mount a command needs, so a host where
    /// the probe passes (a container refusing `/proc`, say, fails it) runs the commands too.
    #[test]
    fn the_probe_runs_bubblewrap_with_every_option_a_command_gets() {
        let probe = probe_bwrap_args();
        let command = bwrap_args(
            &["/home/me/project".to_string()],
            &["/home/me/project/.git".to_string()],
            &Guards::default(),
            &[],
            "/home/me/project",
            false,
        );
        for option in command.iter().filter(|arg| arg.starts_with("--")) {
            if option != "--bind" {
                assert!(probe.contains(option), "{option} missing from {probe:?}");
            }
        }
        for option in [
            "--proc",
            "--dev",
            "--tmpfs",
            "--unshare-pid",
            "--unshare-net",
        ] {
            assert!(probe.iter().any(|arg| arg == option), "{option}");
        }
    }

    #[test]
    fn a_read_only_mount_is_not_writable_in_the_os_sandbox() {
        let scratch = vec!["/data/scratch".to_string()];
        let protected = vec!["/home/me/project".to_string()];
        let args = bwrap_args(
            &scratch,
            &protected,
            &Guards::default(),
            &[],
            "/home/me/project",
            false,
        )
        .join(" ");
        assert!(args.starts_with("--ro-bind / /"), "{args}");
        assert!(!args.contains(" --bind /home/me/project"), "{args}");
        assert!(
            args.contains("--ro-bind /home/me/project /home/me/project"),
            "{args}"
        );
        assert!(
            args.contains("--bind /data/scratch /data/scratch"),
            "{args}"
        );
        assert!(args.contains("--chdir /home/me/project"), "{args}");
        let profile = seatbelt_profile(&scratch, &protected, &Guards::default(), &[], &[], false);
        assert!(profile.contains("(subpath \"/data/scratch\")"), "{profile}");
        assert!(
            profile.ends_with(&format!(
                "(deny file-write* file-link (subpath \"/home/me/project\")){TERMINAL_DEVICES}{PROCESS_SPAWNING}{}(deny network*)",
                imperium_sandbox::SEATBELT_PROCESS_ARGUMENTS
            )),
            "{profile}"
        );
    }

    #[test]
    fn a_writable_grant_cannot_reopen_a_read_only_folder() {
        let grants = [
            GrantedPath {
                path: "/p/build".into(),
                writable: true,
            },
            GrantedPath {
                path: "/".into(),
                writable: true,
            },
            GrantedPath {
                path: "/elsewhere".into(),
                writable: true,
            },
        ];
        // No daemon folders registered: what is mounted does not depend on the host running this.
        let args = |read_only: bool| {
            container_args_guarding(
                &[Path::new("/p")],
                &grants,
                "img",
                true,
                "x",
                read_only,
                &Guards::default(),
                &[],
                &[],
            )
            .join(" ")
        };
        let args_ro = args(true);
        assert!(args_ro.contains("-v /p/build:/p/build:ro"), "{args_ro}");
        assert!(args_ro.contains("-v /:/:ro"), "{args_ro}");
        assert!(args_ro.contains("-v /elsewhere:/elsewhere -w"), "{args_ro}");
        let writable = args(false);
        assert!(writable.contains("-v /p/build:/p/build -v"), "{writable}");
    }

    #[test]
    fn a_grant_of_the_whole_host_is_covered_where_the_daemons_files_are() {
        let grants = [GrantedPath {
            path: "/".into(),
            writable: false,
        }];
        let run = |guards: &Guards, hidden: &[Mask]| {
            container_args_guarding(
                &[Path::new("/p")],
                &grants,
                "img",
                true,
                "x",
                false,
                guards,
                hidden,
                &[],
            )
            .join(" ")
        };
        // The credential files alone: a file by /dev/null, folders by tmpfs, at their host paths.
        let hidden = daemon_hidden();
        let args = run(&Guards::default(), &hidden);
        assert!(args.contains("-v /:/:ro"), "{args}");
        assert!(
            args.contains("-v /dev/null:/home/me/.local/share/imperium/daemon.json:ro"),
            "{args}"
        );
        assert!(
            args.contains("--tmpfs /home/me/.local/share/imperium/ipc"),
            "{args}"
        );
        assert!(
            args.contains("--tmpfs /home/me/.local/share/imperium/remotes"),
            "{args}"
        );
        // With the guarded folders, the data folder is covered whole, and the files in it with it.
        let args = run(&home_guards(), &hidden);
        assert!(
            args.contains("--tmpfs /home/me/.local/share/imperium -"),
            "{args}"
        );
        assert!(args.contains("--tmpfs /home/me/.config/imperium"), "{args}");
        assert!(!args.contains("daemon.json"), "{args}");
        // The runtime folder of the host is covered only where a mount contains it.
        let runtime = [Mask::dir("/run/user/1000")];
        assert!(run(&Guards::default(), &runtime).contains("--tmpfs /run/user/1000"));
        let none = container_args_guarding(
            &[Path::new("/p")],
            &[],
            "img",
            true,
            "x",
            false,
            &Guards::default(),
            &runtime,
            &[],
        )
        .join(" ");
        assert!(!none.contains("/run/user"), "{none}");
    }

    #[test]
    fn tier_0_refuses_commands_in_a_read_only_mount() {
        let error = Sandbox::Policy
            .named_command(&[Path::new("/p")], &[], "ls", None, true)
            .unwrap_err();
        assert!(error.to_string().contains("read-only mount"), "{error}");
        assert!(
            Sandbox::Policy
                .named_command(&[Path::new("/p")], &[], "ls", None, false)
                .is_ok()
        );
    }

    #[test]
    fn containers_mount_grants_read_only_or_writable() {
        let grants = [
            GrantedPath {
                path: "/home/me/.cargo".into(),
                writable: true,
            },
            GrantedPath {
                path: "/home/me/.rustup".into(),
                writable: false,
            },
            GrantedPath {
                path: r"C:\Users\me\.npm".into(),
                writable: false,
            },
        ];
        let args = container_args(&[Path::new("/p")], &grants, "img", true, "x", false).join(" ");
        assert!(
            args.contains("-v /home/me/.cargo:/home/me/.cargo -v"),
            "{args}"
        );
        assert!(
            args.contains("-v /home/me/.rustup:/home/me/.rustup:ro"),
            "{args}"
        );
        assert!(args.contains(r"-v C:\Users\me\.npm:/grants/3:ro"), "{args}");
    }

    #[test]
    fn os_sandboxes_write_only_inside_the_workspace() {
        let roots = ["/home/me/project".to_string(), "/home/me/docs".to_string()];
        let args = bwrap_args(&roots, &[], &Guards::default(), &[], &roots[0], false).join(" ");
        assert!(args.starts_with("--ro-bind / /"), "{args}");
        assert!(
            args.contains("--bind /home/me/project /home/me/project"),
            "{args}"
        );
        assert!(
            args.contains("--bind /home/me/docs /home/me/docs --chdir /home/me/project"),
            "{args}"
        );
        assert!(args.ends_with("--unshare-net"), "{args}");
        let profile = seatbelt_profile(&roots, &[], &Guards::default(), &[], &[], true);
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("(subpath \"/home/me/project\")"));
        assert!(profile.contains("(subpath \"/home/me/docs\")"));
        assert!(!profile.contains("(deny network*)"));
        assert!(
            seatbelt_profile(&["/p".into()], &[], &Guards::default(), &[], &[], false)
                .ends_with("(deny network*)")
        );
        // Other terminals' devices are refused after every allow; `/dev/tty` itself is not.
        assert!(
            profile.ends_with(&format!(
                "{TERMINAL_DEVICES}{PROCESS_SPAWNING}{}",
                imperium_sandbox::SEATBELT_PROCESS_ARGUMENTS
            )),
            "{profile}"
        );
        assert!(TERMINAL_DEVICES.contains(r#"(regex #"^/dev/tty.+")"#));
        assert!(TERMINAL_DEVICES.contains(r#"(regex #"^/dev/pty")"#));
        assert!(TERMINAL_DEVICES.contains(r#"(literal "/dev/ptmx")"#));
        assert!(!TERMINAL_DEVICES.contains(r#""/dev/tty""#));
    }

    #[test]
    fn bubblewrap_masks_credentials_after_every_other_mount() {
        let writable = vec!["/home/me".to_string()];
        let hidden = [
            Mask::file("/home/me/.local/share/imperium/daemon.json"),
            Mask::dir("/home/me/.local/share/imperium/ipc"),
        ];
        let args = bwrap_args(
            &writable,
            &[],
            &Guards::default(),
            &hidden,
            "/home/me",
            true,
        )
        .join(" ");
        // The endpoint file is replaced by /dev/null and the socket folder by an empty tmpfs.
        let file = "--ro-bind /dev/null /home/me/.local/share/imperium/daemon.json";
        let dir = "--tmpfs /home/me/.local/share/imperium/ipc";
        assert!(args.contains(file), "{args}");
        assert!(args.contains(dir), "{args}");
        // After the writable folder that contains them, so it cannot bring them back.
        let bound = args.find("--bind /home/me /home/me").unwrap();
        assert!(args.find(file).unwrap() > bound, "{args}");
        assert!(args.find(dir).unwrap() > bound, "{args}");
        assert!(
            args.find(dir).unwrap() < args.find("--chdir").unwrap(),
            "{args}"
        );
        // Nothing is masked when nothing is registered, and the network stays as configured.
        let plain =
            bwrap_args(&writable, &[], &Guards::default(), &[], "/home/me", false).join(" ");
        assert!(
            !plain.contains("/dev/null") && !plain.contains("--tmpfs /home"),
            "{plain}"
        );
    }

    #[test]
    fn seatbelt_denies_reading_credentials_and_reaching_the_daemon() {
        let hidden = [
            Mask::file("/Users/me/Library/Application Support/Imperium/data/daemon.json"),
            Mask::dir("/Users/me/Library/Application Support/Imperium/data/ipc"),
        ];
        let profile = seatbelt_profile(
            &["/p".into()],
            &[],
            &Guards::default(),
            &hidden,
            &[7878, 9000],
            true,
        );
        assert!(
            profile.contains(
                "(deny file-read* (literal \"/Users/me/Library/Application Support/Imperium/data/daemon.json\"))"
            ),
            "{profile}"
        );
        assert!(
            profile.contains(
                "(deny file-read* (subpath \"/Users/me/Library/Application Support/Imperium/data/ipc\"))"
            ),
            "{profile}"
        );
        assert!(
            profile.contains(
                "(deny network-outbound (remote unix-socket (subpath \"/Users/me/Library/Application Support/Imperium/data/ipc\")))"
            ),
            "{profile}"
        );
        assert!(
            profile.contains("(deny network-outbound (remote tcp \"localhost:7878\"))"),
            "{profile}"
        );
        assert!(
            profile.contains("(deny network-outbound (remote tcp \"localhost:9000\"))"),
            "{profile}"
        );
        // Denied after the broad allow, and the network stays open for everything else.
        assert!(
            profile.find("(allow default)").unwrap() < profile.find("deny file-read*").unwrap()
        );
        assert!(!profile.contains("(deny network*)"), "{profile}");
    }

    #[test]
    fn only_paths_that_exist_are_masked_and_resolved_names_are_added() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        std::fs::write(&file, "{}").unwrap();
        let folder = dir.path().join("ipc");
        std::fs::create_dir(&folder).unwrap();
        let missing = dir.path().join("secrets.key");
        let masks = masks_for(&[file.clone(), folder.clone(), missing.clone()]);
        let file_mask = masks.iter().find(|mask| !mask.dir).expect("a file mask");
        let dir_mask = masks.iter().find(|mask| mask.dir).expect("a folder mask");
        assert!(file_mask.path.ends_with("daemon.json"), "{masks:?}");
        assert!(dir_mask.path.ends_with("ipc"), "{masks:?}");
        assert!(
            masks.iter().all(|mask| !mask.path.ends_with("secrets.key")),
            "{masks:?}"
        );
    }

    #[test]
    fn a_command_inherits_nothing_that_names_the_daemon() {
        let names = [
            "PATH",
            "HOME",
            "IMPERIUM_HOME",
            "IMPERIUM_SECRETS_PASSPHRASE_FILE",
        ]
        .into_iter()
        .chain([
            "DBUS_SESSION_BUS_ADDRESS",
            "IMPERIUM_DAEMON__PORT",
            "NOT_IMPERIUM_X",
        ])
        .map(OsString::from);
        let removed: Vec<String> = daemon_env_names(names)
            .into_iter()
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            removed,
            [
                "IMPERIUM_HOME",
                "IMPERIUM_SECRETS_PASSPHRASE_FILE",
                "DBUS_SESSION_BUS_ADDRESS",
                "IMPERIUM_DAEMON__PORT"
            ]
        );
    }

    fn home_guards() -> Guards {
        Guards {
            folders: vec![
                PathBuf::from("/home/me/.config/imperium"),
                PathBuf::from("/home/me/.local/share/imperium"),
            ],
            open: vec![PathBuf::from("/home/me/.local/share/imperium/workspaces")],
        }
    }

    #[test]
    fn a_workspace_of_home_leaves_config_and_data_read_only_but_not_its_own_workspace() {
        // The session's folder is the home folder, and the default sessions workspace (a
        // writable path) is inside `<data>`.
        let workspace = "/home/me/.local/share/imperium/workspaces/p";
        let writable = vec!["/home/me".to_string(), workspace.to_string()];
        let hidden = [Mask::file("/home/me/.local/share/imperium/daemon.json")];
        let args = bwrap_args(&writable, &[], &home_guards(), &hidden, "/home/me", true).join(" ");
        let home = args.find("--bind /home/me /home/me").unwrap();
        let config = args
            .find("--ro-bind /home/me/.config/imperium /home/me/.config/imperium")
            .unwrap();
        let data = args
            .find("--ro-bind /home/me/.local/share/imperium /home/me/.local/share/imperium")
            .unwrap();
        let inner = args
            .rfind(&format!("--bind {workspace} {workspace}"))
            .unwrap();
        let mask = args.find("--ro-bind /dev/null").unwrap();
        // Read-only after the folder that contains them, the workspace inside re-bound writable
        // after all of them, the credential masks last.
        assert!(home < config && home < data, "{args}");
        assert!(config < inner && data < inner && inner < mask, "{args}");
        assert_eq!(
            args[config..].matches("--bind ").count(),
            1,
            "only the workspace is re-bound: {args}"
        );
    }

    #[test]
    fn only_the_workspaces_root_stays_writable_inside_a_guarded_folder() {
        // A grant in `<config>`, and folders the daemon acts on in `<data>`, stay read-only.
        let writable = vec![
            "/home/me".to_string(),
            "/home/me/.config/imperium/sub".to_string(),
            "/home/me/.local/share/imperium/sessions/s".to_string(),
            "/home/me/.local/share/imperium/packs".to_string(),
            "/home/me/.local/share/imperium/workspaces/env/sessions/1".to_string(),
        ];
        let args = bwrap_args(&writable, &[], &home_guards(), &[], "/home/me", true).join(" ");
        let after = &args[args.find("--ro-bind /home/me/.local").unwrap()..];
        assert!(
            after.contains("--bind /home/me/.local/share/imperium/workspaces/env/sessions/1 "),
            "{args}"
        );
        for denied in [
            "/home/me/.config/imperium/sub",
            "/home/me/.local/share/imperium/sessions/s",
            "/home/me/.local/share/imperium/packs",
        ] {
            assert!(
                !after.contains(&format!("--bind {denied} ")),
                "{denied} was re-bound: {args}"
            );
        }
        let profile = seatbelt_profile(&writable, &[], &home_guards(), &[], &[], true);
        assert!(
            profile.contains("(allow file-write* (subpath \"/home/me/.local/share/imperium/workspaces/env/sessions/1\"))"),
            "{profile}"
        );
        assert!(
            !profile.contains("(allow file-write* (subpath \"/home/me/.config/imperium/sub\"))"),
            "{profile}"
        );
        assert!(
            !profile
                .contains("(allow file-write* (subpath \"/home/me/.local/share/imperium/packs\"))"),
            "{profile}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_home_keeps_the_workspace_writable_under_both_names() {
        // /home -> /var/home: the guard is registered under one name, the workspace is given
        // under the other.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let workspace = real.join("data/workspaces/p");
        std::fs::create_dir_all(&workspace).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let via_link = link.join("data/workspaces/p");
        let writable = writable_names(&[via_link.as_path()]);
        let guards = Guards {
            folders: names_of(&real.join("data")),
            open: names_of(&real.join("data/workspaces")),
        };
        let args = bwrap_args(&shown(&writable), &[], &guards, &[], "/", true).join(" ");
        let resolved = std::fs::canonicalize(&workspace).unwrap();
        let resolved = resolved.display().to_string();
        let again = args
            .rfind(&format!("--bind {resolved} {resolved}"))
            .unwrap();
        let last_guard = args.rfind("--ro-bind ").unwrap();
        assert!(last_guard < again, "{args}");
        // And the name the workspace was given under is re-bound too, when it matches a guard.
        let guards = Guards {
            folders: names_of(&link.join("data")),
            open: names_of(&link.join("data/workspaces")),
        };
        let args = bwrap_args(&shown(&writable), &[], &guards, &[], "/", true).join(" ");
        let named = via_link.display().to_string();
        assert!(args.contains(&format!("--bind {named} {named}")), "{args}");
        assert!(
            args.contains(&format!("--bind {resolved} {resolved}")),
            "{args}"
        );
    }

    #[test]
    fn seatbelt_pins_deny_the_folder_itself_and_not_what_is_inside() {
        assert_eq!(
            seatbelt_pins(&["/r/.git/worktrees/a".into()]),
            "(deny file-write* (literal \"/r/.git/worktrees/a\"))"
        );
        assert_eq!(seatbelt_pins(&[]), "");
    }

    #[test]
    fn seatbelt_denies_writes_under_guarded_folders_except_the_workspace_inside() {
        let writable = vec![
            "/Users/me".to_string(),
            "/Users/me/data/workspaces/p".to_string(),
        ];
        let guards = Guards {
            folders: vec![PathBuf::from("/Users/me/data")],
            open: vec![PathBuf::from("/Users/me/data/workspaces")],
        };
        let profile = seatbelt_profile(&writable, &[], &guards, &[], &[], true);
        let deny = profile
            .find("(deny file-write* file-link (subpath \"/Users/me/data\"))")
            .expect(&profile);
        let allow = profile
            .find("(allow file-write* (subpath \"/Users/me/data/workspaces/p\"))")
            .expect(&profile);
        assert!(deny < allow, "{profile}");
    }

    #[test]
    fn seatbelt_also_denies_writing_linking_and_renaming_away_a_hidden_path() {
        let hidden = [
            Mask::file("/Users/me/data/daemon.json"),
            Mask::dir("/Users/me/data/ipc"),
        ];
        let profile = seatbelt_profile(
            &["/Users/me".into()],
            &[],
            &Guards::default(),
            &hidden,
            &[],
            true,
        );
        for filter in [
            "(literal \"/Users/me/data/daemon.json\")",
            "(subpath \"/Users/me/data/ipc\")",
        ] {
            for operation in ["file-read*", "file-write*", "file-link"] {
                assert!(
                    profile.contains(&format!("(deny {operation} {filter})")),
                    "{operation} {filter}: {profile}"
                );
            }
        }
        // The folders around them cannot be renamed away, but the root cannot be named.
        assert!(
            profile.contains("(deny file-write-unlink (literal \"/Users/me/data\"))"),
            "{profile}"
        );
        assert!(
            profile.contains("(deny file-write-unlink (literal \"/Users/me\"))"),
            "{profile}"
        );
        assert!(!profile.contains("(literal \"/\"))"), "{profile}");
    }

    fn container(roots: &[&str], grants: &[(&str, bool)], hidden: &[Mask]) -> String {
        let roots: Vec<&Path> = roots.iter().map(Path::new).collect();
        let grants: Vec<GrantedPath> = grants
            .iter()
            .map(|(path, writable)| GrantedPath {
                path: (*path).into(),
                writable: *writable,
            })
            .collect();
        container_args_guarding(
            &roots,
            &grants,
            "img",
            true,
            "x",
            false,
            &home_guards(),
            hidden,
            &[],
        )
        .join(" ")
    }

    fn daemon_hidden() -> Vec<Mask> {
        vec![
            Mask::file("/home/me/.local/share/imperium/daemon.json"),
            Mask::dir("/home/me/.local/share/imperium/ipc"),
            Mask::dir("/home/me/.local/share/imperium/remotes"),
        ]
    }

    #[test]
    fn a_container_never_mounts_the_daemons_folders_inside_a_mounted_one() {
        let args = container(&["/home/me"], &[], &daemon_hidden());
        assert!(args.contains("-v /home/me:/workspace -"), "{args}");
        assert!(
            args.contains("--tmpfs /workspace/.config/imperium"),
            "{args}"
        );
        assert!(
            args.contains("--tmpfs /workspace/.local/share/imperium"),
            "{args}"
        );
        // The hidden paths are inside the covered folder: no second mount of them.
        assert!(!args.contains("daemon.json"), "{args}");
        assert!(!args.contains("/ipc"), "{args}");
        // The default workspace is inside `<data>`: nothing around it is mounted, so no cover.
        let inside = container(
            &["/home/me/.local/share/imperium/workspaces/p"],
            &[],
            &daemon_hidden(),
        );
        assert!(!inside.contains("--tmpfs"), "{inside}");
        assert!(
            inside.contains("-v /home/me/.local/share/imperium/workspaces/p:/workspace -"),
            "{inside}"
        );
    }

    #[test]
    fn a_mount_that_is_the_data_folder_hides_the_credentials_in_it() {
        let data = "/home/me/.local/share/imperium";
        let args = container(&["/p"], &[(data, true)], &daemon_hidden());
        assert!(args.contains(&format!("-v {data}:{data}:ro")), "{args}");
        assert!(
            args.contains(&format!("-v /dev/null:{data}/daemon.json:ro")),
            "{args}"
        );
        assert!(args.contains(&format!("--tmpfs {data}/ipc")), "{args}");
        assert!(args.contains(&format!("--tmpfs {data}/remotes")), "{args}");
        // A folder in `<data>` the daemon acts on, and one in `<config>`, are read-only.
        for inside in [
            "/home/me/.local/share/imperium/sessions",
            "/home/me/.config/imperium/sub",
        ] {
            let args = container(&["/p"], &[(inside, true)], &daemon_hidden());
            assert!(args.contains(&format!("-v {inside}:{inside}:ro")), "{args}");
        }
        // A grant under the workspaces root stays writable.
        let workspace = "/home/me/.local/share/imperium/workspaces/env/sessions/1";
        let args = container(&["/p"], &[(workspace, true)], &daemon_hidden());
        assert!(
            args.contains(&format!("-v {workspace}:{workspace} -")),
            "{args}"
        );
    }

    #[test]
    fn only_a_read_grant_on_a_sessions_own_folder_reopens_a_hidden_folder() {
        let data = tempfile::tempdir().unwrap();
        let data_dir = std::fs::canonicalize(data.path()).unwrap();
        let attachments = data_dir.join("attachments");
        let own = attachments.join("1");
        let deeper = own.join("deeper");
        let written = attachments.join("2");
        let tls = data_dir.join("tls");
        for folder in [&deeper, &written, &tls] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(attachments.join("loose"), "x").unwrap();
        reopen_read_grants_under([attachments.clone()]);
        let grant = |path: &Path, writable| GrantedPath {
            path: path.to_path_buf(),
            writable,
        };
        let grants = [
            grant(&own, false),
            grant(&deeper, false),
            grant(&written, true),
            grant(&tls, false),
            grant(&attachments, false),
            grant(&data_dir, false),
            grant(&attachments.join("loose"), false),
        ];
        let reopened = reopened_grants(&grants);
        forget_daemon_paths([attachments]);
        assert_eq!(reopened, std::slice::from_ref(&own));

        let shown = own.display().to_string();
        assert_eq!(
            bwrap_reopen(&reopened),
            ["--ro-bind".to_string(), shown.clone(), shown]
        );
        let rules = seatbelt_reopen(&["/data/attachments/1".into()]);
        assert_eq!(
            rules,
            "(allow file-read-metadata (literal \"/data/attachments\"))\
             (allow file-read* (subpath \"/data/attachments/1\"))"
        );
    }

    #[test]
    fn a_container_mounts_the_sessions_own_folder_read_only_though_its_parent_is_hidden() {
        let hidden = [Mask::dir("/data/attachments")];
        let grants = ["/data/attachments/1", "/data/attachments/2"].map(|path| GrantedPath {
            path: path.into(),
            writable: false,
        });
        let args = container_args_guarding(
            &[Path::new("/p")],
            &grants,
            "img",
            true,
            "x",
            false,
            &Guards::default(),
            &hidden,
            &["/data/attachments/1".into()],
        )
        .join(" ");
        assert!(
            args.contains("-v /data/attachments/1:/data/attachments/1:ro"),
            "{args}"
        );
        assert!(args.contains("--tmpfs /data/attachments/2"), "{args}");
    }

    /// A session's scope store and the daemon's keys: neither is among a container's mounts, not
    /// even for a session granted one, and such a grant reopens nothing in the OS tier.
    #[test]
    fn a_scope_store_and_the_keys_are_never_mounted_or_reopened() {
        let data = tempfile::tempdir().unwrap();
        let data = std::fs::canonicalize(data.path()).unwrap();
        let sessions = data.join("sessions");
        let (store, results) = (sessions.join("a.scopes"), sessions.join("a.results"));
        let keys = data.join("keys");
        for folder in [&store, &results, &keys] {
            std::fs::create_dir_all(folder).unwrap();
        }
        imperium_policy::permissions::refuse_access_with(
            &sessions.join("*.scopes"),
            imperium_policy::permissions::SCOPE_STORE_ADVICE,
        );
        reopen_read_grants_under([sessions.clone()]);
        let grants = [&store, &results, &keys].map(|path| GrantedPath {
            path: path.clone(),
            writable: false,
        });
        let reopened = reopened_grants(&grants);
        forget_daemon_paths([sessions]);
        assert_eq!(reopened, std::slice::from_ref(&results));
    }

    #[test]
    fn a_container_mounts_a_sessions_results_and_not_its_scope_store_or_the_keys() {
        let hidden = [Mask::dir("/data/sessions"), Mask::dir("/data/keys")];
        let (store, results) = ("/data/sessions/a.scopes", "/data/sessions/a.results");
        let grants = [store, results, "/data/keys"].map(|path| GrantedPath {
            path: path.into(),
            writable: false,
        });
        let args = container_args_guarding(
            &[Path::new("/p")],
            &grants,
            "img",
            true,
            "x",
            false,
            &Guards::default(),
            &hidden,
            &[results.into()],
        )
        .join(" ");
        assert!(
            args.contains(&format!("-v {results}:{results}:ro")),
            "{args}"
        );
        for never in [store, "/data/keys"] {
            assert!(!args.contains(&format!("-v {never}")), "{never}: {args}");
        }
    }

    #[test]
    fn a_grant_inside_a_hidden_folder_is_an_empty_folder_and_no_mount_point_repeats() {
        let remotes = "/home/me/.local/share/imperium/remotes";
        // The grant is the hidden folder, and the mount around it would cover it again.
        let args = container(&["/home/me"], &[(remotes, true)], &daemon_hidden());
        assert!(!args.contains(&format!("-v {remotes}")), "{args}");
        assert_eq!(
            args.matches(&format!("--tmpfs {remotes}")).count(),
            1,
            "{args}"
        );
        // A grant equal to a guard, with a mount around it: every target is used once.
        let config = "/home/me/.config/imperium";
        let args = container(&["/home/me"], &[(config, true)], &daemon_hidden());
        let targets: Vec<&str> = args
            .split(' ')
            .filter(|word| word.starts_with("/workspace") || word.starts_with(config))
            .collect();
        let mut unique = targets.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(targets.len(), unique.len(), "{args}");
    }

    /// Runs only when `IMPERIUM_TEST_CONTAINER_IMAGE` names an image already present locally: a
    /// real container starts, though a grant equals a guarded folder inside the workspace (a
    /// duplicate mount point would be refused), and sees none of the daemon's files.
    #[tokio::test]
    async fn a_real_container_starts_and_hides_the_daemons_files() {
        let Ok(image) = std::env::var("IMPERIUM_TEST_CONTAINER_IMAGE") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("ipc")).unwrap();
        std::fs::write(data.join("daemon.json"), "TOKEN-THE-CONTAINER-MUST-NOT-SEE").unwrap();
        std::fs::write(dir.path().join("inside.txt"), "visible").unwrap();
        guard_from_commands([data.clone()]);
        hide_from_os_sandbox([data.join("daemon.json"), data.join("ipc")]);
        let sandbox = Sandbox::Container {
            runtime: "docker".into(),
            image,
            network: false,
        };
        let grants = [GrantedPath {
            path: data.clone(),
            writable: true,
        }];
        let output = sandbox
            .command(
                &[dir.path()],
                &grants,
                "cat inside.txt; cat data/daemon.json; ls data/ipc; echo started",
            )
            .unwrap()
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("visible") && stdout.contains("started"),
            "{stdout}"
        );
        assert!(
            !stdout.contains("TOKEN-THE-CONTAINER-MUST-NOT-SEE"),
            "{stdout}"
        );
    }

    #[test]
    fn folders_around_the_daemons_are_mount_points_so_they_cannot_be_renamed() {
        let writable = vec!["/home/me".to_string()];
        let hidden = [Mask::file("/home/me/.local/share/imperium/daemon.json")];
        let args = bwrap_args(&writable, &[], &home_guards(), &hidden, "/home/me", true).join(" ");
        let share = args
            .find("--bind /home/me/.local/share /home/me/.local/share")
            .expect(&args);
        let local = args
            .find("--bind /home/me/.local /home/me/.local")
            .expect(&args);
        let config = args
            .find("--bind /home/me/.config /home/me/.config")
            .expect(&args);
        let first_guard = args.find("--ro-bind /home/me/.config/imperium").unwrap();
        // Outermost first, after the writable bind and before the guards.
        assert!(local < share, "{args}");
        assert!(
            args.find("--bind /home/me /home/me").unwrap() < local,
            "{args}"
        );
        assert!(share < first_guard && config < first_guard, "{args}");
        // The writable path itself is not bound twice, and a path outside it adds nothing.
        assert_eq!(
            args.matches("--bind /home/me /home/me").count(),
            1,
            "{args}"
        );
        let outside = bwrap_args(
            &["/work".to_string()],
            &[],
            &home_guards(),
            &hidden,
            "/work",
            true,
        )
        .join(" ");
        assert!(!outside.contains("--bind /home/me/.local"), "{outside}");
    }

    /// The tiers whose commands can be built here (the OS tier is not available on Windows, nor
    /// where its sandbox program is not installed at a fixed system path).
    fn tiers() -> Vec<Sandbox> {
        let mut tiers = vec![Sandbox::Container {
            runtime: "docker".into(),
            image: "img".into(),
            network: true,
        }];
        #[cfg(target_os = "linux")]
        let os_tier = imperium_sandbox::bubblewrap_program().is_some();
        #[cfg(target_os = "macos")]
        let os_tier = imperium_sandbox::trusted_program(&SANDBOX_EXEC_PATHS).is_some();
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let os_tier = false;
        if os_tier {
            tiers.push(Sandbox::Os { network: true });
        }
        tiers
    }

    #[test]
    fn a_command_is_refused_when_a_guarded_path_around_it_has_gone_missing() {
        let _only = MISSING.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("a").join("data");
        std::fs::create_dir_all(&data).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        guard_from_commands([data.clone()]);
        // Present: fine, in both tiers. A folder elsewhere is none of its concern.
        for sandbox in tiers() {
            assert!(
                sandbox
                    .named_command(&[dir.path()], &[], "x", None, false)
                    .is_ok()
            );
        }
        // The folder around it is renamed away, as `mv root/a root/z` would.
        std::fs::rename(dir.path().join("a"), dir.path().join("z")).unwrap();
        for sandbox in tiers() {
            let error = sandbox
                .named_command(&[dir.path()], &[], "x", None, false)
                .unwrap_err()
                .to_string();
            assert!(error.contains("is missing"), "{error}");
            assert!(error.contains("data"), "{error}");
            // Daemon-wide: a workspace elsewhere is refused too (a command moved the folder to
            // a place another session's folders contain).
            let elsewhere = sandbox
                .named_command(&[elsewhere.path()], &[], "x", None, false)
                .unwrap_err()
                .to_string();
            assert!(elsewhere.contains("is missing"), "{elsewhere}");
        }
        assert!(
            Sandbox::Policy
                .named_command(&[dir.path()], &[], "x", None, false)
                .is_ok()
        );
        // The pure check, with paths that never existed here.
        let present = [PathBuf::from("/h/.config/imperium")];
        assert_eq!(
            missing_among(&present),
            Some(PathBuf::from("/h/.config/imperium"))
        );
        assert_eq!(missing_among(&[dir.path().to_path_buf()]), None);
        // Put back (or forgotten), commands run again.
        forget_daemon_paths([data]);
        for sandbox in tiers() {
            assert!(
                sandbox
                    .named_command(&[dir.path()], &[], "x", None, false)
                    .is_ok()
            );
        }
    }

    /// Tests that leave a registered path missing for a while refuse every command in the process;
    /// they, and the ones that expect commands to run, take this lock.
    static MISSING: Mutex<()> = Mutex::new(());

    #[test]
    fn a_guard_that_cannot_be_created_refuses_commands() {
        let _only = MISSING.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        // The parent is a file, so the folder cannot be made.
        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, "x").unwrap();
        let guard = file.join("imperium");
        guard_from_commands([guard.clone()]);
        assert!(!guard.exists());
        for sandbox in tiers() {
            let error = sandbox
                .named_command(&[dir.path()], &[], "x", None, false)
                .unwrap_err()
                .to_string();
            assert!(error.contains("is missing"), "{error}");
        }
        forget_daemon_paths([guard]);
        for sandbox in tiers() {
            assert!(
                sandbox
                    .named_command(&[dir.path()], &[], "x", None, false)
                    .is_ok()
            );
        }
    }

    #[test]
    fn a_guard_for_a_folder_that_does_not_exist_makes_it() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(".config").join("imperium");
        guard_from_commands([config.clone()]);
        assert!(config.is_dir());
        assert!(current_guards().folders.contains(&config));
        forget_daemon_paths([config]);
    }

    #[test]
    fn labels_name_the_tier() {
        assert_eq!(Sandbox::Policy.label(), "tier 0 · folder policy");
        assert_eq!(
            Sandbox::Os { network: false }.label(),
            "tier 1 · OS sandbox, no network"
        );
        let container = Sandbox::Container {
            runtime: "docker".into(),
            image: "ubuntu:24.04".into(),
            network: true,
        };
        assert_eq!(container.label(), "tier 2 · container ubuntu:24.04");
    }

    /// Runs only when `IMPERIUM_TEST_CONTAINER_IMAGE` names an image already present locally.
    #[tokio::test]
    async fn a_container_sees_the_workspace_and_nothing_else() {
        let Ok(image) = std::env::var("IMPERIUM_TEST_CONTAINER_IMAGE") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("inside.txt"), "visible").unwrap();
        let sandbox = Sandbox::Container {
            runtime: "docker".into(),
            image,
            network: false,
        };
        let output = sandbox
            .command(
                &[dir.path()],
                &[],
                "cat inside.txt && echo made > out.txt && pwd",
            )
            .unwrap()
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("visible") && stdout.contains("/workspace"),
            "{stdout}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt"))
                .unwrap()
                .trim(),
            "made"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_os_tier_never_finds_its_sandbox_program_through_path() {
        let root = Path::new("/");
        match os_command(root, &[], &[], &[], &[], "true", true, Vec::new(), &[]) {
            Ok(process) => {
                let program = Path::new(process.as_std().get_program());
                assert!(program.is_absolute(), "{program:?}");
                let fixed = imperium_sandbox::BWRAP_FIXED_PATHS
                    .iter()
                    .chain(&SANDBOX_EXEC_PATHS)
                    .any(|path| {
                        std::fs::canonicalize(path).is_ok_and(|resolved| resolved == program)
                    });
                assert!(fixed, "{program:?}");
            }
            Err(error) => {
                let error = error.to_string();
                assert!(
                    error.contains("bwrap") || error.contains("sandbox-exec"),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn a_command_inherits_no_variable_naming_the_desktop_session() {
        let names = [
            "PATH",
            "SSH_AUTH_SOCK",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "GPG_AGENT_INFO",
            "XDG_RUNTIME_DIR",
            "TERM",
        ]
        .map(OsString::from);
        let removed = daemon_env_names(names);
        assert_eq!(removed.len(), 6, "{removed:?}");
        assert!(!removed.iter().any(|name| name == "PATH" || name == "TERM"));
    }

    #[test]
    fn the_projects_own_configuration_is_never_writable_in_the_os_tier() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".claude")).unwrap();
        std::fs::write(dir.path().join(".mcp.json"), "{}").unwrap();
        let found = project_config_paths(&[dir.path()]);
        assert_eq!(
            found,
            vec![dir.path().join(".claude"), dir.path().join(".mcp.json")]
        );
        // Seatbelt: every name, existing or not, in any case, under each writable folder.
        let profile = seatbelt_profile(
            &["/Users/me/my.project".into()],
            &[],
            &Guards::default(),
            &[],
            &[],
            true,
        );
        let rule = project_config_rule("/Users/me/my.project");
        assert!(profile.contains(&rule), "{profile}");
        assert!(
            rule.starts_with(
                r#"(deny file-write* file-link (regex #"^/Users/me/my\.project/(.*/)?("#
            ),
            "{rule}"
        );
        assert!(rule.contains(r"\.[cC][lL][aA][uU][dD][eE]|"), "{rule}");
        assert!(rule.contains(r"\.[mM][cC][pP]\.[jJ][sS][oO][nN]"), "{rule}");
        assert!(
            rule.contains(r"\.[iI][mM][pP][eE][rR][iI][uU][mM]|"),
            "{rule}"
        );
        assert!(rule.ends_with(r#")(/|$)"))"#), "{rule}");
        // After the writable folders are allowed, so the allow does not win over it.
        assert!(profile.find("(allow file-write*").unwrap() < profile.find(&rule).unwrap());
    }

    /// A hard link to a guarded or project-config file is denied in Seatbelt (it would be another,
    /// writable name for it), and the config rule covers any depth, not only the folder's own.
    #[test]
    fn seatbelt_denies_links_to_guarded_files_and_config_at_any_depth() {
        let writable = vec!["/Users/me/ws".to_string()];
        let guards = Guards {
            folders: vec![PathBuf::from("/Users/me/ws/plugins")],
            open: Vec::new(),
        };
        let profile = seatbelt_profile(&writable, &[], &guards, &[], &[], true);
        assert!(
            profile.contains("(deny file-write* file-link (subpath \"/Users/me/ws/plugins\"))"),
            "{profile}"
        );
        let rule = project_config_rule("/Users/me/ws");
        assert!(
            rule.starts_with("(deny file-write* file-link (regex"),
            "{rule}"
        );
        assert!(rule.contains("/(.*/)?("), "{rule}");
    }

    /// The container tier mounts the project's own configuration read-only inside a writable
    /// folder, as the other tiers do.
    #[test]
    fn the_container_tier_mounts_project_config_read_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".claude")).unwrap();
        std::fs::write(dir.path().join(".mcp.json"), "{}").unwrap();
        let args = container_args(&[dir.path()], &[], "img", true, "x", false).join(" ");
        let shown = dir.path().display().to_string();
        assert!(
            args.contains(&format!("-v {shown}/.claude:/workspace/.claude:ro")),
            "{args}"
        );
        assert!(
            args.contains(&format!("-v {shown}/.mcp.json:/workspace/.mcp.json:ro")),
            "{args}"
        );
        assert!(!args.contains(".imperium"), "{args}");
        // Read-only already: no second mount.
        let args = container_args(&[dir.path()], &[], "img", true, "x", true).join(" ");
        assert!(!args.contains("/.claude:"), "{args}");
    }

    /// A symlinked config entry cannot be bound read-only (the bind lands on its target, so the
    /// link itself could be replaced): the OS tier refuses commands there instead.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_symlinked_project_config_entry_refuses_os_tier_commands() {
        let _only = MISSING.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), dir.path().join(".claude")).unwrap();
        assert_eq!(
            linked_config(&[dir.path()]),
            Some(dir.path().join(".claude"))
        );
        let error = Sandbox::Os { network: false }
            .named_command(&[dir.path()], &[], "x", None, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("symbolic link"), "{error}");
        let container = Sandbox::Container {
            runtime: "docker".into(),
            image: "img".into(),
            network: false,
        };
        let error = container
            .named_command(&[dir.path()], &[], "x", None, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("symbolic link"), "{error}");
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(linked_config(&[plain.path()]), None);
    }

    #[test]
    fn bwrap_leaves_no_controlling_terminal() {
        let args = bwrap_args(&["/p".into()], &[], &Guards::default(), &[], "/p", true);
        assert!(args.iter().any(|arg| arg == "--new-session"), "{args:?}");
    }

    /// A plugin folder that cannot be made is neither guarded nor recorded as required.
    #[test]
    fn a_folder_that_cannot_be_made_is_left_unguarded_when_asked() {
        let _only = MISSING.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, "x").unwrap();
        let broken = file.join("plugins");
        let unmade = guard_from_commands_if_made([broken.clone()]);
        assert_eq!(unmade, vec![broken.clone()]);
        assert!(!current_guards().folders.contains(&broken));
        for sandbox in tiers() {
            assert!(
                sandbox
                    .named_command(&[dir.path()], &[], "x", None, false)
                    .is_ok()
            );
        }
    }

    #[test]
    fn seatbelt_denies_the_services_that_start_processes_outside_it() {
        let profile = seatbelt_profile(&["/p".into()], &[], &Guards::default(), &[], &[], true);
        for rule in [
            "(global-name \"com.apple.coreservices.launchservicesd\")",
            "(global-name \"com.apple.coreservices.appleevents\")",
            "(global-name-regex #\"^com\\.apple\\.lsd\\.\")",
            "(deny appleevent-send)",
            "(deny lsopen)",
            "(deny job-creation)",
            "(literal \"/usr/bin/osascript\")",
            "(literal \"/bin/launchctl\")",
            "(literal \"/usr/bin/open\")",
            "(remote unix-socket (regex #\"^/private/tmp/com\\.apple\\.launchd\\.\"))",
        ] {
            assert!(profile.contains(rule), "{rule} missing from {profile}");
        }
        // The denials come after every allow, so none of those wins over them.
        let denied = profile.find("(deny mach-lookup").unwrap();
        assert!(profile.rfind("(allow").unwrap() < denied, "{profile}");
        for allow in [
            "(allow mach-lookup",
            "(allow appleevent-send",
            "(allow process-exec",
        ] {
            assert!(!profile.contains(allow), "{profile}");
        }
    }

    /// A backend that records the spec it was asked to confine and builds a marker command.
    struct Recording(Mutex<Vec<imperium_sandbox::SandboxSpec>>);

    impl imperium_sandbox::Backend for Recording {
        fn name(&self) -> &'static str {
            "recording"
        }

        fn probe(&self) -> imperium_sandbox::Probe {
            imperium_sandbox::Probe::Available {
                backend: "recording".into(),
                version: None,
            }
        }

        fn command(
            &self,
            spec: &imperium_sandbox::SandboxSpec,
        ) -> Result<std::process::Command, imperium_sandbox::SandboxError> {
            self.0.lock().unwrap().push(spec.clone());
            Ok(std::process::Command::new("confined-marker"))
        }
    }

    fn throwaway_workspace(
        copy: &Path,
        backend: Arc<Recording>,
    ) -> (crate::Workspace, imperium_sandbox::RunPaths) {
        let run = imperium_sandbox::RunPaths {
            folder: copy.parent().unwrap().to_path_buf(),
            workspace: copy.to_path_buf(),
            home: copy.parent().unwrap().join("home"),
            tmp: copy.parent().unwrap().join("tmp"),
        };
        let tier = Throwaway::new(
            backend,
            run.clone(),
            vec![("PATH".into(), "/usr/bin".into())],
            false,
            Vec::new(),
            1 << 20,
        );
        let workspace = crate::Workspace::new(copy)
            .unwrap()
            .without_host_processes()
            .with_sandbox(Sandbox::Throwaway(tier));
        (workspace, run)
    }

    /// A workspace without host processes runs commands only through its throwaway tier: the
    /// backend confines each one (in the copy, with the run's environment and no network), and
    /// a folder outside the copy or a read-only mount is refused, never run unconfined.
    #[test]
    fn the_throwaway_tier_confines_every_command_to_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("workspace");
        std::fs::create_dir(&copy).unwrap();
        let backend = Arc::new(Recording(Mutex::new(Vec::new())));
        let (workspace, run) = throwaway_workspace(&copy, Arc::clone(&backend));
        assert!(!workspace.host_processes_allowed());
        check_commands(&workspace).unwrap();
        let (process, _) = Sandbox::workspace_command(&workspace, "ls", None, &[]).unwrap();
        assert_eq!(process.as_std().get_program(), "confined-marker");
        let specs = backend.0.lock().unwrap().clone();
        assert_eq!(specs.len(), 1);
        assert_eq!(
            specs[0].program,
            if cfg!(windows) { "cmd.exe" } else { "/bin/sh" }
        );
        let args: &[&str] = if cfg!(windows) {
            &["/D", "/C", "ls"]
        } else {
            &["-c", "ls"]
        };
        assert_eq!(specs[0].args, args);
        assert_eq!(specs[0].run.folder, run.folder);
        assert!(!specs[0].network);
        assert_eq!(specs[0].env, vec![("PATH".into(), "/usr/bin".into())]);

        let Sandbox::Throwaway(tier) = workspace.sandbox().clone() else {
            unreachable!()
        };
        let outside = tempfile::tempdir().unwrap();
        let refused = Sandbox::Throwaway(tier.clone())
            .command(&[outside.path()], &[], "ls")
            .unwrap_err();
        assert!(refused.to_string().contains("not inside"), "{refused}");
        let read_only = Sandbox::Throwaway(tier)
            .named_command(&[copy.as_path()], &[], "ls", None, true)
            .unwrap_err();
        assert!(read_only.to_string().contains("read-only"), "{read_only}");
        assert_eq!(
            backend.0.lock().unwrap().len(),
            1,
            "a refused command was built"
        );
    }

    /// Without the throwaway tier, a workspace without host processes still refuses commands.
    #[test]
    fn no_throwaway_tier_still_refuses_commands() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = crate::Workspace::new(dir.path())
            .unwrap()
            .without_host_processes();
        assert!(check_commands(&workspace).is_err());
        assert!(Sandbox::workspace_command(&workspace, "ls", None, &[]).is_err());
    }
}
