//! The daemon's part of code mode's confinement.
//!
//! On Windows the worker runs at Low integrity, so everything Imperium keeps must carry a Medium
//! `NO_READ_UP` label a Low process cannot read past. The label is inherited, so files and
//! environments made later are covered too. Until the folders are labelled, or when a file cannot
//! take the label, code mode is unavailable and the reason names the file
//! (`imperium_script::windows::labels::status`). Elsewhere the worker confines itself and there
//! is nothing to do here.
//!
//! Labelling rewrites the security descriptor of everything in the daemon's folders the first
//! time, so it happens only for code mode: [`enable`] when code mode is on at start or is turned
//! on, and [`follow_move`] after the working folders move, only once code mode was enabled in this
//! daemon. A daemon that never uses code mode never labels anything: [`runner`] calls [`enable`]
//! the first time a session is made with `harness.code_mode` on.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use imperium_config::Paths;
#[cfg(windows)]
use imperium_script::windows::labels::{self, Labelled};

/// The folders a Low-integrity worker must not read: the data folder, the config folder, and the
/// environments' working folders when `workspaces.root` puts them outside both.
#[must_use]
pub fn label_targets(paths: &Paths, workspaces_root: &Path) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    for folder in [paths.data_dir(), paths.config_dir(), workspaces_root] {
        if !targets.iter().any(|target| folder.starts_with(target)) {
            targets.retain(|target| !target.starts_with(folder));
            targets.push(folder.to_path_buf());
        }
    }
    targets
}

/// The daemon's one launcher of `run_script` programs, built the first time a session needs it:
/// its worker slots (`harness.script_workers`) are shared by every session. `None` inside means
/// the worker is not installed, and code mode is unavailable.
///
/// It is set once per daemon process: the worker count and whether the worker was found are
/// fixed by the first session made with code mode on, and stay so until the daemon restarts.
/// A later change to `harness.script_workers`, or a worker installed after that first session,
/// takes effect only after a restart. Turning `harness.code_mode` off still takes effect for every
/// session made after it ([`runner`] checks the mode before it reads the cell).
static RUNNER: OnceLock<Option<Arc<imperium_script::Launcher>>> = OnceLock::new();

/// The runner a session of a daemon with `harness` settings is given: `None` when code mode is
/// `off`, or when the worker binary is not installed beside the daemon (the reason is logged,
/// once). The first call that finds code mode on [`enable`]s it, so the daemon's folders carry
/// their label (Windows) before a program runs. `IMPERIUM_SCRIPT_WORKER` names the worker
/// binary instead of the one beside the daemon (tests).
#[must_use]
pub fn runner(
    paths: &Paths,
    workspaces_root: &Path,
    harness: &imperium_config::HarnessSettings,
) -> Option<Arc<dyn imperium_script::ScriptRunner>> {
    if harness.code_mode == imperium_config::HarnessMode::Off {
        return None;
    }
    let launcher = RUNNER
        .get_or_init(|| {
            let Some(worker) = locate_worker() else {
                tracing::warn!(
                    "code mode is unavailable: the worker (imperium-script) is not installed \
                     beside the daemon"
                );
                return None;
            };
            enable(paths, workspaces_root);
            let workers = (harness.script_workers as usize).max(1);
            Some(Arc::new(imperium_script::Launcher::new(worker, workers)))
        })
        .clone()?;
    Some(Arc::new(AfterLabels(launcher)))
}

/// Starts a program only once no folder labelling is under way (Windows), so the first program
/// of a daemon waits for it instead of failing. The program's wall budget bounds the wait.
#[derive(Debug)]
struct AfterLabels(Arc<dyn imperium_script::ScriptRunner>);

impl imperium_script::ScriptRunner for AfterLabels {
    fn start<'a>(
        &'a self,
        code: &'a str,
        limits: &'a imperium_script::Limits,
    ) -> imperium_script::BoxFuture<
        'a,
        Result<Box<dyn imperium_script::ScriptProgram>, imperium_script::ScriptError>,
    > {
        Box::pin(async move {
            #[cfg(windows)]
            while labels::pending() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            self.0.start(code, limits).await
        })
    }
}

/// The worker this daemon would start: `named` (`IMPERIUM_SCRIPT_WORKER`) when it is a file, else
/// the one installed beside `daemon`.
fn find_worker(named: Option<PathBuf>, daemon: Option<PathBuf>) -> Option<PathBuf> {
    named
        .filter(|worker| worker.is_file())
        .or_else(|| daemon.and_then(|exe| imperium_script::worker_beside(&exe)))
}

fn locate_worker() -> Option<PathBuf> {
    #[cfg(any(test, feature = "testing"))]
    if let Some(worker) = testing::worker() {
        return Some(worker).filter(|worker| worker.is_file());
    }
    find_worker(
        std::env::var_os("IMPERIUM_SCRIPT_WORKER").map(PathBuf::from),
        std::env::current_exe().ok(),
    )
}

