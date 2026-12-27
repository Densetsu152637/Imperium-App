//! The daemon's side of environments' working folders (see [`crate::workspaces`] and
//! docs/14-projects-and-automation.md#environment-working-folders-implemented): where the folders are,
//! the scratch folder of each session, and moving the whole tree when `workspaces.root`
//! changes.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use imperium_engine::Session;
use imperium_protocol::methods::SESSION_UPDATED;
use imperium_protocol::session::SessionStatus;
use imperium_protocol::workspaces::{
    EnvironmentWorkspace, WORKSPACES_PROGRESS, WorkspacesMoveResult, WorkspacesProgress,
    WorkspacesWhereResult,
};

use super::DaemonState;
use crate::workspaces::{self, MoveMethod, MoveProgress};

/// The setting that names the folder.
pub(crate) const ROOT_SETTING: &str = "workspaces.root";

impl DaemonState {
    /// The folder that holds the environments' working folders now.
    pub fn workspaces_root(&self) -> PathBuf {
        let root = self.settings().workspaces.root(&self.paths);
        // A changed `workspaces.root` is a folder commands may write inside the guarded ones.
        imperium_tools::leave_writable_in_guards([root.clone()]);
        root
    }

    /// Makes the session's scratch folder; `None` (logged) when it cannot be made, and the
    /// session then runs without one.
    pub(super) fn session_scratch(&self, environment: &str, session: &str) -> Option<PathBuf> {
        match workspaces::ensure_session_dir(&self.workspaces_root(), environment, session) {
            Ok(dir) => Some(dir),
            Err(error) => {
                tracing::warn!(%environment, %session, %error, "could not create the session's scratch folder");
                None
            }
        }
    }

    /// Deletes the session's scratch folder.
    pub(super) fn remove_session_scratch(&self, environment: &str, session: &str) {
        // The removal may retry with sleeps (Windows): off the async workers.
        let root = self.workspaces_root();
        if let Err(error) = super::archive::run_blocking(|| {
            workspaces::remove_session_dir(&root, environment, session)
        }) {
            tracing::warn!(%environment, %session, %error, "could not delete the session's scratch folder");
        }
    }

