//! Freezing or stopping servers that could run what an agent changes, and the app's own answers.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_lsp::exec_files;
use imperium_protocol::methods::*;
use imperium_tools::ProjectHook;

use super::{DaemonState, Inner, Key, Running, guard, notify, restart};

/// Whether `server` may execute files of the project while it serves it.
pub(super) fn runs_project_code(data: &Path, root: &Path, server: &str) -> bool {
    // TypeScript loads the plugins its `tsconfig.json` names from `node_modules`.
    server == "typescript" || guard::build_code(data, root, server)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    imperium_lsp::inside(a, b) || imperium_lsp::inside(b, a)
}

fn data(state: &DaemonState) -> PathBuf {
    state.paths().data_dir().to_path_buf()
}

/// Whether a command that overlaps `root` is running.
pub(super) fn commanding(state: &DaemonState, root: &Path) -> bool {
    state
        .lang
        .lock()
        .commands
        .iter()
        .any(|cwd| overlaps(cwd, root))
}

/// Kills the servers `which` picks and keeps their buffers for a later start.
fn halt(state: &DaemonState, which: impl Fn(&Key) -> bool) {
    let halted: Vec<Running> = {
        let mut inner = state.lang.lock();
        let keys: Vec<Key> = inner
            .running
            .keys()
            .filter(|key| which(key))
            .cloned()
            .collect();
        let mut halted = Vec::new();
        for key in keys {
            if let Some(mut running) = inner.running.remove(&key) {
                let docs = std::mem::take(&mut running.docs);
                inner.parked.entry(key).or_default().extend(docs);
                halted.push(running);
            }
        }
        halted
    };
    // Dropping the handle kills the process tree at once: no orderly shutdown to wait for.
    drop(halted);
}

/// Suspends the servers `which` picks for the length of a command. One that cannot be confirmed
/// suspended (Windows, or no answer in time) is stopped instead, never left running.
fn freeze(state: &DaemonState, which: impl Fn(&Key) -> bool) {
    let stuck: Vec<Key> = {
        let inner = state.lang.lock();
        inner
            .running
            .iter()
            .filter(|(key, running)| which(key) && !running.process.freeze())
            .map(|(key, _)| key.clone())
            .collect()
    };
    halt(state, |key| stuck.contains(key));
}

/// Freezes the server `key`, just started, if a command is running over its project.
pub(super) fn hold_new(state: &DaemonState, key: &Key) {
    if commanding(state, &key.0) && runs_project_code(&data(state), &key.0, &key.1) {
        freeze(state, |running| running == key);
    }
}

/// Lets the frozen servers of projects no command overlaps run again.
fn thaw(state: &DaemonState) {
    let inner = state.lang.lock();
    for (key, running) in &inner.running {
        if !inner.commands.iter().any(|cwd| overlaps(cwd, &key.0)) {
            running.process.thaw();
        }
    }
}

/// Starts the parked servers of projects that overlap `root`; the gate still decides. `rested`
/// includes those the idle rule or the server limit stopped, which otherwise wait for their files.
fn unpark(state: &Arc<DaemonState>, root: &Path, rested: bool) {
    let parked: Vec<_> = {
        let mut inner = state.lang.lock();
        let keys: Vec<Key> = inner
            .parked
            .keys()
            .filter(|key| overlaps(&key.0, root))
            .filter(|key| rested || !inner.resting.contains(*key))
            .filter(|key| inner.parked.get(*key).is_some_and(|docs| !docs.is_empty()))
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|key| inner.parked.remove(&key).map(|docs| (key, docs)))
            .collect()
    };
    for (key, docs) in parked {
        restart(Arc::downgrade(state), key, docs, Duration::ZERO);
    }
}

fn pause(state: &DaemonState, root: &Path, reason: &str, files: Vec<String>) {
    let paused = guard::Paused {
        reason: reason.to_owned(),
        files,
    };
    // On record before the halt: a server that finishes starting meanwhile is either seen by
    // the halt or finds the pause when it checks again.
    let kept = guard::pause(&data(state), root, paused.clone()).is_ok();
    halt(state, |key| key.0 == root);
    if kept {
        notify(LANG_PAUSED, &shown(root, paused));
    }
}

