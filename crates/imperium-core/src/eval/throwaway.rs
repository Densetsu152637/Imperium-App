//! A headless run's throwaway sandbox (docs/05-tools-and-isolation.md#the-throwaway-sandbox): the
//! run folder with its copy of the workspace, made when the session is, read back (and applied
//! when asked) when the root's turn ends, and deleted with the session.
//!
//! The run works in the copy whether or not this machine can confine a command, so the caller's
//! workspace is never the session's. It fails closed: with no backend every command is refused
//! ([`NoBackend`]), `--sandbox require` refuses the run before any model call, and a refused
//! workspace or a copy that cannot be made refuses the run. The run folder is a
//! [`imperium_sandbox::Run`], which deletes itself when dropped, so a session that goes any way
//! (deleted, its client gone, the daemon's deadline) takes the folder with it; a daemon that is
//! killed leaves a folder whose lock is free, which the next run's [`imperium_sandbox::sweep`]
//! removes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use imperium_protocol::methods::{
    EvalSandbox, EvalSandboxChange, EvalSandboxLimit, EvalSandboxMode, EvalSandboxOptions,
    EvalSandboxPath,
};
use imperium_sandbox::{
    Backend, Bubblewrap, CopyOptions, CopyReport, DISK_POLL_INTERVAL, DiskLimit, DiskWatcher,
    EnvSpec, FinishOptions, Finished, HostPaths, Manifest, PrepareOptions, Prepared, Probe,
    ProbeReason, Run, RunRoot, SandboxError, SandboxSpec, Seatbelt, build_environment,
    default_path_dirs, folder_size, sweep,
};
use imperium_tools::Throwaway;

/// `--sandbox-max-copy-mb` when unset.
const DEFAULT_MAX_COPY_MB: u64 = 2048;

/// `--sandbox-disk-mb` when unset.
const DEFAULT_DISK_MB: u64 = 4096;

const MIB: u64 = 1 << 20;

/// What `--sandbox none` says.
const NONE_ASKED: &str = "the run asked for no sandbox (--sandbox none)";

/// The backend of a machine that has none: a run still gets its copy, and every command in it is
/// refused with the reason, never started unconfined.
struct NoBackend(String);

impl Backend for NoBackend {
    fn name(&self) -> &'static str {
        "no backend"
    }

    fn probe(&self) -> Probe {
        Probe::Unavailable(ProbeReason::Other(self.0.clone()))
    }

    fn command(&self, _spec: &SandboxSpec) -> Result<std::process::Command, SandboxError> {
        Err(SandboxError::Invalid(format!(
            "Commands run only in a throwaway sandbox, and none is available here: {}",
            self.0
        )))
    }
}

/// The first argument of the daemon's program when it is the AppContainer's launcher.
const LAUNCH_SUBCOMMAND: &str = "sandbox-launch";

/// The program the AppContainer's commands start through, and the arguments that lead it there.
static LAUNCHER: OnceLock<(PathBuf, Vec<OsString>)> = OnceLock::new();

/// Names the program that starts AppContainer commands on Windows: one that hands the arguments
/// after `args` to [`imperium_sandbox::run_if_launcher`]. Only the first call counts. For a
/// program that serves the daemon without [`run_sandbox_launcher_if_asked`] (a test binary);
/// while neither has been called, Windows runs refuse every command.
pub fn set_sandbox_launcher(program: PathBuf, args: Vec<OsString>) {
    let _ = LAUNCHER.set((program, args));
}

/// The hidden `sandbox-launch` subcommand: on Windows each command of a throwaway sandbox starts
/// through the daemon's own program. Call it first thing in `main`, before a runtime, logging or
/// configuration exist. It never returns when asked to launch; otherwise it records that this
/// program can be the launcher.
pub fn run_sandbox_launcher_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|argument| argument == LAUNCH_SUBCOMMAND)
    {
        #[cfg(windows)]
        if let Some(code) = imperium_sandbox::run_if_launcher(&args.collect::<Vec<_>>()) {
            std::process::exit(code);
        }
        // Asked for by hand: never carry on as the daemon.
        std::process::exit(125);
    }
    if cfg!(windows)
        && let Ok(program) = std::env::current_exe()
    {
        set_sandbox_launcher(program, vec![LAUNCH_SUBCOMMAND.into()]);
    }
}