/// Why sessions get no `run_script` although `mode` asks for it; `None` when code mode is off or
/// the worker is there. The settings show this with `harness.code_mode` (asked as `on`).
#[must_use]
pub fn unavailable(mode: imperium_config::HarnessMode) -> Option<&'static str> {
    if mode == imperium_config::HarnessMode::Off {
        return None;
    }
    let started = RUNNER.get().map(Option::is_some);
    reason(started, || locate_worker().is_some())
}

/// `started` is what [`RUNNER`] holds (`None` until the first code-mode session); once set, it
/// decides, and `installed` is not asked.
fn reason(started: Option<bool>, installed: impl FnOnce() -> bool) -> Option<&'static str> {
    match started {
        Some(true) => None,
        Some(false) => Some(
            "Not available until the daemon restarts: the worker (imperium-script) was not \
             installed when code mode was first used.",
        ),
        None => (!installed()).then_some(
            "Not available: the worker (imperium-script) is not installed beside the daemon.",
        ),
    }
}

/// The integration tests' hook: the worker file to use instead of looking for one.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use std::{
        path::PathBuf,
        sync::{Mutex, PoisonError},
    };

    static WORKER: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// From now on only `path` is looked at; a path that is no file means "not installed".
    pub fn set_worker(path: PathBuf) {
        *WORKER.lock().unwrap_or_else(PoisonError::into_inner) = Some(path);
    }

    pub(super) fn worker() -> Option<PathBuf> {
        WORKER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Whether code mode was enabled in this daemon, so its labels must follow the working folders.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Code mode is on at start, or is being turned on: labels the folders of [`label_targets`] in the
/// background (Windows), and from now on [`follow_move`] labels the working folders' new place.
pub fn enable(paths: &Paths, workspaces_root: &Path) {
    ENABLED.store(true, Ordering::SeqCst);
    label_folders(paths, workspaces_root, Labelling::start());
}

/// Whether [`enable`] was called in this daemon.
#[must_use]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// Labelling marked as under way (Windows: `labels::status` refuses workers until it is dropped).
/// A move of the working folders takes one with [`move_starting`] before it copies anything, and
/// hands it to [`follow_move`], so no worker starts from the start of the copy until the new
/// place is labelled; a move that fails drops it.
#[derive(Debug)]
pub struct Labelling {
    #[cfg(windows)]
    _pending: imperium_script::windows::labels::Pending,
}

impl Labelling {
    fn start() -> Self {
        Self {
            #[cfg(windows)]
            _pending: imperium_script::windows::labels::begin(),
        }
    }
}

/// A move of the working folders is starting: no worker starts until the [`Labelling`] returned
/// is dropped, by [`follow_move`] once the new place is labelled or by a move that fails.
#[must_use]
pub fn move_starting() -> Labelling {
    Labelling::start()
}

/// The working folders moved to `workspaces_root`: their labels follow when code mode is enabled;
/// otherwise nothing is labelled. `labelling` (from [`move_starting`]) is held until they are.
pub fn follow_move(paths: &Paths, workspaces_root: &Path, labelling: Labelling) {
    if enabled() {
        label_folders(paths, workspaces_root, labelling);
    }
}

/// Labels the folders of [`label_targets`] in the background (Windows), holding `labelling` until
/// done; does nothing elsewhere.
fn label_folders(paths: &Paths, workspaces_root: &Path, labelling: Labelling) {
    #[cfg(windows)]
    label_in_background(
        label_targets(paths, workspaces_root),
        labelling,
        imperium_script::windows::labels::apply,
        |work| {
            std::thread::Builder::new()
                .name("code-mode-labels".to_owned())
                .spawn(work)
                .map(drop)
        },
    );
    #[cfg(not(windows))]
    let _ = (paths, workspaces_root, labelling);
}

/// Labels `targets` with `label` (`labels::apply`) on the thread `start` makes, holding
/// `labelling` until done. When `start` fails, that is recorded as a labelling failure: code mode
/// is unavailable until the daemon restarts, even if an earlier call labelled other folders. When
/// `label` panics, code mode is unavailable until a later call labels the same folders.
#[cfg(windows)]
fn label_in_background(
    targets: Vec<PathBuf>,
    labelling: Labelling,
    label: impl FnOnce(&[PathBuf]) -> Result<Vec<(PathBuf, Labelled)>, String> + Send + 'static,
    start: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    // A failed start drops `labelling` with the work, so this one is held until the failure is
    // recorded: no worker starts in between.
    let recording = Labelling::start();
    // `labelling` was taken before the thread starts (by the caller), so no worker starts while
    // the folders are being labelled.
    let started = start(Box::new(move || {
        // Unwind safe: after a panic only `targets` is used, and `label` cannot change it.
        match catch_unwind(AssertUnwindSafe(|| label(&targets))) {
            Ok(Ok(done)) => tracing::debug!(?done, "code mode: the daemon's folders are labelled"),
            Ok(Err(reason)) => tracing::warn!(%reason, "code mode is unavailable"),
            Err(_) => {
                // The panic hook has printed the panic itself. Recorded before `labelling` is
                // dropped, so no worker starts in between.
                let reason = "it panicked (the daemon's error output has the details)";
                labels::record_panic(&targets, reason);
                tracing::warn!(%reason, "code mode is unavailable: labelling did not finish");
            }
        }
        drop(labelling);
    }));
    if let Err(error) = started {
        let reason = format!("could not start labelling the daemon's folders: {error}");
        tracing::warn!(%reason, "code mode is unavailable");
        labels::record_failure(reason);
    }
    drop(recording);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_code_mode_off_no_runner_is_made() {
        let paths = Paths::under(Path::new("/home/user/.imperium"));
        let harness = imperium_config::HarnessSettings::default();
        assert_eq!(harness.code_mode, imperium_config::HarnessMode::Off);
        assert!(runner(&paths, Path::new("/work"), &harness).is_none());
    }

    #[test]
    fn the_data_and_config_folders_are_labelled_and_working_folders_only_when_elsewhere() {
        let paths = Paths::under(Path::new("/home/user/.imperium"));
        let inside = paths.data_dir().join("workspaces");
        assert_eq!(
            label_targets(&paths, &inside),
            vec![
                paths.data_dir().to_path_buf(),
                paths.config_dir().to_path_buf()
            ]
        );
        let elsewhere = Path::new("/work/imperium");
        assert_eq!(
            label_targets(&paths, elsewhere),
            vec![
                paths.data_dir().to_path_buf(),
                paths.config_dir().to_path_buf(),
                elsewhere.to_path_buf()
            ]
        );
        // A root that holds the others replaces them.
        let home = Path::new("/home/user/.imperium");
        assert_eq!(label_targets(&paths, home), vec![home.to_path_buf()]);
    }

    /// The labelling status is the process's: the tests that read or change it take turns.
    #[cfg(windows)]
    static STATUS_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The labelling status once no other test marks a move as under way.
    #[cfg(windows)]
    fn settled_status() -> Result<(), String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let status = labels::status();
            let moving = matches!(&status, Err(reason) if reason.contains("is labelling"));
            if !moving || std::time::Instant::now() > deadline {
                return status;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn nothing_is_labelled_until_code_mode_is_enabled() {
        #[cfg(windows)]
        let _turn = STATUS_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        // A start and a move of the working folders with code mode never enabled.
        follow_move(&paths, &root.path().join("elsewhere"), move_starting());
        assert!(!enabled());
        #[cfg(windows)]
        assert!(imperium_script::windows::labels::status().is_err());
    }

    #[cfg(windows)]
    #[test]
    fn labelling_that_panics_or_cannot_start_after_a_move_undoes_an_earlier_success() {
        let _turn = STATUS_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        labels::apply(&[root.path().join("before")]).unwrap();
        assert_eq!(settled_status(), Ok(()));

        // A panic counts until the same folders are labelled.
        let after = vec![root.path().join("after")];
        let run = |work: Box<dyn FnOnce() + Send>| {
            std::thread::spawn(work)
                .join()
                .map_err(|_| std::io::Error::other("the labelling thread panicked"))
        };
        label_in_background(
            after.clone(),
            move_starting(),
            |_| panic!("a labelling step that panics"),
            run,
        );
        let reason = settled_status().unwrap_err();
        assert!(reason.contains("it panicked"), "{reason}");
        label_in_background(after.clone(), move_starting(), labels::apply, run);
        assert_eq!(settled_status(), Ok(()));

        // Last: a thread that cannot start counts until the process ends.
        label_in_background(after, move_starting(), labels::apply, |_work| {
            Err(std::io::Error::other("no more threads"))
        });
        let reason = settled_status().unwrap_err();
        assert!(reason.contains("no more threads"), "{reason}");
    }

    #[test]
    fn a_named_worker_that_is_no_file_falls_back_to_the_one_beside_the_daemon() {
        let folder = tempfile::tempdir().unwrap();
        let daemon = folder.path().join("imperium-core");
        let nothing = folder.path().join("nothing");
        assert_eq!(
            find_worker(Some(nothing.clone()), Some(daemon.clone())),
            None
        );
        let beside = folder
            .path()
            .join(format!("imperium-script{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&beside, "").unwrap();
        assert_eq!(find_worker(Some(nothing), Some(daemon)), Some(beside));
    }

    #[test]
    fn a_missing_worker_is_explained_until_a_restart_once_looked_for() {
        assert!(unavailable(imperium_config::HarnessMode::Off).is_none());
        assert!(reason(None, || true).is_none());
        assert!(reason(None, || false).unwrap().contains("not installed"));
        assert!(reason(Some(true), || false).is_none());
        assert!(reason(Some(false), || true).unwrap().contains("restarts"));
    }
}
