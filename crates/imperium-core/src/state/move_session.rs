//! Moving a session to another project (environment), or out of all of them: `session.move`.
//!
//! A move is the session's record written for the new project and the session continued from it, as
//! after a daemon restart ([`DaemonState::resume_from_meta`]). So the target's folders, rules,
//! path grants, isolation tier and limits apply because the session starts there, and what lives
//! only in the running session (the calls allowed "for the rest of the session") ends with it.
//! What the record would carry over is dropped here: a subfolder of the old project, the caller
//! key and the release mark.
//!
//! Nothing is stopped for a move: a session with work going on is refused with the reason. While
//! one is moving, clients' calls on it, its archive and its deletion are refused.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use imperium_api::PermissionMode;
use imperium_engine::Session;
use imperium_protocol::methods::{
    EnvironmentInfo, SESSION_UPDATED, SessionMoveParams, SessionMoveResult, SessionWorktree,
    UNSORTED_ENVIRONMENT,
};
use imperium_protocol::session::{AgentStatus, ROOT_AGENT, SessionEvent, SessionStatus};
use serde_json::Value;

use super::helpers::{recorded_unattended, same_path};
use super::move_reach::{Reach, widened};
use super::{DaemonState, Placement, write_meta};
use crate::workspaces;

/// A session that is being moved; dropping it ends the claim.
struct Moving<'a> {
    state: &'a DaemonState,
    id: String,
}

impl Drop for Moving<'_> {
    fn drop(&mut self) {
        self.state.moving_ids().remove(&self.id);
    }
}

/// Where a session is going and what it works with there.
struct Plan {
    /// `None`: out of every project.
    target: Option<EnvironmentInfo>,
    /// The folders its tools use; empty for Home, whose sessions work in their scratch folder.
    folders: Vec<String>,
    worktrees: Vec<SessionWorktree>,
    mode: PermissionMode,
}

impl Plan {
    fn environment_id(&self) -> &str {
        self.target
            .as_ref()
            .map_or(UNSORTED_ENVIRONMENT, |env| env.id.as_str())
    }

    fn name(&self) -> &str {
        project_name(self.target.as_ref())
    }

    /// The session's record in the new project. `folders` are the plan's, where a scratch folder
    /// moved with the session; `own_folder` says that it works in that one.
    fn record(&self, record: &Value, folders: &[String], own_folder: bool) -> Value {
        let mut meta = record.clone();
        let Some(fields) = meta.as_object_mut() else {
            return meta;
        };
        for key in [
            "subfolder",
            "root_ids",
            super::caller_keys::META_FIELD,
            super::release::META_FIELD,
        ] {
            fields.remove(key);
        }
        fields.insert("environment_id".into(), self.environment_id().into());
        if let Some(first) = folders.first() {
            fields.insert("project_dir".into(), first.clone().into());
        }
        fields.insert("folders".into(), serde_json::json!(folders));
        fields.insert("worktrees".into(), serde_json::json!(self.worktrees));
        fields.insert("permission_mode".into(), self.mode.as_str().into());
        fields.insert("own_folder".into(), own_folder.into());
        meta
    }
}

/// The folder a session's scratch folder was moved from and to.
struct MovedScratch {
    from: PathBuf,
    /// `from` with every link in it followed, as a session may name its folder.
    real: PathBuf,
    to: PathBuf,
}

impl MovedScratch {
    fn undo(&self) {
        if let Err(error) = std::fs::rename(&self.to, &self.from) {
            tracing::warn!(from = %self.to.display(), to = %self.from.display(), %error, "could not put a session's scratch folder back");
        }
    }

    /// `folder`, at its new place when it is in the scratch folder.
    fn follow(&self, folder: &str) -> String {
        let folder_path = Path::new(folder);
        folder_path
            .strip_prefix(&self.from)
            .or_else(|_| folder_path.strip_prefix(&self.real))
            .map_or_else(
                |_| folder.to_string(),
                |rest| {
                    // Joining an empty rest would add a trailing separator.
                    if rest.as_os_str().is_empty() {
                        self.to.display().to_string()
                    } else {
                        self.to.join(rest).display().to_string()
                    }
                },
            )
    }
}