fn shown(root: &Path, paused: guard::Paused) -> LangPaused {
    LangPaused {
        project: root.to_string_lossy().into_owned(),
        reason: paused.reason,
        files: paused
            .files
            .into_iter()
            .map(|path| LangChangedFile {
                path,
                ..LangChangedFile::default()
            })
            .collect(),
        ..LangPaused::default()
    }
}

/// `root` as the project's sessions write it, which is how its pause is stored.
fn stored(state: &DaemonState, root: &Path) -> PathBuf {
    state
        .sessions()
        .iter()
        .map(|session| session.workspace().root().to_path_buf())
        .find(|folder| imperium_lsp::inside(folder, root) && imperium_lsp::inside(root, folder))
        .unwrap_or_else(|| root.to_path_buf())
}

pub(super) fn paused(state: &DaemonState, root: &Path) -> Option<LangPaused> {
    let root = &stored(state, root);
    guard::paused(&data(state), root)
        .ok()
        .flatten()
        .map(|paused| shown(root, paused))
}

/// Pauses `root` when a build file differs from what was accepted. Run before anything is
/// forwarded to a server, before a start and after a command.
pub(super) fn sweep(state: &DaemonState, root: &Path) {
    swept(state, root, guard::Read::All);
}

fn swept(state: &DaemonState, root: &Path, read: guard::Read) {
    match guard::changed(&data(state), root, read) {
        Ok(files) if files.is_empty() => {}
        Ok(files) => pause(state, root, "the project's build files changed", files),
        Err(_) => halt(state, |key| key.0 == root),
    }
}

/// How often a request looks again; a start and the end of a command always look.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

/// [`sweep`] ahead of a request: not again within a second, and not holding up the other tasks
/// of the worker it walks the project on.
pub(super) fn sweep_for_request(state: &DaemonState, root: &Path) {
    {
        let mut inner = state.lang.lock();
        if inner
            .swept
            .get(root)
            .is_some_and(|at| at.elapsed() < SWEEP_EVERY)
        {
            return;
        }
        inner
            .swept
            .insert(root.to_path_buf(), std::time::Instant::now());
    }
    let threaded = tokio::runtime::Handle::try_current().is_ok_and(|runtime| {
        runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
    });
    if threaded {
        tokio::task::block_in_place(|| swept(state, root, guard::Read::Touched));
    } else {
        swept(state, root, guard::Read::Touched);
    }
}

const POLL: Duration = Duration::from_secs(1);

/// The projects with a server, running or parked, that `cwd` overlaps.
fn projects_under(inner: &Inner, cwd: &Path) -> Vec<PathBuf> {
    let mut projects: Vec<PathBuf> = inner
        .running
        .keys()
        .chain(inner.parked.keys())
        .map(|key| key.0.clone())
        .filter(|project| overlaps(project, cwd))
        .collect();
    projects.sort();
    projects.dedup();
    projects
}

/// Sweeps the projects under `cwd` each second while a background command runs there.
async fn poll(state: Weak<DaemonState>, cwd: PathBuf) {
    loop {
        tokio::time::sleep(POLL).await;
        let Some(state) = state.upgrade() else {
            return;
        };
        let projects = {
            let inner = state.lang.lock();
            if !inner.background.contains(&cwd) {
                return;
            }
            projects_under(&inner, &cwd)
        };
        let sweeping = tokio::task::spawn_blocking(move || {
            for project in &projects {
                swept(&state, project, guard::Read::Touched);
            }
        });
        if sweeping.await.is_err() {
            return;
        }
    }
}

struct Hook(Weak<DaemonState>);

impl ProjectHook for Hook {
    fn before_write(&self, path: &Path) {
        self.before_writes(&[path.to_path_buf()]);
    }

    fn before_writes(&self, paths: &[PathBuf]) {
        // Before anything is read: most writes are of files no server runs.
        let paths: Vec<&PathBuf> = paths
            .iter()
            // Rust sources count too where a project's build code may run.
            .filter(|path| {
                exec_files::affects_build(path)
                    || path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
            })
            .collect();
        if paths.is_empty() {
            return;
        }
        let Some(state) = self.0.upgrade() else {
            return;
        };
        // Every project on record, not only the ones with a server up: a stopped server comes
        // back and loads what was written meanwhile.
        let mut roots = guard::watched(&data(&state));
        roots.extend(state.lang.lock().running.keys().map(|key| key.0.clone()));
        roots.sort();
        roots.dedup();
        for root in roots {
            let files: Vec<String> = paths
                .iter()
                .filter_map(|path| path.strip_prefix(&root).ok())
                .filter(|relative| guard::runs(&data(&state), &root, relative))
                .map(|relative| relative.to_string_lossy().replace('\\', "/"))
                .collect();
            if !files.is_empty() {
                pause(&state, &root, "an agent is changing a build file", files);
            }
        }
    }