    /// `workspaces.where`.
    pub fn workspaces_where(&self) -> WorkspacesWhereResult {
        let root = self.workspaces_root();
        let environments = self
            .environments
            .list()
            .into_iter()
            .filter_map(|env| {
                let dir = workspaces::environment_dir(&root, &env.id)?;
                let memory = workspaces::memory_file(&root, &env.id)?;
                let session_folders = workspaces::sessions_dir(&root, &env.id)
                    .and_then(|dir| std::fs::read_dir(dir).ok())
                    .map_or(0, |entries| {
                        u32::try_from(
                            entries
                                .flatten()
                                .filter(|entry| entry.path().is_dir())
                                .count(),
                        )
                        .unwrap_or(u32::MAX)
                    });
                Some(EnvironmentWorkspace {
                    environment_id: env.id,
                    dir: display(&dir),
                    memory_exists: memory.is_file(),
                    memory_file: display(&memory),
                    session_folders,
                })
            })
            .collect();
        WorkspacesWhereResult {
            root: display(&root),
            default_root: display(&imperium_config::default_workspaces_root(&self.paths)),
            environments,
            warning: self
                .workspaces_warning
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    /// Running sessions that have a scratch folder under `root`, with their status.
    fn sessions_with_scratch(&self, root: &Path) -> Vec<(String, SessionStatus)> {
        self.sessions()
            .into_iter()
            .filter_map(|session| {
                let environment = self.placement(session.id()).environment_id?;
                workspaces::session_dir(root, &environment, session.id())
                    .filter(|dir| dir.is_dir())
                    .map(|_| (session.id().to_string(), session.status().0))
            })
            .collect()
    }

    /// `session: command` for every background command still running in the given sessions.
    fn background_commands(&self, affected: &[(String, SessionStatus)]) -> Vec<String> {
        affected
            .iter()
            .filter_map(|(id, _)| self.session(id).map(|session| (id, session)))
            .flat_map(|(id, session)| {
                session
                    .workspace()
                    .processes()
                    .active_commands()
                    .into_iter()
                    .map(move |command| format!("{id}: `{command}`"))
            })
            .collect()
    }

    /// Moves the working folders to `target` (empty: the default) and makes it
    /// `workspaces.root`: the same as changing that setting.
    ///
    /// Sessions that are working (or waiting on the user) hold their scratch folder open, so
    /// the move is refused while any is; idle ones are restarted afterwards so their scratch
    /// folder is the new one. A failure at any step puts everything back.
    pub fn move_workspaces(&self, target: &str) -> Result<WorkspacesMoveResult, String> {
        // A move that the last client started must be seen through, not cut short by an exit.
        let _job = self.lifetime.begin_job("moving the working folders");
        let default = imperium_config::default_workspaces_root(&self.paths);
        let target = target.trim();
        let new = if target.is_empty() {
            default.clone()
        } else {
            PathBuf::from(target)
        };
        // Held while the data and the setting change, so no session starts, ends or is archived
        // on the old place meanwhile; released before the idle sessions are restarted.
        let (staged_report, affected, old) = {
            let _moving = self
                .workspaces_lock
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Read under the lock: a move that ran first has already changed the root.
            let old = self.workspaces_root();
            if std::env::var_os("IMPERIUM_WORKSPACES__ROOT").is_some() {
                return Err(
                    "IMPERIUM_WORKSPACES__ROOT sets the working folders' place and wins over \
                     the config file; unset it to move them"
                        .into(),
                );
            }
            if !new.is_absolute() {
                return Err(format!(
                    "{} is not an absolute path; give the full path of the folder",
                    new.display()
                ));
            }
            if let Some(why) = overlaps_own_folders(&new, &default, &self.paths) {
                return Err(why);
            }
            let affected = self.sessions_with_scratch(&old);
            let busy: Vec<&str> = affected
                .iter()
                .filter(|(id, status)| {
                    matches!(
                        status,
                        SessionStatus::Working
                            | SessionStatus::NeedsAttention
                            | SessionStatus::Paused
                            | SessionStatus::NeedsModel
                            | SessionStatus::Watching
                    ) || self
                        .session(id)
                        .is_some_and(|session| session.turn_message().is_some())
                })
                .map(|(id, _)| id.as_str())
                .collect();
            if !busy.is_empty() && new != old {
                return Err(format!(
                    "these sessions are working or watching with their scratch folders: {}. Wait \
                     for them to finish or stop them, then move the folders",
                    busy.join(", ")
                ));
            }
            // A background command an agent started may be running in a scratch folder, which
            // keeps the folder from being moved (Windows) and would be cut off by the restart
            // below: say which and leave them running.
            if new != old {
                let running = self.background_commands(&affected);
                if !running.is_empty() {
                    return Err(format!(
                        "these sessions have background commands running: {}. Stop them (ask the agent, or \
                         stop the session; archiving a session ends its commands), then move \
                         the folders",
                        running.join("; ")
                    ));
                }
            }
            // Open directory handles of the file pane would block the move on Windows: they
            // close, and nothing reopens until the move is over (the guard drops at the end of
            // this block). The sessions restarted below register their folders again.
            let _files_paused = (new != old).then(|| {
                let ids: Vec<String> = affected.iter().map(|(id, _)| id.clone()).collect();
                self.files.pause(&ids)
            });
            // Code mode: no worker starts from here until the new place is labelled (Windows);
            // dropped if the move fails.
            let labelling = crate::code_mode::move_starting();
            // Stage: the data is at the new place; any originals are still there.
            let staged = workspaces::stage(&old, &new, &mut |step: MoveProgress| {
                self.announce(
                    WORKSPACES_PROGRESS,
                    WorkspacesProgress {
                        phase: step.phase.into(),
                        files_done: step.files_done,
                        files_total: step.files_total,
                    },
                );
            })
            .map_err(|error| error.to_string())?;
            if staged.method == MoveMethod::Nothing && new == old {
                return Ok(WorkspacesMoveResult {
                    from: display(&old),
                    to: display(&new),
                    method: "nothing".into(),
                    files: 0,
                    bytes: 0,
                    warnings: Vec::new(),
                    restarted_sessions: Vec::new(),
                });
            }
            // Commit: name the new place in the setting. If that fails, put everything back.
            let value = if new == default {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(new.display().to_string())
            };
            if let Err(error) = imperium_config::set_user_setting(
                &self.paths,
                ROOT_SETTING,
                &value,
                std::env::vars(),
            ) {
                return Err(match staged.undo() {
                    Ok(()) => format!(
                        "could not save {ROOT_SETTING}: {error}. The folders were left where \
                         they were"
                    ),
                    Err(back) => format!(
                        "could not save {ROOT_SETTING}: {error}; and the move could not be \
                         undone ({back}). The data is at {}",
                        new.display()
                    ),
                });
            }
            let mut next = (*self.settings()).clone();
            next.workspaces.root = (new != default).then(|| new.clone());
            self.replace_settings(next);
            if let Err(error) = workspaces::record_root(self.paths.data_dir(), &new) {
                tracing::warn!(%error, "could not record where the working folders are");
            }
            // Code mode's labels follow the working folders to their new place (Windows), when
            // code mode is enabled.
            crate::code_mode::follow_move(&self.paths, &new, labelling);
            *self
                .workspaces_warning
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
            // Finalise: delete the originals of a copy. The data is safe at the new place.
            let (method, files, bytes) = (staged.method, staged.files, staged.bytes);
            let warnings = staged.finish(&mut |step: MoveProgress| {
                self.announce(
                    WORKSPACES_PROGRESS,
                    WorkspacesProgress {
                        phase: step.phase.into(),
                        files_done: step.files_done,
                        files_total: step.files_total,
                    },
                );
            });
            ((method, files, bytes, warnings), affected, old)
        };
        let (method, files, bytes, mut warnings) = staged_report;
        // Restart the idle sessions whose scratch folder moved so they point at the new one.
        let mut restarted = Vec::new();
        for (id, _) in &affected {
            match self.restart_session(id) {
                Ok(()) => restarted.push(id.clone()),
                Err(warning) => warnings.push(warning),
            }
        }
        self.announce_environments();
        tracing::info!(from = %old.display(), to = %new.display(), files, "moved the working folders");
        Ok(WorkspacesMoveResult {
            from: display(&old),
            to: display(&new),
            method: match method {
                MoveMethod::Nothing => "nothing",
                MoveMethod::Rename => "rename",
                MoveMethod::Copy => "copy",
            }
            .into(),
            files,
            bytes,
            warnings,
            restarted_sessions: restarted,
        })
    }

    /// Continues a running session from its journal as after a daemon restart, or through its
    /// agent when it is a persistent agent's. An ordinary session's replacement takes the old
    /// one's place only once it started, so a failure leaves the old one running; clients
    /// subscribed to it follow the replacement ([`crate::next_event`]). An error is the
    /// warning to report.
    fn restart_session(&self, id: &str) -> Result<(), String> {
        let stale = |error: String| {
            format!(
                "session {id} could not be restarted and still points at the old folder: {error}"
            )
        };
        let meta: serde_json::Value = std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .ok_or_else(|| stale("its record is missing".into()))?;
        // A persistent agent's session runs only as its agent, which has its launcher,
        // instructions and tools.
        let session = if meta["persistent"] == true {
            self.restart_agent_session(id, &meta)?
        } else {
            // The new session takes the journal, which one session at a time may hold.
            let old = self.session(id);
            if let Some(old) = &old {
                old.release_journal();
            }
            match self.resume_from_meta(id, &meta, &self.journal_path(id), false) {
                Ok((session, _)) => {
                    if let Some(old) = old {
                        old.close_journal();
                    }
                    session
                }
                Err(error) => {
                    if let Some(Err(error)) = old.map(|old| old.retake_journal()) {
                        tracing::warn!(session = %id, %error, "could not take the journal back");
                    }
                    return Err(stale(error.to_string()));
                }
            }
        };
        self.announce(SESSION_UPDATED, self.summary(&session));
        Ok(())
    }

    /// Restarts the agent whose session `id` is, as recorded in `meta`. The agent is stopped
    /// first, so one that then fails to start is left stopped, and the warning says so.
    fn restart_agent_session(
        &self,
        id: &str,
        meta: &serde_json::Value,
    ) -> Result<Arc<Session>, String> {
        let stale = |why: &str| {
            format!("session {id} could not be restarted and still points at the old folder: {why}")
        };
        let (Some(environment_id), Some(agent_id)) =
            (meta["environment_id"].as_str(), meta["agent_id"].as_str())
        else {
            return Err(stale("its record does not name its agent"));
        };
        // Restarting an agent that runs some other session would start it a second one.
        if self
            .project_agents()
            .agent(agent_id)
            .is_none_or(|session| session.id() != id)
        {
            return Err(stale("its agent is not running it"));
        }
        let me = self
            .me
            .upgrade()
            .ok_or_else(|| stale("the daemon is stopping"))?;
        let failed =
            crate::project_agent::restart_environment_agents(&me, environment_id, Some(agent_id));
        let reason = failed
            .into_iter()
            .find(|(failed, _)| failed == agent_id)
            .map(|(_, reason)| reason);
        self.project_agents()
            .agent(agent_id)
            .filter(|session| session.id() == id)
            .ok_or_else(|| {
                format!(
                    "the agent of session {id} did not restart: {}",
                    reason
                        .as_deref()
                        .unwrap_or("it did not take the session up again")
                )
            })
    }

    /// At start: if the configured root differs from where the working folders were last put
    /// (the setting was edited in the file, or set by an environment variable), moves them
    /// there. On failure the daemon keeps using the old place and says so in
    /// `workspaces.where`.
    pub fn reconcile_workspaces(&self) {
        let _moving = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let configured = self.workspaces_root();
        let default = imperium_config::default_workspaces_root(&self.paths);
        let recorded =
            workspaces::recorded_root(self.paths.data_dir()).unwrap_or_else(|| default.clone());
        // A root written into the file by hand is held to what `workspaces.move` refuses: the
        // folders stay where they were (or go back to the default), with a warning.
        if let Some(why) = overlaps_own_folders(&configured, &default, &self.paths) {
            let place = if overlaps_own_folders(&recorded, &default, &self.paths).is_some() {
                default
            } else {
                recorded
            };
            let message = format!(
                "{ROOT_SETTING} is not used: {why}. The working folders stay at {}",
                place.display()
            );
            tracing::warn!("{message}");
            self.keep_old_root(&place, message);
            return;
        }
        // Nothing at the recorded place: a move that already finished (and only failed to
        // record itself), or a root chosen before anything was kept.
        if recorded != configured && recorded.is_dir() {
            match workspaces::stage(&recorded, &configured, &mut |_| {}) {
                Ok(staged) => {
                    let files = staged.files;
                    // The setting is already saved; recording the place is the commit.
                    if let Err(error) = workspaces::record_root(self.paths.data_dir(), &configured)
                    {
                        let message = format!(
                            "could not record the working folders' new place ({error}); they \
                             stay at {}",
                            recorded.display()
                        );
                        tracing::warn!("{message}");
                        let _ = staged.undo();
                        self.keep_old_root(&recorded, message);
                        return;
                    }
                    tracing::info!(from = %recorded.display(), to = %configured.display(), files, "moved the working folders to the configured place");
                    for warning in staged.finish(&mut |_| {}) {
                        tracing::warn!("{warning}");
                    }
                    return;
                }
                Err(error) => {
                    let message = format!(
                        "{ROOT_SETTING} is {}, but the working folders could not be moved there \
                         ({error}); they stay at {}",
                        configured.display(),
                        recorded.display()
                    );
                    tracing::warn!("{message}");
                    self.keep_old_root(&recorded, message);
                    return;
                }
            }
        }
        if let Err(error) = workspaces::record_root(self.paths.data_dir(), &configured) {
            tracing::warn!(%error, "could not record where the working folders are");
        }
    }

    /// Keeps using `place` for this run, and says why in `workspaces.where`.
    fn keep_old_root(&self, place: &Path, message: String) {
        let mut next = (*self.settings()).clone();
        next.workspaces.root = Some(place.to_path_buf());
        self.replace_settings(next);
        *self
            .workspaces_warning
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(message);
    }

    /// At start, after sessions were resumed and the agents started: deletes scratch folders
    /// left behind by sessions that no longer exist (killed before they could clean up, or
    /// deleted while the daemon was off). A folder is kept when its session is running, is an
    /// environment's or project's agent, or has a record that is not known to be archived.
    /// Only folders directly in `<root>/<environment-id>/sessions/` are touched, with a safe
    /// environment name and a generated session id (16 hex digits), and never through a link
    /// (symlink or junction) at any of the three levels. Returns how many were deleted.
    pub fn sweep_orphan_scratch(&self) -> usize {
        let _moving = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let root = self.workspaces_root();
        let mut swept = 0;
        let Ok(environments) = std::fs::read_dir(&root) else {
            return 0;
        };
        for environment in environments.flatten() {
            let name = environment.file_name().to_string_lossy().into_owned();
            if !workspaces::safe_id(&name) || !real_dir(&environment.path()) {
                continue;
            }
            let Some(sessions) = workspaces::sessions_dir(&root, &name) else {
                continue;
            };
            if !real_dir(&sessions) {
                continue;
            }
            let Ok(folders) = std::fs::read_dir(&sessions) else {
                continue;
            };
            for folder in folders.flatten() {
                let id = folder.file_name().to_string_lossy().into_owned();
                let path = folder.path();
                if !workspaces::is_generated_session_id(&id)
                    || !real_dir(&path)
                    || self.session_is_kept(&id)
                {
                    continue;
                }
                match std::fs::remove_dir_all(&path) {
                    Ok(()) => swept += 1,
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "could not delete an orphan scratch folder");
                    }
                }
            }
        }
        if swept > 0 {
            tracing::info!(
                swept,
                "deleted scratch folders of sessions that no longer exist"
            );
        }
        swept
    }