fn project_name(env: Option<&EnvironmentInfo>) -> &str {
    env.map_or("Unsorted", |env| env.name.as_str())
}

/// The stricter of two modes ([`PermissionMode::ALL`] goes from the strictest to the loosest).
pub(crate) fn stricter(a: PermissionMode, b: PermissionMode) -> PermissionMode {
    // `ask` asks for allow-listed calls and `dont_ask` runs them: only `plan` is within both.
    if matches!(
        (a, b),
        (PermissionMode::Ask, PermissionMode::DontAsk)
            | (PermissionMode::DontAsk, PermissionMode::Ask)
    ) {
        return PermissionMode::Plan;
    }
    PermissionMode::ALL
        .into_iter()
        .find(|mode| *mode == a || *mode == b)
        .unwrap_or(PermissionMode::Plan)
}

/// The records of the session's own worktrees in `env`: each worktree stands in for the folders of
/// `env` that are in its repository. Refused when `env` has none for one of them, since the
/// session would lose the branch it works on.
fn carried_worktrees(
    env: &EnvironmentInfo,
    own: &[SessionWorktree],
) -> Result<Vec<SessionWorktree>, String> {
    if own.is_empty() {
        return Ok(Vec::new());
    }
    let in_repositories: Vec<(&String, PathBuf)> = if env.runtime.is_remote() {
        Vec::new()
    } else {
        env.folders
            .iter()
            .filter_map(|folder| Some((folder, crate::worktrees::repository(Path::new(folder))?)))
            .collect()
    };
    let mut carried: Vec<SessionWorktree> = Vec::new();
    for tree in own {
        if carried.iter().any(|known| known.repo == tree.repo) {
            continue;
        }
        let before = carried.len();
        for (folder, _) in in_repositories
            .iter()
            .filter(|(_, repo)| same_path(&repo.display().to_string(), &tree.repo))
        {
            let known = own
                .iter()
                .find(|known| known.folder == **folder && known.repo == tree.repo);
            carried.push(match known {
                Some(known) => {
                    worktree_root(known)?;
                    known.clone()
                }
                None => SessionWorktree {
                    folder: (*folder).clone(),
                    path: place_in_worktree(tree, folder)?,
                    ..tree.clone()
                },
            });
        }
        if carried.len() == before {
            return Err(format!(
                "it works on a git worktree of {}, and the project {} has no folder in that \
                 repository. Add the repository to the project, or start a new session there",
                tree.repo, env.name
            ));
        }
    }
    Ok(carried)
}

fn unusable(tree: &SessionWorktree, error: &str) -> String {
    format!("its git worktree {} cannot be used: {error}", tree.path)
}

/// The top of the worktree `tree`, by its repository's own list. Refused when a link stands at the
/// recorded folder or above it in the worktree: an agent may have put it there, and the session
/// would work where the link leads while the user is told the recorded folder.
fn worktree_root(tree: &SessionWorktree) -> Result<PathBuf, String> {
    crate::worktrees::registered_root(Path::new(&tree.repo), Path::new(&tree.path))
        .map(PathBuf::from)
        .map_err(|error| unusable(tree, &error))
}

/// Where `folder`, in the repository of `tree`, is inside that worktree. Refused when a link there
/// leads anywhere else, as for [`worktree_root`].
fn place_in_worktree(tree: &SessionWorktree, folder: &str) -> Result<String, String> {
    let gone = |error: String| unusable(tree, &error);
    let root = worktree_root(tree)?;
    let real = |path: &str| {
        Path::new(path)
            .canonicalize()
            .map_err(|error| gone(error.to_string()))
    };
    let (repo, folder) = (real(&tree.repo)?, real(folder)?);
    let inside = folder
        .strip_prefix(&repo)
        .map_err(|error| gone(error.to_string()))?;
    if inside.as_os_str().is_empty() {
        return Ok(root.display().to_string());
    }
    let path = root.join(inside);
    if !path.is_dir() {
        return Err(gone(format!("it has no folder {}", inside.display())));
    }
    // Also another worktree inside this one is not its folder.
    let holder = crate::worktrees::registered_root(Path::new(&tree.repo), &path);
    if holder.map(PathBuf::from).as_ref() != Ok(&root) {
        return Err(gone(format!(
            "its folder {} is a link, or leads out of it",
            inside.display()
        )));
    }
    Ok(path.display().to_string())
}