    fn command_started(&self, root: &Path) {
        let Some(state) = self.0.upgrade() else {
            return;
        };
        state.lang.lock().commands.push(root.to_path_buf());
        let data = data(&state);
        freeze(&state, |key| {
            overlaps(&key.0, root) && runs_project_code(&data, &key.0, &key.1)
        });
    }

    fn background_started(&self, root: &Path) {
        let Some(state) = self.0.upgrade() else {
            return;
        };
        let first = {
            let mut inner = state.lang.lock();
            let first = !inner.background.contains(&root.to_path_buf());
            inner.background.push(root.to_path_buf());
            first
        };
        // A background command is not stopped for: its changes are found by a poll.
        if first && tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(poll(Weak::clone(&self.0), root.to_path_buf()));
        }
    }

    fn background_ended(&self, root: &Path) {
        let Some(state) = self.0.upgrade() else {
            return;
        };
        let projects = {
            let mut inner = state.lang.lock();
            if let Some(at) = inner.background.iter().position(|cwd| cwd == root) {
                inner.background.swap_remove(at);
            }
            projects_under(&inner, root)
        };
        for project in &projects {
            sweep(&state, project);
        }
    }

    fn command_ended(&self, root: &Path) {
        let Some(state) = self.0.upgrade() else {
            return;
        };
        let roots: Vec<PathBuf> = {
            let mut inner = state.lang.lock();
            if let Some(at) = inner.commands.iter().position(|cwd| cwd == root) {
                inner.commands.swap_remove(at);
            }
            if inner.commands.iter().any(|cwd| overlaps(cwd, root)) {
                return;
            }
            inner
                .running
                .keys()
                .chain(inner.parked.keys())
                .map(|key| key.0.clone())
                .filter(|project| overlaps(project, root))
                .collect()
        };
        for project in &roots {
            sweep(&state, project);
        }
        // After the sweep, which stops the servers of a project the command changed.
        thaw(&state);
        // A test or a shutdown may end a command with no runtime left to start anything.
        if tokio::runtime::Handle::try_current().is_ok() {
            unpark(&state, root, false);
        }
    }
}

pub(super) fn register(state: &Arc<DaemonState>) {
    let first = !std::mem::replace(&mut state.lang.lock().hooked, true);
    if first {
        imperium_tools::add_project_hook(Arc::new(Hook(Arc::downgrade(state))));
    }
}

/// Accepts the user's own save, where the file holds exactly the text they saved.
pub(crate) fn user_saved(state: &DaemonState, session: &str, path: &str, text: &str) {
    let Some(session) = state.session(session) else {
        return;
    };
    for root in session.workspace().roots() {
        let file = root.join(path);
        if std::fs::read(&file).is_ok_and(|bytes| bytes == text.as_bytes()) {
            // Failing only means the next sweep pauses, which is the safe side.
            let _ = guard::accept(&data(state), root, &file);
        }
    }
}

/// `lang.resume`: the user accepts the project as it is.
pub(crate) fn resume(state: &Arc<DaemonState>, params: &LangProjectParams) -> Result<(), String> {
    let root = Path::new(&params.path);
    state.lang_runtime(root)?;
    guard::resume(&data(state), root)?;
    unpark(state, root, true);
    Ok(())
}

/// `lang.keep_paused`: nothing changes; the pause is already on disk.
pub(crate) fn keep_paused(
    state: &Arc<DaemonState>,
    params: &LangProjectParams,
) -> Result<(), String> {
    state.lang_runtime(Path::new(&params.path)).map(|_| ())
}

pub(crate) fn set_build_code(
    state: &Arc<DaemonState>,
    params: &LangSetBuildCodeParams,
) -> Result<(), String> {
    let root = Path::new(&params.project);
    state.lang_runtime(root)?;
    guard::set_build_code(&data(state), root, &params.server, params.enabled)?;
    // The choice is read at start, so the running server is started again.
    halt(state, |key| key.0 == root && key.1 == params.server);
    unpark(state, root, true);
    Ok(())
}

