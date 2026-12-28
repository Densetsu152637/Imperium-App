//! Archiving sessions. An archived session stops running and is not resumed after a restart,
//! but its journal and record are kept: it stays listed (with `archived`), its history can still
//! be read, and unarchiving resumes it where it left off.
//!
//! Sessions are also archived on their own, the way Claude's desktop app tidies its list: once
//! the pull request a session watches is merged or closed (`sessions.auto_archive_on_pr_close`,
//! on by default), and after a number of days without activity
//! (`sessions.auto_archive_after_days`, off by default). A session that is working, waiting on
//! the user (an approval, a usage limit, a model), has queued messages, is pinned, or is a
//! project agent is never archived on its own. A session the user stopped is not idle-done:
//! it is archived only by the idle check, once it has been idle for the configured days.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_engine::Session;
use imperium_protocol::methods::{SESSION_UPDATED, SessionSummary};
use imperium_protocol::session::{
    AgentEvent, AgentStatus, KnowledgeStatus, ROOT_AGENT, SessionEvent, SessionStatus,
};
use serde_json::Value;

use super::{CreateError, DaemonState, same_path, write_meta};

/// How often the daemon looks for sessions idle long enough to archive.
const IDLE_CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// The first look, a little after the daemon starts.
const FIRST_IDLE_CHECK_AFTER: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long an archived session is kept to take back the permission request it waits on.
const WITHDRAW_WITHIN: Duration = Duration::from_secs(2);

/// The archived sessions whose worktrees are to be removed (`worktrees.cleanup = "on-archive"`),
/// done one at a time by a single worker thread that runs only while there is work.
#[derive(Debug, Default)]
pub(super) struct Cleanups {
    /// Waiting for the worker.
    queue: std::collections::VecDeque<String>,
    /// Queued or being cleaned: such a session cannot be unarchived until it is done.
    cleaning: std::collections::HashSet<String>,
    /// Whether the worker thread is running.
    running: bool,
}

/// Ends one session's cleanup, however the worker leaves it: the session may be unarchived
/// again. If the worker is panicking, it also lets a new worker start and frees what was queued
/// behind it, which would otherwise never be cleaned or unarchived.
struct CleanupDone<'a> {
    state: &'a DaemonState,
    id: String,
}

/// A session claimed for an `on-merge` cleanup ([`DaemonState::claim_cleanup`]); dropping it
/// lets the session be unarchived again.
pub(super) struct CleanupClaim<'a> {
    state: &'a DaemonState,
    id: String,
}

impl Drop for CleanupClaim<'_> {
    fn drop(&mut self) {
        self.state.cleanups().cleaning.remove(&self.id);
    }
}