/// The backend this machine has for throwaway runs, chosen by OS: bubblewrap on Linux, Seatbelt on
/// macOS, the AppContainer on Windows ([`NoBackend`] anywhere else) and where their folders go. An
/// error: there is nowhere to keep one. A bubblewrap found inside `untrusted` (the caller's
/// workspace) is never run.
pub(crate) fn backend(untrusted: Option<&Path>) -> Result<(Arc<dyn Backend>, RunRoot), String> {
    let Some(root) = RunRoot::default_path().map(RunRoot::new) else {
        return Err("no cache folder to keep run folders in".into());
    };
    let backend: Arc<dyn Backend> = if cfg!(target_os = "linux") {
        let untrusted: Vec<&Path> = untrusted.into_iter().collect();
        Arc::new(Bubblewrap::discover_excluding(root.clone(), &untrusted))
    } else if cfg!(target_os = "macos") {
        Arc::new(Seatbelt::discover(root.clone()))
    } else {
        other_backend(&root)
    };
    Ok((backend, root))
}

#[cfg(windows)]
fn other_backend(root: &RunRoot) -> Arc<dyn Backend> {
    match LAUNCHER.get() {
        Some(launcher) => Arc::new(imperium_sandbox::AppContainer::new(
            root.clone(),
            launcher.clone(),
        )),
        None => Arc::new(NoBackend(
            "this program cannot start AppContainer commands".into(),
        )),
    }
}

#[cfg(not(windows))]
fn other_backend(_root: &RunRoot) -> Arc<dyn Backend> {
    Arc::new(NoBackend(format!(
        "no throwaway sandbox backend on {}",
        std::env::consts::OS
    )))
}

/// The `sandbox` block of a run that has not been made, from the backend's probe: available
/// (and which), or why not.
pub(crate) fn status(
    mode: EvalSandboxMode,
    backend: Result<&dyn Backend, &str>,
) -> (EvalSandbox, bool) {
    if mode == EvalSandboxMode::None {
        return (EvalSandbox::unavailable(mode, NONE_ASKED), false);
    }
    match backend {
        Err(reason) => (EvalSandbox::unavailable(mode, reason), false),
        Ok(backend) => match backend.probe() {
            Probe::Unavailable(reason) => {
                (EvalSandbox::unavailable(mode, reason.to_string()), false)
            }
            Probe::Available { backend, version } => {
                let mut status = EvalSandbox::unavailable(mode, "");
                status.available = true;
                status.reason = None;
                status.backend = Some(backend);
                status.backend_version = version;
                (status, true)
            }
        },
    }
}

/// A run's throwaway sandbox, from its making to its end.
#[derive(Default)]
pub(crate) struct State {
    /// The `sandbox` block: set when the session is made, completed at the end.
    status: Option<EvalSandbox>,
    /// The caller's workspace the copy was made from (none for a run in Home).
    original: Option<PathBuf>,
    /// The run folder with its copy, until the run ends or the session goes.
    prepared: Option<Prepared>,
    /// What the session's commands are built with.
    tier: Option<Throwaway>,
    /// The most the run folder may hold, as the poll counts it.
    disk_total: Option<u64>,
    /// Polls the run folder's size while the session lives.
    watcher: Option<DiskWatcher>,
    /// The run folder grew past its cap.
    limited: Arc<Mutex<Option<DiskLimit>>>,
    /// Write the changes back at the end.
    apply: bool,
    finished: bool,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("status", &self.status)
            .field(
                "run",
                &self
                    .prepared
                    .as_ref()
                    .map(|prepared| prepared.run.paths().folder.clone()),
            )
            .field("tier", &self.tier)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

/// What a run is made from besides its options.
pub(crate) struct Making<'a> {
    pub mode: EvalSandboxMode,
    pub options: &'a EvalSandboxOptions,
    /// The caller's workspace (`--workspace`); none for a run in Home, whose copy starts empty.
    pub workspace: Option<&'a Path>,
    /// The daemon's `<config>` and `<data>`, never granted nor copied.
    pub config: PathBuf,
    pub data: PathBuf,
}