pub(crate) fn consent(state: &Arc<DaemonState>, params: &LangConsentParams) -> Result<(), String> {
    let root = Path::new(&params.project);
    state.lang_runtime(root)?;
    guard::consent(&data(state), root, &params.server, params.allow)?;
    if !params.allow {
        halt(state, |key| key.0 == root && key.1 == params.server);
    }
    Ok(())
}

pub(crate) fn approve_program(
    state: &Arc<DaemonState>,
    params: &LangApproveProgramParams,
) -> Result<(), String> {
    let root = Path::new(&params.project);
    state.lang_runtime(root)?;
    guard::approve(&data(state), root, Path::new(&params.program), &params.hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_pauses_a_project_with_no_server_running() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        guard::start_baseline(&data(&state), &root).unwrap();
        Hook(Arc::downgrade(&state)).before_write(&root.join("node_modules/typescript/lib/a.js"));
        assert!(guard::paused(&data(&state), &root).unwrap().is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_background_commands_change_to_a_build_file_is_found_by_the_poll() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        guard::start_baseline(&data(&state), &root).unwrap();
        // A parked server is enough to make the project one that is swept.
        state
            .lang
            .lock()
            .parked
            .entry((root.clone(), "typescript".to_owned()))
            .or_default();
        let hook = Hook(Arc::downgrade(&state));
        hook.background_started(&root);
        std::fs::write(root.join("build.rs"), "fn main() {}").unwrap();
        tokio::time::sleep(POLL * 3).await;
        assert!(guard::paused(&data(&state), &root).unwrap().is_some());
        hook.background_ended(&root);
    }

    /// Overlapping commands: a change is looked for when the last one ends, not before; and an
    /// outside change is found by the sweep before anything is forwarded.
    #[test]
    fn the_last_command_to_end_and_a_sweep_find_a_changed_build_file() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let hook = Hook(Arc::downgrade(&state));
        for (name, file) in [("commanded", "build.rs"), ("swept", "eslint.config.js")] {
            let root = home.path().join(name);
            std::fs::create_dir_all(&root).unwrap();
            guard::start_baseline(&data(&state), &root).unwrap();
            state
                .lang
                .lock()
                .parked
                .entry((root.clone(), "typescript".to_owned()))
                .or_default();
            if name == "swept" {
                std::fs::write(root.join(file), "x").unwrap();
                sweep(&state, &root);
            } else {
                hook.command_started(&root);
                hook.command_started(&root);
                std::fs::write(root.join(file), "x").unwrap();
                hook.command_ended(&root);
                assert!(commanding(&state, &root));
                assert!(guard::paused(&data(&state), &root).unwrap().is_none());
                hook.command_ended(&root);
            }
            assert!(guard::paused(&data(&state), &root).unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn a_command_starts_what_it_stopped_and_leaves_what_rests() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let rested = (root.clone(), "typescript".to_owned());
        let halted = (root.clone(), "rust".to_owned());
        let file = root.join("a.ts");
        {
            let mut inner = state.lang.lock();
            for key in [&rested, &halted] {
                inner.parked.entry(key.clone()).or_default().insert(
                    file.clone(),
                    super::super::Doc {
                        language: "typescript".to_owned(),
                        text: String::new(),
                        version: 1,
                        tabs: 1,
                    },
                );
            }
            inner.resting.insert(rested.clone());
        }
        let hook = Hook(Arc::downgrade(&state));
        hook.command_started(&root);
        hook.command_ended(&root);
        // Nothing has run since: the restart takes its buffers out of `parked` at once.
        let inner = state.lang.lock();
        assert!(inner.parked.contains_key(&rested));
        assert!(!inner.parked.contains_key(&halted));
    }

    #[test]
    fn a_request_does_not_walk_the_project_twice_within_a_second() {
        let home = tempfile::tempdir().unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let root = home.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        guard::start_baseline(&data(&state), &root).unwrap();
        sweep_for_request(&state, &root);
        std::fs::write(root.join("build.rs"), "fn main() {}").unwrap();
        sweep_for_request(&state, &root);
        assert!(guard::paused(&data(&state), &root).unwrap().is_none());
    }
}