impl Drop for CleanupDone<'_> {
    fn drop(&mut self) {
        let mut cleanups = self.state.cleanups();
        cleanups.cleaning.remove(&self.id);
        if std::thread::panicking() {
            cleanups.running = false;
            let queued: Vec<String> = cleanups.queue.drain(..).collect();
            for id in queued {
                cleanups.cleaning.remove(&id);
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    #[error(
        "session {0}: its worktrees are being removed after it was archived; try again in a moment"
    )]
    Cleaning(String),
    #[error("session {0} was imported: it is read-only and cannot be continued")]
    Imported(String),
    #[error("no session {0:?}")]
    NotFound(String),
    #[error("session {0} is a persistent or project agent, which runs while the daemon does")]
    Persistent(String),
    #[error("session {0} is being moved to another project; try again in a moment")]
    Moving(String),
    #[error("could not record the archive: {0}")]
    Record(#[from] std::io::Error),
    #[error(transparent)]
    Resume(#[from] CreateError),
}

fn now_ms(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH).map_or(0, |since| {
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
    })
}

fn read_meta(path: &Path) -> Option<Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

impl DaemonState {
    pub(crate) fn journal_path(&self, id: &str) -> std::path::PathBuf {
        self.paths
            .data_dir()
            .join("sessions")
            .join(format!("{id}.jsonl"))
    }

    pub(super) fn archived_map(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, SessionSummary>> {
        self.archived
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Lists a session recorded as archived, from its meta file and journal.
    pub(super) fn remember_archived(&self, id: &str, meta: &Value, journal: &Path) {
        let project = meta["project_dir"].as_str().unwrap_or_default().to_string();
        let folders = meta["folders"]
            .as_array()
            .map(|folders| {
                folders
                    .iter()
                    .filter_map(|folder| folder.as_str().map(str::to_string))
                    .collect()
            })
            .filter(|folders: &Vec<String>| !folders.is_empty())
            .unwrap_or_else(|| vec![project.clone()]);
        let title = meta["title"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| {
                super::titles::from_first_message(&title_from(&imperium_engine::journal_events(
                    journal,
                )))
            });
        let marks = super::SessionMarks::read(meta);
        let summary = SessionSummary {
            session_id: id.to_string(),
            project_dir: project,
            environment_id: meta["environment_id"].as_str().map(str::to_string),
            folders,
            model: imperium_engine::journalled_model(journal)
                .or_else(|| meta["model"].as_str().map(str::to_string)),
            effort: meta["effort"].as_str().map(str::to_string),
            permission_mode: meta["permission_mode"].as_str().map(str::to_string),
            // An archived session calls no model.
            reasoning: false,
            effort_sent: None,
            isolation: meta["isolation"].as_str().unwrap_or_default().to_string(),
            // An archived session runs no command.
            isolation_notice: None,
            title,
            status: serde_json::from_value(meta["status"].clone()).unwrap_or(SessionStatus::Idle),
            status_detail: meta["status_detail"].as_str().map(str::to_string),
            resume_policy: self.resume_policy(),
            background: meta["background"] == true,
            hold: None,
            pinned: meta["pinned"] == true,
            persistent: false,
            worktrees: serde_json::from_value(meta["worktrees"].clone()).unwrap_or_default(),
            archived: true,
            archived_at: meta["archived_at"].as_u64(),
            created_at: super::created_at(journal),
            branched_from: serde_json::from_value(meta["branched_from"].clone()).ok(),
            comparison_id: meta["comparison_id"].as_str().map(str::to_string),
            read_only: meta["read_only"] == true,
            started_by: serde_json::from_value(meta["started_by"].clone()).ok(),
            pull_request_url: meta["pull_request_url"].as_str().map(str::to_string),
            capped: meta["capped"].as_bool().filter(|capped| *capped),
            // Its placement may be gone while it is archived: its recorded environment and
            // starter count too, so the client unarchives it on the user's own connection
            // whenever the daemon might ask for that.
            harness: None,
            // What the session's record says it ran: a Ratio harness is code, else chat.
            mode: Some(match meta["harness"]["name"].as_str() {
                Some(name) if name != "native" => imperium_protocol::methods::SessionMode::Code,
                _ => imperium_protocol::methods::SessionMode::Chat,
            }),
            further_by_mode_only: self.further_by_mode_only(id).then_some(true),
            reaches_further: self.session_reaches_further(id)
                || meta["started_by"].is_object()
                || meta["environment_id"]
                    .as_str()
                    .and_then(|env| self.environments().get(env))
                    .is_some_and(|env| crate::rpc::widening_permissions(&env.permissions)),
            kind: marks.kind,
            workflow: self.workflow_runs.shown(id, marks.workflow),
            imported_from: marks.imported_from,
            away: marks.away,
            open_requests: None,
        };
        self.archived_map().insert(id.to_string(), summary);
    }

    /// Archived sessions, as lists show them.
    pub fn archived_sessions(&self) -> Vec<SessionSummary> {
        let mut sessions: Vec<_> = self.archived_map().values().cloned().collect();
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        sessions
    }

    /// Renames an archived session, or clears its title (`None`: its first message is shown).
    /// False when no archived session has this id.
    pub(super) fn rename_archived(&self, id: &str, title: Option<String>) -> std::io::Result<bool> {
        let summary = {
            let mut archived = self.archived_map();
            let Some(summary) = archived.get_mut(id) else {
                return Ok(false);
            };
            summary.title = title.clone().unwrap_or_else(|| {
                super::titles::from_first_message(&title_from(&imperium_engine::journal_events(
                    &self.journal_path(id),
                )))
            });
            summary.clone()
        };
        self.record_title(id, title.as_deref(), true)?;
        self.announce(SESSION_UPDATED, summary);
        Ok(true)
    }

    /// Stops listing an archived session (it is being deleted); its summary, if it was one.
    pub(super) fn take_archived(&self, id: &str) -> Option<SessionSummary> {
        self.archived_map().remove(id)
    }

    /// An archived session's events, read from its journal.
    pub fn archived_history(&self, id: &str) -> Option<Vec<AgentEvent>> {
        self.archived_map()
            .contains_key(id)
            .then(|| imperium_engine::journal_events(&self.journal_path(id)))
    }

    /// A session's title and every event it has emitted, for exporting its transcript: a
    /// running session's history, or an archived one's journal. `None` when there is no such
    /// session.
    pub fn transcript_source(&self, id: &str) -> Option<(String, Vec<AgentEvent>)> {
        if let Some(session) = self.session(id) {
            let title = self.summary(&session).title;
            return Some((title, session.subscribe_with_history().0));
        }
        let title = self.archived_map().get(id)?.title.clone();
        Some((title, self.archived_history(id)?))
    }

    /// Whether the session is archived.
    pub(crate) fn is_archived(&self, id: &str) -> bool {
        self.archived_map().contains_key(id)
    }

    /// Takes a frozen session out of memory before a hand-over writes its files. Unlike
    /// [`Self::archive`] it keeps the worktrees, the environment and the record. Returns the
    /// session when it was loaded: while the caller holds it, its subscriptions stay open, and
    /// they follow the one [`Self::load_returned`] puts in its place.
    #[cfg(feature = "handover")]
    pub(super) fn unload_for_return(&self, id: &str) -> Result<Option<Arc<Session>>, String> {
        let _workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_moving(id) {
            return Err(format!(
                "session {id} is being moved to another project; try again in a moment"
            ));
        }
        let Some(session) = self.session(id) else {
            return Ok(None);
        };
        let working = session
            .agents()
            .iter()
            .any(|agent| agent.status == AgentStatus::Running);
        if working && !session.is_stopped() {
            session.stop();
            session.abandon_kept_turn();
            record_stop_over(id, &self.journal_path(id));
        }
        run_blocking(|| session.stop_processes_now());
        session.close_journal();
        self.forget_session(id);
        Ok(Some(session))
    }

    /// Loads a session that is this computer's again. A failure leaves it for the next resume.
    #[cfg(feature = "handover")]
    pub(super) fn load_returned(&self, id: &str) {
        if self.session(id).is_some() {
            return;
        }
        let loaded = if self.is_archived(id) {
            self.unarchive(id)
                .map(drop)
                .map_err(|error| error.to_string())
        } else {
            match read_meta(&self.meta_path(id)) {
                Some(meta) => self
                    .resume_from_meta(id, &meta, &self.journal_path(id), false)
                    .map(|(session, _)| {
                        let summary = self.summary(&session);
                        self.announce(SESSION_UPDATED, &summary);
                    })
                    .map_err(|error| error.to_string()),
                None => Err("it has no record here".into()),
            }
        };
        if let Err(error) = loaded {
            tracing::info!(%error, "the returned session stays closed until it is resumed");
        }
    }

    /// Archives a running session: records it, stops it, and tells every client. A turn that is
    /// running, or waiting on a permission, is cancelled with every call it has open. Archiving
    /// an archived session changes nothing.
    pub fn archive(&self, id: &str) -> Result<SessionSummary, ArchiveError> {
        self.archive_at(id, SystemTime::now(), false)
    }

    /// Archives an environment's persistent agent session that was turned off, so it keeps its
    /// history like any other session. Turning the agent back on takes it out of the archive.
    pub fn archive_retired_agent(&self, id: &str) -> Result<SessionSummary, ArchiveError> {
        self.archive_at(id, SystemTime::now(), true)
    }

    /// Takes an archived session out of the archive without resuming it, for a persistent agent
    /// that is turned back on and resumes it itself. False when it was not archived.
    pub fn reclaim_archived(&self, id: &str) -> bool {
        if self.take_archived(id).is_none() {
            return false;
        }
        let unarchived = self.modify_meta(id, |fields| {
            for key in [
                "archived",
                "archived_at",
                "status",
                "status_detail",
                "pull_request_url",
            ] {
                fields.remove(key);
            }
        });
        if let Err(error) = unarchived {
            tracing::warn!(session = %id, %error, "could not unarchive the session's metadata");
        }
        true
    }

    fn archive_at(
        &self,
        id: &str,
        now: SystemTime,
        retired_agent: bool,
    ) -> Result<SessionSummary, ArchiveError> {
        let (summary, idle) = self.archive_locked(id, now, retired_agent)?;
        // After the working-folders lock is let go: removing a worktree runs git, which must not
        // hold up every other change to the working folders.
        if idle.is_some() {
            self.forget_release(id);
        }
        if let Some(idle) = idle {
            self.clean_worktrees_after_archive(id, idle);
            // Its last session archived, a temporary environment has served its task.
            if let Some(environment) = &summary.environment_id {
                self.sweep_temporary_environment(environment);
            }
        }
        Ok(summary)
    }

    /// Archives the session under the working-folders lock. Returns the summary and, when the
    /// session was archived now (not already), whether it was idle with nothing queued.
    fn archive_locked(
        &self,
        id: &str,
        now: SystemTime,
        retired_agent: bool,
    ) -> Result<(SessionSummary, Option<bool>), ArchiveError> {
        let _workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(summary) = self.archived_map().get(id) {
            return Ok((summary.clone(), None));
        }
        // A session that runs elsewhere stays in the list; the idle archive skips it too.
        if self.handover_refusal(id).is_some() {
            return Err(ArchiveError::Moving(id.to_string()));
        }
        if self.is_moving(id) {
            return Err(ArchiveError::Moving(id.to_string()));
        }
        let session = self
            .session(id)
            .ok_or_else(|| ArchiveError::NotFound(id.to_string()))?;
        // Whether a turn or a queued message could still be writing in its worktrees: asked
        // before it is stopped, as stopping makes it look idle.
        let idle = matches!(
            session.status().0,
            SessionStatus::Idle | SessionStatus::Watching | SessionStatus::Merged
        ) && session.queue(None).map_or(true, |queue| queue.is_empty());
        let placement = self.placement(id);
        if !retired_agent && (placement.persistent || placement.project_agent) {
            return Err(ArchiveError::Persistent(id.to_string()));
        }
        let environment = placement.environment_id.clone();
        let mut summary = self.summary(&session);
        summary.archived = true;
        summary.archived_at = Some(now_ms(now));
        if summary.status != SessionStatus::Merged {
            summary.status = SessionStatus::Idle;
            summary.status_detail = None;
        }
        let path = self.meta_path(id);
        // Read and written under `meta_lock`, so a title or other change written meanwhile from
        // an earlier read cannot drop `archived` (it reads this record again first).
        let meta_guard = self.lock_meta();
        let mut meta = read_meta(&path).unwrap_or_else(|| {
            serde_json::json!({
                "project_dir": summary.project_dir,
                "model": summary.model,
                "environment_id": summary.environment_id,
                "folders": summary.folders,
                "pinned": summary.pinned,
            })
        });
        // The rest of the record, the caller key's digest included, is kept for an unarchive.
        meta["archived"] = Value::Bool(true);
        meta["archived_at"] = summary.archived_at.into();
        meta["title"] = summary.title.clone().into();
        meta["isolation"] = summary.isolation.clone().into();
        meta["status"] = serde_json::to_value(summary.status).unwrap_or(Value::Null);
        meta["status_detail"] = summary.status_detail.clone().into();
        // The archived row keeps the link; the binding itself ends, so unarchiving does not
        // poll a pull request that is over.
        if let Some(fields) = meta.as_object_mut() {
            fields.remove("pull_request");
        }
        meta["pull_request_url"] = summary.pull_request_url.clone().into();
        write_meta(&path, &meta.to_string())?;
        drop(meta_guard);
        // An archived workflow run is cancelled, not only stopped.
        self.end_workflow(
            &session,
            imperium_protocol::methods::WorkflowStatus::Stopped,
        );
        // Work that is still going on is stopped first: dropping the handle alone would let an
        // open turn, or a subagent that outlived its turn, make its next calls. A session the
        // user had already stopped stays recorded as stopped.
        // A knowledge agent that answers a question is at work too: whoever asked is told that
        // the question was cancelled.
        let working = !idle
            || session.agents().iter().any(|agent| {
                agent.status == AgentStatus::Running
                    || agent
                        .knowledge
                        .as_ref()
                        .is_some_and(|card| card.status == KnowledgeStatus::Answering)
            });
        if working && !session.is_stopped() {
            session.stop();
            // Nothing of the turn is kept from here on: the journal below says the stop is
            // over, so a kept turn would go on by itself, at a cost, when the session is
            // unarchived or a retired agent is switched on again. Without one the turn is
            // reported as cut off then, and nothing runs until the user sends a message.
            session.abandon_kept_turn();
            record_stop_over(id, &self.journal_path(id));
        }
        // Finished before the scratch folder is deleted below: a command still running in it
        // would keep the folder from being removed.
        run_blocking(|| session.stop_processes_now());
        // Dropping the daemon's handle ends the session. Something else may still hold it, and
        // unarchiving opens the journal again: it is closed here, unless a request has yet to be
        // taken back ([`close_once_withdrawn`] closes it then).
        if !session.is_asking() {
            session.close_journal();
        }
        self.sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held")
            .remove(id);
        // After the session left the map: a terminal still starting then sees it gone (see
        // `open_terminal`).
        self.end_session_terminals(id);
        // Its file handles close before its scratch folder is removed below.
        self.end_session_files(id);
        // The models it used are not held for it any more.
        if let Some(local) = self.local_supervisor() {
            local.end_session(id);
        }
        // An archived session is over for good as far as its own browser profile goes.
        self.forget_browser(id, true);
        self.pr_monitor().forget(self, id);
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.archived_map().insert(id.to_string(), summary.clone());
        // The approval cards that stand for its calls go too, also those of a session the user
        // had already stopped. After it left the map: `bridge_permission` queues no card for it
        // from then on, so none is left behind.
        self.approvals().withdraw_session(self, id, "tool");
        // An archived session keeps its journal, not its scratch folder; unarchiving makes a
        // new, empty one.
        if let Some(environment) = environment {
            self.remove_session_scratch(&environment, id);
        }
        tracing::info!(session = %id, "archived the session");
        self.announce(SESSION_UPDATED, &summary);
        close_once_withdrawn(session);
        Ok((summary, Some(idle)))
    }

    /// With `worktrees.cleanup = "on-archive"`, removes the worktrees of the archived session
    /// `id` that no other session works in, and of its writers: with `worktrees.keep_unmerged`,
    /// not those that hold uncommitted changes or commits their start commit lacks. Branches
    /// are kept.
    ///
    /// A session that was not idle when it was archived (a turn running, a message queued) keeps
    /// every worktree: it, or a writer of it, may still be writing in them. Otherwise the work
    /// is done on its own thread, as it runs git on every worktree, and what goes is then
    /// dropped from the archived summary and the meta file, so unarchiving starts on the
    /// environment's folders again.
    fn clean_worktrees_after_archive(&self, id: &str, idle: bool) {
        if self.worktree_settings().worktrees.cleanup != imperium_config::WorktreeCleanup::OnArchive
        {
            return;
        }
        if !idle {
            tracing::info!(
                session = %id,
                "the session was working when it was archived: its worktrees are kept"
            );
            return;
        }
        let start = {
            let mut cleanups = self.cleanups();
            if !cleanups.cleaning.insert(id.to_string()) {
                return;
            }
            cleanups.queue.push_back(id.to_string());
            !std::mem::replace(&mut cleanups.running, true)
        };
        if start {
            // One worker for all archives: it runs git on worktrees, one session after another,
            // and ends when the queue is empty.
            let me = self.me.clone();
            std::thread::spawn(move || {
                while let Some(state) = me.upgrade() {
                    let Some(next) = state.next_cleanup() else {
                        return;
                    };
                    let _done = CleanupDone {
                        state: &state,
                        id: next.clone(),
                    };
                    state.clean_archived_worktrees(&next);
                }
                // The daemon is gone.
            });
        }
    }

    fn cleanups(&self) -> std::sync::MutexGuard<'_, Cleanups> {
        self.worktree_cleanups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The next session to clean, or `None` (and the worker ends) when there is none.
    fn next_cleanup(&self) -> Option<String> {
        let mut cleanups = self.cleanups();
        let next = cleanups.queue.pop_front();
        if next.is_none() {
            cleanups.running = false;
        }
        next
    }

    /// The work of [`Self::clean_worktrees_after_archive`], for the session `id` if it is still
    /// archived.
    fn clean_archived_worktrees(&self, id: &str) {
        let settings = self.worktree_settings().worktrees;
        let Some(archived) = self.archived_map().get(id).cloned() else {
            return;
        };
        let others = self.worktree_paths_in_use_except(id);
        let own: Vec<_> = archived
            .worktrees
            .iter()
            .filter(|tree| !others.iter().any(|path| same_path(path, &tree.path)))
            .cloned()
            .collect();
        let mut cleaned = crate::worktrees::Cleaned::default();
        for tree in &own {
            // Folders of one worktree (a record per environment folder) go with it once.
            if cleaned
                .removed
                .iter()
                .any(|root| Path::new(&tree.path).starts_with(root))
            {
                continue;
            }
            // Re-checked before each removal. (`unarchive` also refuses while this runs.)
            if !self.still_archived(id) {
                return;
            }
            let one = crate::worktrees::remove_unless_unmerged(
                std::slice::from_ref(tree),
                settings.keep_unmerged,
            );
            cleaned.removed.extend(one.removed);
            cleaned.kept.extend(one.kept);
            cleaned.failed.extend(one.failed);
        }
        if !self.still_archived(id) {
            return;
        }
        let writers = crate::writers::GitWriterTrees::remove_recorded_unless_unmerged(
            &self.journal_path(id),
            settings.keep_unmerged,
        );
        cleaned.removed.extend(writers.removed);
        cleaned.kept.extend(writers.kept);
        cleaned.failed.extend(writers.failed);
        if !cleaned.kept.is_empty() || !cleaned.failed.is_empty() {
            tracing::info!(
                session = %id,
                kept = ?cleaned.kept,
                failed = ?cleaned.failed,
                "worktrees kept when archiving the session"
            );
        }
        if cleaned.removed.is_empty() {
            return;
        }
        let gone = |path: &str| {
            cleaned
                .removed
                .iter()
                .any(|root| same_path(root, path) || Path::new(path).starts_with(root))
        };
        // Under the working-folders lock, with the archived record: the check and the write
        // are one step, so a stale meta file is never put back over a session that has been
        // resumed. A session unarchived meanwhile has no archived summary left to cut down.
        let workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let summary = {
            let mut archived = self.archived_map();
            let Some(summary) = archived.get_mut(id) else {
                return;
            };
            summary.worktrees.retain(|tree| !gone(&tree.path));
            summary.clone()
        };
        let worktrees = serde_json::to_value(&summary.worktrees).unwrap_or(Value::Null);
        let _ = self.modify_meta(id, |meta| {
            meta.insert("worktrees".into(), worktrees);
        });
        drop(workspaces);
        self.announce(SESSION_UPDATED, &summary);
    }

    /// Whether the session `id` is still archived (not unarchived or deleted meanwhile), asked
    /// under the working-folders lock.
    pub(super) fn still_archived(&self, id: &str) -> bool {
        let _workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.archived_map().contains_key(id)
    }

    /// Marks the session `id` as having its worktrees removed outside the archive worker (the
    /// `on-merge` cleanup), so it cannot be unarchived meanwhile, until the claim is dropped.
    /// `None` when it is already being cleaned (by the worker, or another claim): that one does
    /// the work.
    pub(super) fn claim_cleanup(&self, id: &str) -> Option<CleanupClaim<'_>> {
        self.cleanups()
            .cleaning
            .insert(id.to_string())
            .then(|| CleanupClaim {
                state: self,
                id: id.to_string(),
            })
    }

    /// Resumes an archived session and tells every client. Unarchiving a running session
    /// changes nothing.
    pub fn unarchive(&self, id: &str) -> Result<SessionSummary, ArchiveError> {
        if let Some(session) = self.session(id) {
            return Ok(self.summary(&session));
        }
        if self.session_marks(id).imported_from.is_some() {
            return Err(ArchiveError::Imported(id.to_string()));
        }
        // Its worktrees are being removed: resuming now would start it on folders going away.
        if self.cleanups().cleaning.contains(id) {
            return Err(ArchiveError::Cleaning(id.to_string()));
        }
        let Some(archived) = self.archived_map().remove(id) else {
            return Err(ArchiveError::NotFound(id.to_string()));
        };
        self.forget_release(id);
        // The calls from here on are the user's, whatever the archived run counted for.
        self.budgets().clear_source(id);
        let path = self.meta_path(id);
        let restore = |state: &Self| {
            state
                .archived_map()
                .insert(id.to_string(), archived.clone());
        };
        // The record is read and written under `meta_lock`, and let go before the resume below,
        // which records the session itself.
        let meta_guard = self.lock_meta();
        let Some(mut meta) = read_meta(&path) else {
            drop(meta_guard);
            restore(self);
            return Err(ArchiveError::NotFound(id.to_string()));
        };
        if let Some(fields) = meta.as_object_mut() {
            for key in [
                "archived",
                "archived_at",
                "status",
                "status_detail",
                "pull_request_url",
                // Someone resuming the session takes it over from the harness that made it.
                super::release::META_FIELD,
            ] {
                fields.remove(key);
            }
            // The caller key's digest is kept: the resume below carries it over.
        }
        if let Err(error) = write_meta(&path, &meta.to_string()) {
            drop(meta_guard);
            restore(self);
            return Err(error.into());
        }
        drop(meta_guard);
        match self.resume_from_meta(id, &meta, &self.journal_path(id), false) {
            Ok((session, _)) => {
                let summary = self.summary(&session);
                self.announce(SESSION_UPDATED, &summary);
                Ok(summary)
            }
            Err(error) => {
                let _ = self.modify_meta(id, |meta| {
                    meta.insert("archived".into(), Value::Bool(true));
                    meta.insert("archived_at".into(), archived.archived_at.into());
                });
                restore(self);
                Err(error.into())
            }
        }
    }

    /// Whether a session may be archived on its own: it is idle (or its pull request merged),
    /// nothing waits for it, and it is neither pinned nor a project agent.
    pub fn may_auto_archive(&self, session: &Session) -> bool {
        self.may_archive(session, false)
    }

    /// [`may_auto_archive`](Self::may_auto_archive), where `idle_long` says the session has
    /// been idle past `sessions.auto_archive_after_days`: only then does a session the user
    /// stopped (and left with nothing else waiting on them) count as quiet.
    fn may_archive(&self, session: &Session, idle_long: bool) -> bool {
        let placement = self.placement(session.id());
        let status = session.status().0;
        let quiet = matches!(status, SessionStatus::Idle | SessionStatus::Merged)
            || (idle_long && session.is_stopped() && status == SessionStatus::Paused);
        let nothing_queued = session.queue(None).map_or(true, |queue| queue.is_empty());
        quiet
            && nothing_queued
            && !placement.pinned
            && !placement.persistent
            && !placement.project_agent
    }

    /// After the pull request a session watches was merged or closed: archives the session when
    /// `sessions.auto_archive_on_pr_close` is on and it may be archived now. Returns whether it
    /// was.
    pub fn archive_after_pull_request(&self, session: &Session) -> bool {
        self.settings().sessions.auto_archive_on_pr_close
            && self.may_auto_archive(session)
            && self.archive(session.id()).is_ok()
    }

    /// Archives sessions idle for `sessions.auto_archive_after_days` as of `now` (activity is
    /// the session's last journalled event). Returns the ids archived.
    pub fn archive_idle_sessions(&self, now: SystemTime) -> Vec<String> {
        let days = self.settings().sessions.auto_archive_after_days;
        if days == 0 {
            return Vec::new();
        }
        let idle_for = DAY * days;
        let mut archived = Vec::new();
        for session in self.sessions() {
            let last = std::fs::metadata(self.journal_path(session.id()))
                .and_then(|meta| meta.modified())
                .unwrap_or(now);
            let idle = now.duration_since(last).unwrap_or_default() >= idle_for;
            if idle
                && self.may_archive(&session, true)
                && self.archive_at(session.id(), now, false).is_ok()
            {
                archived.push(session.id().to_string());
            }
        }
        archived
    }

    /// Looks for idle sessions to archive a minute after start and then every hour.
    pub fn start_auto_archive(self: &Arc<Self>) {
        let daemon = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_IDLE_CHECK_AFTER).await;
            loop {
                let Some(state) = daemon.upgrade() else {
                    return;
                };
                state.archive_idle_sessions(SystemTime::now());
                drop(state);
                tokio::time::sleep(IDLE_CHECK_EVERY).await;
            }
        });
    }

    /// Whether a turn in session `id` runs with more than a plain session's rights: a
    /// persistent agent's or a project agent's session (it runs on its own, under the agent's
    /// profile), one bound to an agent, or one in an environment whose own permissions allow
    /// more (a path grant or an allow rule), or one in a mode that runs calls without asking the
    /// person (`accept_edits`, `auto`, `full`). Starting or steering a turn in it is the user's own
    /// call ([`crate::rpc`]'s widening gate).
    pub(crate) fn session_reaches_further(&self, id: &str) -> bool {
        self.runs_without_asking(id) || self.reaches_further_beyond_mode(id)
    }

    /// Whether the session reaches further than a plain one by its permission mode alone, which
    /// a paired phone that may send is still let into: the phone is the user.
    pub(crate) fn further_by_mode_only(&self, id: &str) -> bool {
        self.runs_without_asking(id) && !self.reaches_further_beyond_mode(id)
    }

    fn runs_without_asking(&self, id: &str) -> bool {
        use imperium_api::PermissionMode::{AcceptEdits, Auto, Full};
        self.session(id).is_some_and(|session| {
            // Under a turn's cap the mode it gives back counts: what is sent now waits for it.
            [
                Some(session.permission_mode()),
                session.workspace().permissions().mode_after_cap(),
            ]
            .into_iter()
            .flatten()
            .any(|mode| matches!(mode, AcceptEdits | Auto | Full))
        })
    }

    fn reaches_further_beyond_mode(&self, id: &str) -> bool {
        let placement = self.placement(id);
        self.session(id)
            .is_some_and(|session| session.has_permission_envelope())
            || placement.persistent
            // A scheduled run's session is answered and steered by the person alone.
            || placement.marks.schedule.is_some()
            || placement.project_agent
            || placement.agent_id.is_some()
            || placement
                .environment_id
                .as_deref()
                .and_then(|env| self.environments().get(env))
                .is_some_and(|env| crate::rpc::widening_permissions(&env.permissions))
    }

    /// The persistent agent whose profile binds the session.
    pub(crate) fn bound_agent(&self, session_id: &str) -> Option<String> {
        self.placement(session_id).agent_id
    }

    /// Whether session `id` is a run of a schedule.
    pub(crate) fn is_scheduled_session(&self, id: &str) -> bool {
        self.placement(id).marks.schedule.is_some()
            || self
                .session(id)
                .is_some_and(|session| session.in_agent_schedule_turn())
    }

    pub(super) fn placement(&self, id: &str) -> super::Placement {
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            .unwrap_or_default()
    }
}