impl State {
    /// Makes the run: probes `backend`, checks the workspace and the grants, copies the
    /// workspace and builds the commands' tier. Without a backend the copy is made all the same
    /// and the tier refuses every command. `Ok(None)` only for `--sandbox none`. An error refuses
    /// the run itself: a workspace or grant that must not be used, a copy past its cap, a refused
    /// variable, nowhere to keep the copy, or no backend under `--sandbox require`.
    pub(crate) fn make(
        &mut self,
        making: &Making<'_>,
        backend: Result<(Arc<dyn Backend>, RunRoot), String>,
    ) -> Result<Option<Throwaway>, String> {
        let (status, available) = status(
            making.mode,
            backend
                .as_ref()
                .map(|(backend, _)| backend.as_ref())
                .map_err(String::as_str),
        );
        if making.mode == EvalSandboxMode::None {
            self.status = Some(status);
            return Ok(None);
        }
        let reason = status.reason.clone().unwrap_or_default();
        if !available && making.mode == EvalSandboxMode::Require {
            self.status = Some(status);
            return Err(format!(
                "the run requires a throwaway sandbox (--sandbox require), and none is \
                 available here: {reason}"
            ));
        }
        let (backend, root) =
            backend.map_err(|error| format!("the throwaway sandbox was not made: {error}"))?;
        // A backend whose probe failed is not asked for a command either.
        let backend: Arc<dyn Backend> = if available {
            backend
        } else {
            Arc::new(NoBackend(reason))
        };
        let network = available && making.options.network;
        let options = making.options;
        // Run folders a killed daemon left behind (their lock is free) go first.
        let _ = sweep(&root);
        let host = HostPaths::from_environment(
            making.config.clone(),
            making.data.clone(),
            root.path().to_path_buf(),
        );
        let read_grants: Vec<PathBuf> = options.read.iter().map(PathBuf::from).collect();
        let prepared = match making.workspace {
            Some(workspace) => imperium_sandbox::prepare(&PrepareOptions {
                host,
                workspace: workspace.to_path_buf(),
                root,
                copy: CopyOptions {
                    max_bytes: options
                        .max_copy_mb
                        .unwrap_or(DEFAULT_MAX_COPY_MB)
                        .saturating_mul(MIB),
                    exclude: options.exclude.clone(),
                    include_secret: options.include_secret.iter().map(PathBuf::from).collect(),
                    open_hook: None,
                },
                read_grants,
            })
            .map_err(|error| format!("the throwaway sandbox was not made: {error}"))?,
            None => empty_run(&host, &root, &read_grants)
                .map_err(|error| format!("the throwaway sandbox was not made: {error}"))?,
        };
        let paths = prepared.run.paths().clone();
        let mut path_dirs = default_path_dirs();
        for grant in &prepared.read_grants {
            let bin = grant.join("bin");
            path_dirs.push(if bin.is_dir() { bin } else { grant.clone() });
        }
        let names: Vec<String> = options.env.iter().map(|var| var.name.clone()).collect();
        // The values are the client's, never the daemon's own environment.
        let parent = |name: &str| {
            options
                .env
                .iter()
                .find(|var| var.name == name)
                .map(|var| OsString::from(&var.value))
        };
        let env = build_environment(
            &EnvSpec {
                path_dirs: &path_dirs,
                home: &paths.home,
                tmp: &paths.tmp,
                pass_through: &names,
                api_key_env: None,
            },
            &parent,
        )
        .map_err(|error| format!("the throwaway sandbox was not made: {error}"))?;
        // The poll counts the copy as it is laid out on disk, so the growth allowed is measured
        // the way it is polled.
        let start = folder_size(&paths.folder);
        if let Some(unreadable) = start.unreadable {
            return Err(format!(
                "the throwaway sandbox was not made: its run folder cannot be measured ({} is \
                 unreadable)",
                unreadable.display()
            ));
        }
        let disk_cap = options
            .disk_mb
            .unwrap_or(DEFAULT_DISK_MB)
            .saturating_mul(MIB);
        let tier = Throwaway::new(
            backend,
            paths,
            env,
            network,
            prepared.read_grants.clone(),
            disk_cap,
        );
        let mut status = status;
        status.network = network;
        status.copy_bytes = prepared.copy.copy_bytes;
        status.copy_files = prepared.copy.copy_files;
        status.excluded = prepared
            .copy
            .excluded
            .iter()
            .map(|excluded| EvalSandboxPath {
                path: excluded.path.clone(),
                reason: snake(&excluded.reason),
            })
            .collect();
        self.status = Some(status);
        self.apply = options.apply && making.workspace.is_some();
        self.original = making.workspace.map(Path::to_path_buf);
        self.disk_total = Some(start.bytes.saturating_add(disk_cap));
        self.prepared = Some(prepared);
        self.tier = Some(tier.clone());
        Ok(Some(tier))
    }