    /// Whether session `id`'s folder must stay: it is running, it is an agent's session, or it
    /// has a record that is not known to be archived. Only a missing record, or one that says
    /// archived, makes a session gone; a record that cannot be read or parsed keeps it.
    fn session_is_kept(&self, id: &str) -> bool {
        if self.session(id).is_some()
            || self.environments.list().iter().any(|env| {
                env.agent_session_id.as_deref() == Some(id)
                    || env
                        .agents
                        .iter()
                        .any(|agent| agent.session_id.as_deref() == Some(id))
            })
            || self
                .project_agents()
                .list()
                .iter()
                .any(|(_, session)| session == id)
        {
            return true;
        }
        match std::fs::read_to_string(self.meta_path(id)) {
            Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
                .map_or(true, |meta| meta["archived"] != true),
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        }
    }

    /// `workspaces.open`: shows an environment's folder or `Memory.md` with the computer's own
    /// programs.
    pub fn open_workspace(&self, environment: &str, target: &str) -> Result<(), String> {
        if self.environments.get(environment).is_none() {
            return Err(format!("no environment {environment:?}"));
        }
        let root = self.workspaces_root();
        let path = match target {
            "folder" => workspaces::environment_dir(&root, environment),
            "memory" => workspaces::memory_file(&root, environment),
            other => return Err(format!("cannot open {other:?}; use folder or memory")),
        }
        .ok_or("the environment's id is not usable as a folder name")?;
        if target == "folder" {
            std::fs::create_dir_all(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        } else if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            std::fs::write(&path, "").map_err(|error| format!("{}: {error}", path.display()))?;
        }
        open_with_system(&path)
    }
}