/// Records in the journal of a session that archiving stopped that the stop is over. Only what
/// is read back (an unarchive, a branch) sees it: the archived session itself stays stopped
/// until it is gone. Without it the session would come back stopped, as if by the user.
fn record_stop_over(id: &str, journal: &Path) {
    let event = AgentEvent {
        agent_id: ROOT_AGENT.into(),
        event: SessionEvent::WorkResumed {},
    };
    let recorded = serde_json::to_value(&event)
        .map_err(std::io::Error::from)
        .and_then(|mut line| {
            line["at_ms"] = now_ms(SystemTime::now()).into();
            let mut file = std::fs::OpenOptions::new().append(true).open(journal)?;
            std::io::Write::write_all(&mut file, format!("{line}\n").as_bytes())
        });
    if let Err(error) = recorded {
        tracing::warn!(session = %id, %error, "the archived session will come back stopped");
    }
}

/// Closes a stopped session's journal and lets go of the session, once the permission request it
/// waits on (if any) is taken back: closed or dropped at once, the request would stay open in the
/// journal. Until then the journal stays its own, so no second session writes beside it.
fn close_once_withdrawn(session: Arc<Session>) {
    let asking = session.is_asking();
    let Some(runtime) = tokio::runtime::Handle::try_current()
        .ok()
        .filter(|_| asking)
    else {
        session.close_journal();
        return;
    };
    runtime.spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        let mut events = session.subscribe();
        let withdrawn = async {
            while session.is_asking() {
                if matches!(events.recv().await, Err(RecvError::Closed)) {
                    break;
                }
            }
        };
        if tokio::time::timeout(WITHDRAW_WITHIN, withdrawn)
            .await
            .is_err()
        {
            tracing::debug!(session = %session.id(), "archived with a request still open");
        }
        session.close_journal();
    });
}

/// Runs `work`, which blocks for a while, without holding a runtime worker thread still (the
/// archive and delete paths are called from async code as well as from plain threads).
pub(super) fn run_blocking<R>(work: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

/// A session's first message, as [`Session::title`] gives it.
fn title_from(events: &[AgentEvent]) -> String {
    events
        .iter()
        .find_map(|event| match &event.event {
            SessionEvent::TurnStarted { text, .. } if event.agent_id == ROOT_AGENT => {
                Some(text.chars().take(80).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}