    /// The run's copy: the session's only folder.
    pub(crate) fn copy_folder(&self) -> Option<PathBuf> {
        self.tier
            .as_ref()
            .map(|tier| tier.workspace().to_path_buf())
    }

    /// The caller's workspace the copy was made from.
    pub(crate) fn original_folder(&self) -> Option<PathBuf> {
        self.original.clone()
    }

    /// What the session's commands are built with.
    pub(crate) fn tier(&self) -> Option<Throwaway> {
        self.tier.clone()
    }

    /// Starts polling the run folder's size; `on_exceeded` is called once, past the cap.
    pub(crate) fn watch_disk(&mut self, on_exceeded: impl FnOnce() + Send + 'static) {
        let (Some(prepared), Some(total), None) = (&self.prepared, self.disk_total, &self.watcher)
        else {
            return;
        };
        let limited = Arc::clone(&self.limited);
        self.watcher = Some(DiskWatcher::start(
            prepared.run.paths().folder.clone(),
            total,
            DISK_POLL_INTERVAL,
            move |limit| {
                *limited.lock().unwrap_or_else(PoisonError::into_inner) = Some(limit);
                on_exceeded();
            },
        ));
    }

    /// Whether the run has a copy not yet read back.
    pub(crate) fn pending(&self) -> bool {
        self.prepared.is_some() && !self.finished
    }

    /// Reads the copy's changes back, applies them when asked, and deletes the run folder. Once;
    /// the commands must have ended (their tree gone) before it is called.
    pub(crate) fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.watcher = None;
        let Some(prepared) = self.prepared.take() else {
            return;
        };
        let finished = prepared.finish(&FinishOptions {
            apply: self.apply,
            ..FinishOptions::default()
        });
        let limited = self
            .limited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let Some(status) = self.status.as_mut() else {
            return;
        };
        if let Some(limit) = limited {
            status.limited.push(EvalSandboxLimit {
                limit: limit.limit.to_owned(),
                value_bytes: limit.value_bytes,
            });
        }
        match finished {
            Ok(finished) => record(status, finished),
            Err(error) => status.error = Some(format!("the changes could not be read: {error}")),
        }
    }

    /// Deletes the run folder now, unread (the session went before its turn ended).
    pub(crate) fn discard(&mut self) {
        self.watcher = None;
        self.tier = None;
        if let Some(prepared) = self.prepared.take() {
            let _ = prepared.run.discard();
        }
    }

    /// The `sandbox` block as it stands.
    pub(crate) fn status(&self) -> Option<EvalSandbox> {
        self.status.clone()
    }
}

/// A run with an empty copy, for a run that names no workspace.
fn empty_run(
    host: &HostPaths,
    root: &RunRoot,
    grants: &[PathBuf],
) -> Result<Prepared, imperium_sandbox::SandboxError> {
    let read_grants = grants
        .iter()
        .map(|grant| imperium_sandbox::check_read_grant(host, grant))
        .collect::<Result<Vec<_>, _>>()?;
    let run = Run::create(root)?;
    run.write_manifest(&Manifest::default())?;
    Ok(Prepared {
        run,
        workspace: PathBuf::new(),
        copy: CopyReport::default(),
        read_grants,
    })
}

fn record(status: &mut EvalSandbox, finished: Finished) {
    let extraction = finished.extraction;
    status.manifest_sha256 = Some(extraction.manifest_sha256);
    status.changes = extraction
        .changes
        .into_iter()
        .map(|change| EvalSandboxChange {
            path: change.path,
            status: snake(&change.status),
            sha256: change.sha256,
            bytes: change.bytes,
        })
        .collect();
    status.refused = extraction
        .refused
        .iter()
        .map(|refusal| EvalSandboxPath {
            path: refusal.path.clone(),
            reason: snake(&refusal.reason),
        })
        .collect();
    if let Some(applied) = finished.applied {
        status.applied = true;
        status.conflicts = applied
            .conflicts
            .into_iter()
            .map(|conflict| EvalSandboxPath {
                path: conflict.path,
                reason: conflict.reason,
            })
            .collect();
        status
            .refused
            .extend(applied.refused.iter().map(|refusal| EvalSandboxPath {
                path: refusal.path.clone(),
                reason: snake(&refusal.reason),
            }));
    }
}