/// Why `new` may not hold the working folders: it is inside, or holds, Imperium's configuration
/// or data folder. Commands may write in the working folders even where the folders around them
/// are guarded (`imperium_tools::leave_writable_in_guards`), so a root there would open the
/// settings, approvals, secrets and installed runtimes to them. The default root
/// (`<data>/workspaces`) is the one place inside the data folder that is allowed. Compared as
/// written (`.` and `..` resolved) and as resolved on disk (links, junctions and case followed),
/// each against the same form of the other.
pub(crate) fn overlaps_own_folders(
    new: &Path,
    default: &Path,
    paths: &imperium_config::Paths,
) -> Option<String> {
    let forms = |path: &Path| [lexical(path), lexical(&resolved(path))];
    let [new_written, new_resolved] = forms(new);
    let [default_written, default_resolved] = forms(default);
    if new_written == default_written || new_resolved == default_resolved {
        return None;
    }
    let overlap = |a: &[String], b: &[String]| a.starts_with(b) || b.starts_with(a);
    for (what, dir) in [
        ("configuration", paths.config_dir()),
        ("data", paths.data_dir()),
    ] {
        let [dir_written, dir_resolved] = forms(dir);
        if overlap(&new_written, &dir_written) || overlap(&new_resolved, &dir_resolved) {
            return Some(format!(
                "{} is inside or holds Imperium's {what} folder ({}), whose files commands in the \
                 working folders must not write; choose a folder outside it, or the default",
                new.display(),
                dir.display()
            ));
        }
    }
    None
}