impl DaemonState {
    fn moving_ids(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<String>> {
        self.moving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether session `id` is being moved to another project right now.
    pub(crate) fn is_moving(&self, id: &str) -> bool {
        self.moving_ids().contains(id)
    }

    /// `session.move`: moves a session to another project, or answers what it would gain there
    /// when the user has not agreed to all of it. An error says why the session cannot be moved
    /// now; nothing changed then.
    pub fn move_session(&self, params: &SessionMoveParams) -> Result<SessionMoveResult, String> {
        self.try_move(params)
            .map_err(|why| format!("This session cannot be moved: {why}."))
    }

    fn try_move(&self, params: &SessionMoveParams) -> Result<SessionMoveResult, String> {
        let id = params.session_id.as_str();
        if !self.moving_ids().insert(id.to_string()) {
            return Err("it is being moved already".into());
        }
        let _moving = Moving {
            state: self,
            id: id.to_string(),
        };
        let session = self.session(id).ok_or_else(|| {
            if self.is_archived(id) {
                "it is archived: unarchive it, then move it".to_string()
            } else {
                format!("there is no session {id}")
            }
        })?;
        let placement = self.placement(id);
        self.check_movable(&session, &placement)?;
        let current = placement
            .environment_id
            .as_deref()
            .and_then(|env| self.environments.get(env));
        let target = match params.environment_id.as_deref() {
            Some(env) => Some(
                self.environments
                    .get(env)
                    .ok_or_else(|| format!("there is no project {env:?}"))?,
            ),
            None => None,
        };
        // A session with no environment recorded at all may be listed under the project its folder
        // is in, so it can still be moved out of it.
        let already = match &target {
            Some(env) => placement.environment_id.as_deref() == Some(env.id.as_str()),
            None => placement.environment_id.is_some() && current.is_none(),
        };
        if already {
            return Err(format!(
                "it is already in {}",
                project_name(target.as_ref())
            ));
        }
        let plan = self.plan_move(&session, &placement, target)?;
        let widens = {
            let from = self.reach(
                current.as_ref(),
                &placement.folders,
                placement.worktrees.is_empty(),
            );
            let to = self.reach(
                plan.target.as_ref(),
                &plan.folders,
                plan.worktrees.is_empty(),
            );
            widened(&from, &to, &self.settings(), placement.read_only)
        };
        if widens.iter().any(|line| !params.accepted.contains(line)) {
            return Ok(SessionMoveResult {
                moved: false,
                widens,
            });
        }
        self.carry_out(session, &placement, current.as_ref(), &plan, &widens)?;
        Ok(SessionMoveResult {
            moved: true,
            widens,
        })
    }

    /// Refuses to move a session that belongs to its project, or that has something going on which
    /// a move would cut off.
    pub(super) fn check_movable(
        &self,
        session: &Session,
        placement: &Placement,
    ) -> Result<(), String> {
        let id = session.id();
        let refused = |why: &str| Err(why.to_string());
        if placement.persistent || placement.project_agent {
            return refused("it is a persistent agent of its project, which cannot be moved");
        }
        if self.eval_run(id).is_some() {
            return refused("it is an evaluation session, which cannot be moved");
        }
        if session.has_permission_envelope() {
            return refused(
                "it runs under permissions approved for its folder alone; it can be moved once \
                 they have expired",
            );
        }
        if session.is_asking() {
            return refused("it waits for your answer: answer it, then move it");
        }
        match session.status().0 {
            SessionStatus::Working => {
                return refused("a turn is running: wait for it to end, then move it");
            }
            SessionStatus::Paused => {
                return refused(
                    "its work is paused: resume it and wait for the turn to end, then move it",
                );
            }
            SessionStatus::NeedsModel => {
                return refused("it waits for a model: choose one, then move it");
            }
            // A failed turn that nobody has to answer, and nothing going on.
            SessionStatus::NeedsAttention
            | SessionStatus::Idle
            | SessionStatus::Watching
            | SessionStatus::Merged => {}
        }
        if session
            .agents()
            .iter()
            .any(|agent| agent.agent_id != ROOT_AGENT && agent.status == AgentStatus::Running)
        {
            return refused("a subagent is still working: wait for it to end, then move it");
        }
        // A queue that cannot be read may hold something.
        if session.queue(None).map_or(true, |queue| !queue.is_empty()) {
            return refused("messages are queued: let them run or remove them, then move it");
        }
        let commands = session.workspace().processes().active_commands();
        if !commands.is_empty() {
            return Err(format!(
                "background commands are running: {}. Stop them, then move it",
                commands.join("; ")
            ));
        }
        if !self.terminals().list(id).is_empty() {
            return refused("it has a terminal open: close it, then move it");
        }
        if self.watched().iter().any(|(watching, ..)| watching == id) {
            return refused("it watches a pull request: stop watching it, then move it");
        }
        Ok(())
    }

    /// What the session works with in `target`, or why it cannot go there.
    fn plan_move(
        &self,
        session: &Session,
        placement: &Placement,
        target: Option<EnvironmentInfo>,
    ) -> Result<Plan, String> {
        let settings = self
            .environment_settings(target.as_ref().map(|env| env.id.as_str()))
            .settings;
        let unattended = session.is_background()
            || self
                .session_record(session.id())
                .is_some_and(|record| recorded_unattended(&record));
        let default = if unattended {
            self.unattended_mode(&settings)
        } else {
            settings.permissions.mode
        };
        let mode = stricter(session.permission_mode(), default);
        let Some(env) = target else {
            if let Some(tree) = placement.worktrees.first() {
                return Err(format!(
                    "it works on a git worktree of {}, which only a project with that repository \
                     keeps",
                    tree.repo
                ));
            }
            if session.workspace().runtime().is_some() {
                return Err(
                    "its folders are not on this computer, and only a project says how to reach \
                     them"
                        .into(),
                );
            }
            return Ok(Plan {
                target: None,
                folders: placement.folders.clone(),
                worktrees: Vec::new(),
                mode,
            });
        };
        if env.folders.is_empty() && !env.builtin {
            return Err(format!(
                "the project {} has no folders yet, so add one to it first",
                env.name
            ));
        }
        let worktrees = carried_worktrees(&env, &placement.worktrees)?;
        Ok(Plan {
            folders: crate::worktrees::apply(&env.folders, &worktrees),
            target: Some(env),
            worktrees,
            mode,
        })
    }

    /// What a session with `folders` may do in `env`. `shared`: it works in the project's own
    /// folders, not on worktrees of its own.
    fn reach(&self, env: Option<&EnvironmentInfo>, folders: &[String], shared: bool) -> Reach {
        let settings = self.environment_settings(env.map(|env| env.id.as_str()));
        let remote = env.is_some_and(|env| env.runtime.is_remote());
        let base = self.settings();
        // The names only: no secret is read, and a server the user configured is in every project.
        let servers = env
            .filter(|_| !remote)
            .and_then(|env| env.folders.first())
            .map(|first| {
                let first = Path::new(first);
                let held = crate::project_trust::verified(&self.paths, &settings.settings, first);
                crate::mcp::session_servers(&held, first, |_| Ok(None))
                    .0
                    .into_iter()
                    .map(|server| server.name)
                    .filter(|name| !base.mcp.servers.contains_key(name))
                    .collect()
            })
            .unwrap_or_default();
        Reach {
            name: project_name(env).to_string(),
            permissions: env.map(|env| env.permissions.clone()).unwrap_or_default(),
            plugins: env.map(|env| env.plugins.clone()).unwrap_or_default(),
            runtime: env.map(|env| env.runtime.clone()).unwrap_or_default(),
            folders: folders.to_vec(),
            project_worktrees: shared
                && !remote
                && env.is_some_and(|env| {
                    env.project_worktrees
                        && env
                            .folders
                            .iter()
                            .any(|folder| crate::worktrees::in_repository(Path::new(folder)))
                }),
            session_gh: env.is_some_and(|env| base.github.session_gh.contains(&env.id)),
            servers,
            settings,
        }
    }

    /// The session's record as it is on disk.
    pub(crate) fn session_record(&self, id: &str) -> Option<Value> {
        std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
    }

    /// Moves the session: its scratch folder and record under the working-folders lock, then the
    /// session itself, continued from the new record. The running session is replaced only once
    /// the new one started; a failure puts the folder and the record back.
    fn carry_out(
        &self,
        session: Arc<Session>,
        placement: &Placement,
        current: Option<&EnvironmentInfo>,
        plan: &Plan,
        widens: &[String],
    ) -> Result<(), String> {
        let id = session.id().to_string();
        let (before, scratch) = self.write_move(&session, placement, plan)?;
        let undo = || {
            if let Some(scratch) = &scratch {
                scratch.undo();
            }
            let _meta = self.lock_meta();
            if let Err(error) = write_meta(&self.meta_path(&id), &before.to_string()) {
                tracing::warn!(session = %id, %error, "could not put the session's record back");
            }
        };
        let Some(after) = self.session_record(&id) else {
            undo();
            return Err("its record could not be read back".into());
        };
        // Said in the session as it was, so the journal the new one starts from has it.
        let from = project_name(current);
        session.notify(SessionEvent::Notice {
            message: moved_notice(from, plan.name(), widens),
        });
        // The new session takes the journal, which one session at a time may hold.
        session.release_journal();
        let resumed = self.resume_from_meta(&id, &after, &self.journal_path(&id), false);
        let moved = match resumed {
            Ok((moved, _)) => moved,
            Err(error) => {
                undo();
                if let Err(error) = session.retake_journal() {
                    tracing::warn!(session = %id, %error, "could not take the journal back");
                }
                session.notify(SessionEvent::Notice {
                    message: format!("The move failed, and this session is still in {from}."),
                });
                return Err(format!(
                    "it could not be started in {}: {error}",
                    plan.name()
                ));
            }
        };
        // The old session ends here; its clients follow the new one.
        session.close_journal();
        drop(session);
        self.forget_caller_key(&id);
        self.forget_release(&id);
        let summary = self.summary(&moved);
        moved.report(&format!(
            "The user moved this session from the project {from} to {}. Its folders are now {}. \
             Path grants and approvals given before the move no longer apply.",
            plan.name(),
            summary.folders.join(", ")
        ));
        tracing::info!(session = %id, from, to = plan.name(), "moved the session to another project");
        self.announce(SESSION_UPDATED, summary);
        // A temporary environment goes with its last session.
        if let Some(old) = current {
            self.sweep_temporary_environment(&old.id);
        }
        Ok(())
    }

    /// Checks the session once more and moves its scratch folder and record, all under the
    /// working-folders lock. Returns the record as it was, and the scratch folder that moved.
    fn write_move(
        &self,
        session: &Arc<Session>,
        placement: &Placement,
        plan: &Plan,
    ) -> Result<(Value, Option<MovedScratch>), String> {
        let id = session.id();
        let _workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !self
            .session(id)
            .is_some_and(|running| Arc::ptr_eq(&running, session))
        {
            return Err("it was archived, deleted or restarted meanwhile; try again".into());
        }
        self.check_movable(session, placement)?;
        // The file pane's directory handles would keep the folder in place on Windows.
        let _files = self.files.pause(&[id.to_string()]);
        let scratch = match &placement.environment_id {
            Some(from) => self.move_scratch(id, from, plan.environment_id())?,
            None => None,
        };
        let folders: Vec<String> = match &scratch {
            Some(scratch) => plan.folders.iter().map(|f| scratch.follow(f)).collect(),
            None => plan.folders.clone(),
        };
        // A Home session taken out of every project goes on in its scratch folder.
        let own_folder = plan.target.is_none()
            && scratch
                .as_ref()
                .is_some_and(|scratch| folders.first() == Some(&scratch.to.display().to_string()));
        let written = {
            let _meta = self.lock_meta();
            self.session_record(id)
                .filter(Value::is_object)
                .ok_or_else(|| "its record is missing".to_string())
                .and_then(|before| {
                    let after = plan.record(&before, &folders, own_folder);
                    write_meta(&self.meta_path(id), &after.to_string())
                        .map_err(|error| format!("its record could not be saved: {error}"))?;
                    Ok(before)
                })
        };
        match written {
            Ok(before) => Ok((before, scratch)),
            Err(why) => {
                if let Some(scratch) = &scratch {
                    scratch.undo();
                }
                Err(why)
            }
        }
    }

    /// Moves the session's scratch folder, with what is in it, to its place under the project
    /// `to`. `None` when it has none.
    fn move_scratch(&self, id: &str, from: &str, to: &str) -> Result<Option<MovedScratch>, String> {
        let root = self.workspaces_root();
        let Some(from) = workspaces::session_dir(&root, from, id).filter(|dir| dir.is_dir()) else {
            return Ok(None);
        };
        let failed = |error: std::io::Error| format!("its scratch folder did not move: {error}");
        let to = workspaces::ensure_session_dir(&root, to, id).map_err(failed)?;
        // Made with the folders above it; only an empty one is taken away again.
        std::fs::remove_dir(&to).map_err(failed)?;
        let real = from
            .canonicalize()
            .map(|real| PathBuf::from(imperium_tools::plain_path(&real)))
            .map_err(failed)?;
        std::fs::rename(&from, &to).map_err(failed)?;
        Ok(Some(MovedScratch { from, real, to }))
    }
}

/// What the transcript says about a move, with what the user agreed to.
fn moved_notice(from: &str, to: &str, widens: &[String]) -> String {
    let moved = format!(
        "This session was moved from {from} to {to}. It has {to}'s folders and permissions; what \
         it was allowed before the move no longer applies."
    );
    if widens.is_empty() {
        moved
    } else {
        format!("{moved} You agreed to: {}", widens.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stricter_mode_wins_whichever_side_it_is_on() {
        use PermissionMode::{Default, Full, Plan};
        assert_eq!(stricter(Full, Default), Default);
        assert_eq!(stricter(Default, Full), Default);
        assert_eq!(stricter(Plan, Full), Plan);
        assert_eq!(stricter(Full, Full), Full);
    }

    #[test]
    fn a_folder_in_the_scratch_folder_follows_it() {
        let scratch = MovedScratch {
            from: PathBuf::from("/w/home/sessions/a"),
            real: PathBuf::from("/real/home/sessions/a"),
            to: PathBuf::from("/w/unsorted/sessions/a"),
        };
        let shown = |path: &Path| path.display().to_string();
        assert_eq!(
            scratch.follow(&shown(&scratch.from)),
            shown(&scratch.to),
            "the folder itself"
        );
        assert_eq!(
            scratch.follow(&shown(&scratch.from.join("out"))),
            shown(&scratch.to.join("out"))
        );
        assert_eq!(
            scratch.follow(&shown(&scratch.real.join("out"))),
            shown(&scratch.to.join("out"))
        );
        assert_eq!(scratch.follow("/work/a"), "/work/a");
    }

    #[test]
    fn the_new_record_drops_what_the_old_project_gave() {
        let plan = Plan {
            target: None,
            folders: vec!["/work".into()],
            worktrees: Vec::new(),
            mode: PermissionMode::Ask,
        };
        let record = serde_json::json!({
            "environment_id": "a",
            "project_dir": "/work/sub",
            "folders": ["/work/sub"],
            "permission_mode": "full",
            "subfolder": "/work/sub",
            "root_ids": [{"folder": "x", "path": "x", "id": "x"}],
            "caller_key_sha256": "00",
            "release_on_idle": true,
            "title": "Kept",
        });
        assert_eq!(
            plan.record(&record, &plan.folders, false),
            serde_json::json!({
                "environment_id": UNSORTED_ENVIRONMENT,
                "project_dir": "/work",
                "folders": ["/work"],
                "worktrees": [],
                "permission_mode": "ask",
                "own_folder": false,
                "title": "Kept",
            })
        );
    }
}