/// A unit enum's wire name (`secret_pattern`, `git_internal`, `added`).
fn snake(value: &impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use imperium_protocol::methods::EvalSandboxEnv;

    use super::*;

    /// A backend that reports what the test says, and builds a plain `sh -c` (the core tests
    /// never run a command through it).
    struct Fake(Probe);

    impl Backend for Fake {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn probe(&self) -> Probe {
            self.0.clone()
        }

        fn command(&self, spec: &SandboxSpec) -> Result<Command, SandboxError> {
            let mut command = Command::new(&spec.program);
            command.args(&spec.args);
            Ok(command)
        }
    }

    fn available() -> Probe {
        Probe::Available {
            backend: "fake".into(),
            version: Some("1".into()),
        }
    }

    struct Fixture {
        _dirs: Vec<tempfile::TempDir>,
        root: RunRoot,
        workspace: PathBuf,
        config: PathBuf,
        data: PathBuf,
    }

    fn fixture() -> Fixture {
        // Folders under the system temporary folder (a workspace there is fine; one that is or
        // holds it is not).
        let make = || tempfile::tempdir().unwrap();
        let (root, workspace, config) = (make(), make(), make());
        std::fs::write(workspace.path().join("a.txt"), "a").unwrap();
        std::fs::write(workspace.path().join(".env"), "SECRET=canary").unwrap();
        Fixture {
            root: RunRoot::new(root.path().join("runs")),
            workspace: workspace.path().canonicalize().unwrap(),
            config: config.path().join("config"),
            data: config.path().join("data"),
            _dirs: vec![root, workspace, config],
        }
    }

    fn making<'a>(
        fixture: &'a Fixture,
        mode: EvalSandboxMode,
        options: &'a EvalSandboxOptions,
    ) -> Making<'a> {
        Making {
            mode,
            options,
            workspace: Some(&fixture.workspace),
            config: fixture.config.clone(),
            data: fixture.data.clone(),
        }
    }

    fn with(probe: Probe, root: &RunRoot) -> Result<(Arc<dyn Backend>, RunRoot), String> {
        Ok((Arc::new(Fake(probe)), root.clone()))
    }

    fn runs(root: &RunRoot) -> usize {
        std::fs::read_dir(root.path()).map_or(0, |dir| {
            dir.filter_map(Result::ok)
                .filter(|entry| entry.path().is_dir())
                .count()
        })
    }

    /// Bubblewrap on Linux and Seatbelt on macOS. The AppContainer on Windows needs a launcher,
    /// which this test program is not: without one there is no backend.
    #[test]
    fn each_system_has_its_own_backend_and_windows_none_without_a_launcher() {
        let name = backend(None).map(|(backend, _)| backend.name());
        let expected = if cfg!(target_os = "linux") {
            "bwrap"
        } else if cfg!(target_os = "macos") {
            "seatbelt"
        } else {
            "no backend"
        };
        assert_eq!(name.as_deref(), Ok(expected));
    }

    /// Fail closed: where no command can be confined the run still works in a copy, its commands
    /// are refused with the reason (and share no network), and what its file tools wrote is read
    /// back without reaching the workspace.
    #[test]
    fn without_a_backend_the_run_has_its_copy_and_every_command_is_refused() {
        let fixture = fixture();
        let options = EvalSandboxOptions {
            network: true,
            ..EvalSandboxOptions::default()
        };
        let mut state = State::default();
        let tier = state
            .make(
                &making(&fixture, EvalSandboxMode::Auto, &options),
                with(
                    Probe::Unavailable(ProbeReason::BubblewrapMissing),
                    &fixture.root,
                ),
            )
            .unwrap()
            .expect("the copy is made");
        let copy = state.copy_folder().unwrap();
        assert_eq!(copy, tier.workspace());
        assert!(!copy.starts_with(&fixture.workspace));
        let status = state.status().unwrap();
        assert!(!status.available && !status.network);
        assert_eq!(status.backend, None);
        assert_eq!(status.reason.as_deref(), Some("bubblewrap missing"));
        assert_eq!(status.copy_files, 1);

        std::fs::write(copy.join("a.txt"), "changed").unwrap();
        state.finish();
        let status = state.status().unwrap();
        assert_eq!(status.changes.len(), 1);
        assert_eq!(status.changes[0].path, "a.txt");
        assert_eq!(status.changes[0].status, "modified");
        assert_eq!(
            std::fs::read_to_string(fixture.workspace.join("a.txt")).unwrap(),
            "a"
        );
        assert_eq!(runs(&fixture.root), 0);
    }

    #[test]
    fn a_missing_backend_never_builds_a_command() {
        let backend = NoBackend("nothing here".into());
        assert!(!backend.probe().is_available());
        let run = imperium_sandbox::RunPaths {
            folder: "/run".into(),
            workspace: "/run/workspace".into(),
            home: "/run/home".into(),
            tmp: "/run/tmp".into(),
        };
        let refused = backend
            .command(&SandboxSpec::new(run, "/bin/sh".into(), Vec::new()))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("nothing here"), "{refused}");
    }

    /// Nowhere to keep a copy refuses the run rather than letting it work in the workspace, no
    /// backend refuses it under `require`, and `none` makes nothing.
    #[test]
    fn no_place_for_a_copy_and_require_without_a_backend_refuse_the_run() {
        let fixture = fixture();
        let options = EvalSandboxOptions::default();
        let refused = State::default()
            .make(
                &making(&fixture, EvalSandboxMode::Auto, &options),
                Err("no cache folder".to_owned()),
            )
            .unwrap_err();
        assert!(refused.contains("no cache folder"), "{refused}");
        let mut state = State::default();
        let refused = state
            .make(
                &making(&fixture, EvalSandboxMode::Require, &options),
                with(
                    Probe::Unavailable(ProbeReason::BubblewrapMissing),
                    &fixture.root,
                ),
            )
            .unwrap_err();
        assert!(refused.contains("--sandbox require"), "{refused}");
        // `none` makes nothing even with a backend.
        let mut state = State::default();
        let made = state
            .make(
                &making(&fixture, EvalSandboxMode::None, &options),
                with(available(), &fixture.root),
            )
            .unwrap();
        assert!(made.is_none());
        assert_eq!(runs(&fixture.root), 0);
    }

    /// The copy leaves secrets out, the copy is the session's folder, and finishing reads the
    /// changes back and deletes the run folder; without apply the host is unchanged.
    #[test]
    fn a_run_copies_reads_back_and_deletes_its_folder() {
        let fixture = fixture();
        let options = EvalSandboxOptions::default();
        let mut state = State::default();
        let tier = state
            .make(
                &making(&fixture, EvalSandboxMode::Auto, &options),
                with(available(), &fixture.root),
            )
            .unwrap()
            .unwrap();
        let copy = state.copy_folder().unwrap();
        assert_eq!(copy, tier.workspace());
        assert!(!copy.starts_with(&fixture.workspace));
        assert!(copy.join("a.txt").is_file());
        assert!(!copy.join(".env").exists(), "a secret was copied");
        let status = state.status().unwrap();
        assert!(status.available);
        assert_eq!(status.backend.as_deref(), Some("fake"));
        assert!(
            status
                .excluded
                .iter()
                .any(|excluded| excluded.path == ".env" && excluded.reason == "secret_pattern")
        );
        assert_eq!(runs(&fixture.root), 1);

        std::fs::write(copy.join("b.txt"), "x").unwrap();
        assert!(state.pending());
        state.finish();
        assert!(!state.pending());
        let status = state.status().unwrap();
        assert!(!status.applied);
        assert_eq!(status.changes.len(), 1);
        assert_eq!(status.changes[0].path, "b.txt");
        assert_eq!(status.changes[0].status, "added");
        assert!(status.manifest_sha256.is_some());
        assert!(!fixture.workspace.join("b.txt").exists());
        assert!(!copy.exists(), "the run folder outlived the run");
        assert_eq!(runs(&fixture.root), 0);
        // Once only.
        state.finish();
        assert_eq!(state.status().unwrap().changes.len(), 1);
    }

    /// `apply` writes the changes back, never `.git/` or a link.
    #[test]
    fn apply_writes_the_changes_back_within_the_rules() {
        let fixture = fixture();
        let options = EvalSandboxOptions {
            apply: true,
            ..EvalSandboxOptions::default()
        };
        let mut state = State::default();
        state
            .make(
                &making(&fixture, EvalSandboxMode::Require, &options),
                with(available(), &fixture.root),
            )
            .unwrap()
            .unwrap();
        let copy = state.copy_folder().unwrap();
        std::fs::write(copy.join("b.txt"), "x").unwrap();
        std::fs::create_dir_all(copy.join(".git/hooks")).unwrap();
        std::fs::write(copy.join(".git/hooks/post-checkout"), "#!/bin/sh").unwrap();
        state.finish();
        let status = state.status().unwrap();
        assert!(status.applied);
        assert_eq!(
            std::fs::read_to_string(fixture.workspace.join("b.txt")).unwrap(),
            "x"
        );
        assert!(!fixture.workspace.join(".git").exists());
        assert!(
            status
                .refused
                .iter()
                .any(|refused| refused.reason == "git_internal")
        );
        assert!(!copy.exists());
    }

    /// A session that goes before its turn ends (deleted, its client gone) takes the folder
    /// with it, read or not; so does a dropped state.
    #[test]
    fn discarding_or_dropping_deletes_the_run_folder() {
        let fixture = fixture();
        let options = EvalSandboxOptions::default();
        let mut state = State::default();
        state
            .make(
                &making(&fixture, EvalSandboxMode::Auto, &options),
                with(available(), &fixture.root),
            )
            .unwrap();
        let copy = state.copy_folder().unwrap();
        state.discard();
        assert!(!copy.exists());
        assert!(state.tier().is_none());

        let mut state = State::default();
        state
            .make(
                &making(&fixture, EvalSandboxMode::Auto, &options),
                with(available(), &fixture.root),
            )
            .unwrap();
        let copy = state.copy_folder().unwrap();
        drop(state);
        assert!(!copy.exists());
        assert_eq!(runs(&fixture.root), 0);
    }

    #[test]
    fn the_backend_is_the_one_of_this_os() {
        let (backend, _) = backend(None).unwrap();
        let expected = if cfg!(target_os = "linux") {
            "bwrap"
        } else if cfg!(target_os = "macos") {
            "seatbelt"
        } else if cfg!(windows) && LAUNCHER.get().is_some() {
            "appcontainer"
        } else {
            // A test binary is no launcher: nothing runs, confined or not.
            "no backend"
        };
        assert_eq!(backend.name(), expected);
    }

    /// Path escapes are refused before anything is copied: a workspace that is or holds the
    /// daemon's data folder, a grant of `<config>`, a secret-shaped variable.
    #[test]
    fn places_and_names_that_must_not_reach_the_sandbox_refuse_the_run() {
        let fixture = fixture();
        let options = EvalSandboxOptions::default();
        std::fs::create_dir_all(&fixture.data).unwrap();
        std::fs::create_dir_all(&fixture.config).unwrap();
        let data = fixture.data.canonicalize().unwrap();
        let mut state = State::default();
        let refused = state
            .make(
                &Making {
                    workspace: Some(&data),
                    ..making(&fixture, EvalSandboxMode::Auto, &options)
                },
                with(available(), &fixture.root),
            )
            .unwrap_err();
        assert!(refused.contains("not made"), "{refused}");
        assert_eq!(runs(&fixture.root), 0);

        let grant = EvalSandboxOptions {
            read: vec![fixture.config.display().to_string()],
            ..EvalSandboxOptions::default()
        };
        let mut state = State::default();
        assert!(
            state
                .make(
                    &making(&fixture, EvalSandboxMode::Auto, &grant),
                    with(available(), &fixture.root),
                )
                .is_err()
        );
        assert_eq!(runs(&fixture.root), 0);

        let secret = EvalSandboxOptions {
            env: vec![EvalSandboxEnv {
                name: "OPENAI_API_KEY".into(),
                value: "canary".into(),
            }],
            ..EvalSandboxOptions::default()
        };
        let mut state = State::default();
        assert!(
            state
                .make(
                    &making(&fixture, EvalSandboxMode::Auto, &secret),
                    with(available(), &fixture.root),
                )
                .is_err()
        );
        assert_eq!(runs(&fixture.root), 0, "a refused run left its folder");
    }
}