/// `path`'s parts with `.` and `..` resolved, folded to lower case where the file system usually
/// ignores case (Windows and macOS).
fn lexical(path: &Path) -> Vec<String> {
    use std::path::Component;
    let mut parts: Vec<String> = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            other => {
                let text = other.as_os_str().to_string_lossy().replace('\\', "/");
                parts.push(if cfg!(any(windows, target_os = "macos")) {
                    text.to_lowercase()
                } else {
                    text
                });
            }
        }
    }
    parts
}

/// `path` with its nearest existing ancestor made canonical and the rest appended: where it is on
/// disk, whether or not it exists yet. `path` itself when nothing of it exists.
fn resolved(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut rest = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(existing) {
            return rest
                .iter()
                .rev()
                .fold(real, |acc: PathBuf, part| acc.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// A folder that is one itself, not a link to one.
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

/// The path as people write it.
fn display(path: &Path) -> String {
    imperium_tools::plain_path(path)
}

/// Hands a file or folder to the operating system's default program for it.
fn open_with_system(path: &Path) -> Result<(), String> {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("explorer");
        command.arg(path);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(path);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // On Windows the daemon's own job ends its children with it; a folder or file opened for the
    // user is theirs, and stays open when the daemon exits. The job allows the breakaway, and
    // where it does not (an outer job that forbids it) the program starts inside it.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        if command
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        command.creation_flags(0);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("could not open {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A root inside, or holding, the configuration or data folder is refused; the default and
    /// any folder beside them are not.
    #[test]
    fn a_root_in_or_around_the_own_folders_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::create_dir_all(paths.data_dir()).unwrap();
        let default = imperium_config::default_workspaces_root(&paths);
        for refused in [
            paths.config_dir().to_path_buf(),
            paths.config_dir().join("plugins"),
            paths.data_dir().to_path_buf(),
            paths.data_dir().join("runtimes"),
            default.join("nested"),
            home.path().to_path_buf(),
            // Spelt with `..`, it is still inside.
            home.path()
                .join("elsewhere")
                .join("..")
                .join("config")
                .join("x"),
        ] {
            assert!(
                overlaps_own_folders(&refused, &default, &paths).is_some(),
                "{}",
                refused.display()
            );
        }
        for allowed in [
            default.clone(),
            home.path().join("elsewhere"),
            home.path().join("configuration"),
            home.path().join("data-moved").join("w"),
        ] {
            assert_eq!(
                overlaps_own_folders(&allowed, &default, &paths),
                None,
                "{}",
                allowed.display()
            );
        }
    }

    /// A link to the configuration folder is followed: it is the folder.
    #[cfg(unix)]
    #[test]
    fn a_link_to_the_configuration_folder_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let link = home.path().join("link");
        std::os::unix::fs::symlink(paths.config_dir(), &link).unwrap();
        let default = imperium_config::default_workspaces_root(&paths);
        assert!(overlaps_own_folders(&link.join("w"), &default, &paths).is_some());
    }
}
