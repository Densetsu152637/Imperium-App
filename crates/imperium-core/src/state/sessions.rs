use super::*;

use imperium_protocol::methods::UNSORTED_ENVIRONMENT;

/// How long `erase_session` waits for a stopped session to end its turn before it deletes.
const ERASE_STOP_WAIT: Duration = Duration::from_secs(10);
/// How many times `erase_session` sweeps for files a halting agent wrote, and how long it lets
/// them settle between sweeps.
const ERASE_SWEEPS: usize = 10;
const ERASE_SETTLE: Duration = Duration::from_millis(100);

impl DaemonState {
    /// Sessions with a turn running: the user's, and background ones.
    pub(crate) fn working_sessions(&self) -> (u32, u32) {
        let sessions = self
            .sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held");
        let mut counts = (0, 0);
        for session in sessions.values() {
            if session.status().0 == SessionStatus::Working {
                // An unattended turn is not the user's work.
                if session.is_background() || !session.turn_priority().is_user() {
                    counts.1 += 1;
                } else {
                    counts.0 += 1;
                }
            }
        }
        counts
    }

    /// When a session's journal was last written, in milliseconds since the Unix epoch.
    pub(crate) fn session_activity_ms(&self, id: &str) -> Option<u64> {
        let modified = std::fs::metadata(self.journal_path(id))
            .ok()?
            .modified()
            .ok()?;
        let since = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        u64::try_from(since.as_millis()).ok()
    }

    /// Re-opens sessions active within `agents.resume_days`, from their journals and saved
    /// conversations. Returns how many continued.
    pub fn resume_sessions(&self) -> usize {
        let dir = self.paths.data_dir().join("sessions");
        let cutoff = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(
                self.settings().agents.resume_days * 86_400,
            ))
            .unwrap_or(std::time::UNIX_EPOCH);
        sweep_stale_meta_temps(&dir);
        crate::eval::evaluation::sweep_runs(&self.paths);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return 0;
        };
        let mut resumed = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(id) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".meta.json"))
                .map(str::to_string)
            else {
                continue;
            };
            let journal = dir.join(format!("{id}.jsonl"));
            let recent = std::fs::metadata(&journal)
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| modified >= cutoff);
            let meta: Option<serde_json::Value> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok());
            // Archived sessions stay listed, however old, but do not run.
            if let Some(meta) = meta.as_ref().filter(|meta| meta["archived"] == true) {
                self.remember_archived(&id, meta, &journal);
                continue;
            }
            // A persistent agent's session is resumed by its agent, with its launcher.
            if meta.as_ref().is_some_and(|meta| meta["persistent"] == true) {
                continue;
            }
            // One that a hand-over holds is loaded however old: nothing else can end it.
            let handed = super::handover::held(&self.handover_record(&id));
            let (Some(meta), true) = (meta, recent || handed) else {
                continue;
            };
            match self.resume_from_meta(&id, &meta, &journal, false) {
                Ok(_) => resumed += 1,
                Err(error) => {
                    tracing::warn!(session = %id, %error, "could not resume the session");
                    // A conversation that cannot be read is the user's to decide about: the
                    // session stays listed, with the reason and the choices.
                    self.note_unloadable(&id, &meta, &journal);
                }
            }
        }
        resumed
    }

    /// Lists a session whose saved conversation cannot be read, so that it could not be loaded:
    /// it is shown as needing attention, with why and what the user may choose
    /// (`session.control` `recover_previous` or `recover_empty`). Nothing is changed on disk.
    /// A session that failed to load for another reason is not listed here.
    fn note_unloadable(&self, id: &str, meta: &serde_json::Value, journal: &Path) {
        let Ok(Some(fault)) = imperium_engine::conversation_fault(journal) else {
            return;
        };
        // Built as an archived session's row is, from its record; it is not archived.
        self.remember_archived(id, meta, journal);
        let Some(mut summary) = self.archived_map().remove(id) else {
            return;
        };
        summary.archived = false;
        summary.archived_at = None;
        summary.status = imperium_protocol::session::SessionStatus::NeedsAttention;
        summary.status_detail = Some(unloadable_detail(&fault));
        self.unloadable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.to_string(), summary);
    }

    /// Sessions that could not be loaded, as lists show them.
    pub fn unloadable_sessions(&self) -> Vec<SessionSummary> {
        let mut sessions: Vec<_> = self
            .unloadable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        sessions
    }

    /// Makes a session whose saved conversation cannot be read loadable again, the way the user
    /// chose, and loads it. Nothing is deleted: the unreadable file is kept beside the
    /// conversation under a name of its own. A persistent agent's session is started by its
    /// agent afterwards, not here.
    ///
    /// # Errors
    ///
    /// When the session runs, its conversation is not at fault, the previous copy that was
    /// asked for is not there, or the session still cannot be loaded.
    pub fn recover_session(
        &self,
        id: &str,
        recovery: imperium_engine::Recovery,
    ) -> Result<(), String> {
        if self.session(id).is_some() {
            return Err("the session is running; its conversation needs no recovery".into());
        }
        let journal = self.journal_path(id);
        let meta: serde_json::Value = std::fs::read_to_string(self.meta_path(id))
            .map_err(|error| error.to_string())
            .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
            .map_err(|error| format!("no record of session {id}: {error}"))?;
        imperium_engine::recover_conversation(&journal, recovery)
            .map_err(|error| error.to_string())?;
        let forget = || {
            self.unloadable
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(id);
        };
        if meta["persistent"] == true {
            forget();
            return Ok(());
        }
        let (session, _) = self
            .resume_from_meta(id, &meta, &journal, false)
            .map_err(|error| error.to_string())?;
        forget();
        self.announce(
            imperium_protocol::methods::SESSION_UPDATED,
            self.summary(&session),
        );
        Ok(())
    }

    /// The session `id`, loaded from its record when it is not running (a session that was not
    /// resumed at the last start). `None` for one that was deleted or archived.
    pub(crate) fn load_session(&self, id: &str) -> Option<Arc<Session>> {
        if let Some(session) = self.session(id) {
            return Some(session);
        }
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(self.meta_path(id)).ok()?).ok()?;
        // A persistent agent's session runs only as its agent.
        if meta["archived"] == true || meta["persistent"] == true {
            return None;
        }
        self.resume_from_meta(id, &meta, &self.journal_path(id), false)
            .ok()
            .map(|(session, _)| session)
    }

    /// Continues one recorded session from its meta file and journal.
    pub(super) fn resume_from_meta(
        &self,
        id: &str,
        meta: &serde_json::Value,
        journal: &Path,
        worktree: bool,
    ) -> Result<(Arc<Session>, broadcast::Receiver<AgentEvent>), CreateError> {
        // An imported session is someone else's content and never runs here, whatever asks.
        if !meta["imported_from"].is_null() {
            return Err(CreateError::Start(format!(
                "session {id} was imported and is read-only"
            )));
        }
        let id = id.to_string();
        {
            let journal = journal.to_path_buf();
            let project = meta["project_dir"].as_str().unwrap_or_default();
            // A model the session switched to is in its journal; else the one it started with.
            let switched = imperium_engine::journalled_model(&journal);
            let model = switched.as_deref().or(meta["model"].as_str());
            let options = SessionOptions {
                resume_id: Some(id.clone()),
                background: meta["background"].as_bool().unwrap_or(false),
                // Stays unattended after a restart even when its pre-approved tools are gone.
                unattended: recorded_unattended(meta),
                capped: meta["capped"].as_bool().unwrap_or(false),
                run_now: meta["run_now"].as_bool().unwrap_or(false),
                // A branch asking for a worktree of its own gets a new one.
                worktree,
                id: worktree.then(|| id.clone()),
                // A session that never had a model keeps waiting for one.
                may_wait_for_model: model.is_none(),
                worktrees: serde_json::from_value(meta["worktrees"].clone()).unwrap_or_default(),
                // The effort the session was set to, else (older sessions) the default.
                effort: meta["effort"]
                    .as_str()
                    .and_then(|effort| effort.parse().ok()),
                permission_mode: meta["permission_mode"]
                    .as_str()
                    .and_then(|mode| mode.parse().ok()),
                // A session an agent started stays under that agent's profile.
                agent_id: meta["agent_id"].as_str().map(str::to_string),
                agent_recorded: serde_json::from_value(meta["agent_permissions"].clone()).ok(),
                subfolder: meta["subfolder"].as_str().map(str::to_string),
                read_only: meta["read_only"].as_bool().unwrap_or(false),
                // An older record has none: the folders are identified again.
                root_ids: serde_json::from_value(meta["root_ids"].clone()).unwrap_or_default(),
                ..SessionOptions::default()
            };
            let created = match meta["environment_id"].as_str() {
                // Its environment as it is now, if it still exists.
                Some(env) if self.environments.get(env).is_some() => {
                    self.create_in_environment(env, model, options)
                }
                Some(env) => {
                    let recorded: Vec<String> = meta["folders"]
                        .as_array()
                        .map(|folders| {
                            folders
                                .iter()
                                .filter_map(|folder| folder.as_str().map(str::to_string))
                                .skip(1)
                                .collect()
                        })
                        .unwrap_or_default();
                    let unsorted = env == UNSORTED_ENVIRONMENT;
                    // Its own scratch folder is made again where the working folders are now: an
                    // archive deleted it, a move of the working folders took it along, and a
                    // branch has another one. The lock is kept until the session exists.
                    let own_folder = unsorted && meta["own_folder"] == true;
                    let _workspaces = own_folder.then(|| {
                        self.workspaces_lock
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                    });
                    let scratch = own_folder.then(|| self.unsorted_folder(&id)).transpose()?;
                    let project = scratch.as_deref().unwrap_or(project);
                    let options = SessionOptions {
                        own_folder,
                        workspaces_locked: own_folder,
                        folders: recorded,
                        // Moved out of every project by the user: it stays out, where a session
                        // with no environment recorded would get one for its folder.
                        environment_id: unsorted.then(|| env.to_string()),
                        ..options
                    };
                    self.create_session_with(project, model, options)
                }
                // Sessions from before environments: their folder becomes one.
                None => match self.environments.for_folder(project) {
                    Ok(env) => self.create_in_environment(&env.id, model, options),
                    Err(_) => self.create_session_with(project, model, options),
                },
            };
            let (session, events) = created?;
            // The right of its creator to answer its requests (the caller key's digest), which
            // the rewritten record would otherwise lose.
            self.restore_caller_key(session.id(), meta);
            // Its release when idle, for a creator that is gone.
            self.restore_release(session.id(), meta);
            // The pull request it was bound to, with its switches and last status. An older
            // record has none.
            if let Some(record) = meta.get("pull_request") {
                self.pr_monitor.restore(self, &session, record);
            }
            // A brief still waiting for a quiet machine is sent once the project agents start
            // ([`crate::project_agent::start`]), or at once when they have.
            // Its report, too, when the session was started by an agent and has not given it.
            let owed: Option<crate::project_agent::Owed> =
                serde_json::from_value(meta["report_owed"].clone()).ok();
            let deferred = meta["deferred_brief"]["text"].as_str();
            if let Some(brief) = deferred.or(owed.as_ref().map(|owed| owed.brief.as_str())) {
                let pending = PendingBrief {
                    session: Arc::clone(&session),
                    events: session.subscribe(),
                    brief: brief.to_string(),
                    until_unix_ms: deferred.map(|_| {
                        meta["deferred_brief"]["until_unix_ms"]
                            .as_u64()
                            .unwrap_or(0)
                    }),
                    owed,
                };
                crate::project_agent::queue_pending(self, pending);
            }
            Ok((session, events))
        }
    }

    /// The scratch folder of a session in no environment, made when it is not there. The caller
    /// holds the working-folders lock.
    fn unsorted_folder(&self, id: &str) -> Result<String, CreateError> {
        crate::workspaces::ensure_session_dir(&self.workspaces_root(), UNSORTED_ENVIRONMENT, id)
            .map(|dir| dir.display().to_string())
            .map_err(|error| {
                CreateError::Start(format!("could not make the session's folder: {error}"))
            })
    }

    pub(crate) fn push_pending_brief(&self, pending: PendingBrief) {
        lock_pending(&self.pending_briefs).push(pending);
    }

    /// Briefs restored by [`DaemonState::resume_sessions`] that have not been sent yet.
    pub(crate) fn take_pending_briefs(&self) -> Vec<PendingBrief> {
        std::mem::take(&mut *lock_pending(&self.pending_briefs))
    }

    /// Stops a background session giving way to the load for the rest of its life, after a
    /// restart too.
    pub fn release_run_now(&self, session: &Session) {
        session.run_now().release();
        self.update_meta(session.id(), |meta| {
            meta.insert("run_now".into(), true.into());
        });
    }

    /// Records the brief a session gets once the machine is quiet (and the time it gets it
    /// anyway), so a restart does not lose it; `None` once it has been sent.
    /// Records, or clears, the report a started session owes an agent.
    pub(crate) fn set_report_owed(&self, id: &str, owed: Option<&crate::project_agent::Owed>) {
        self.update_meta(id, |meta| match owed.map(serde_json::to_value) {
            Some(Ok(owed)) => {
                meta.insert("report_owed".into(), owed);
            }
            _ => {
                meta.remove("report_owed");
            }
        });
    }

    pub(crate) fn set_deferred_brief(&self, id: &str, brief: Option<(&str, u64)>) {
        self.update_meta(id, |meta| match brief {
            Some((text, until_unix_ms)) => {
                meta.insert(
                    "deferred_brief".into(),
                    serde_json::json!({ "text": text, "until_unix_ms": until_unix_ms }),
                );
            }
            None => {
                meta.remove("deferred_brief");
            }
        });
    }

    /// Changes a remembered session's `.meta.json`; sessions that are not remembered have none.
    /// A failure is logged: the record is a copy of what the daemon holds.
    pub(super) fn update_meta(
        &self,
        id: &str,
        change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) {
        if let Err(error) = self.modify_meta(id, change) {
            tracing::warn!(session = %id, %error, "could not record the session");
        }
    }

    /// Changes a remembered session's `.meta.json` as one step under `meta_lock`: it is read
    /// again inside the lock, so a change another writer made meanwhile (an archive's
    /// `archived`) is kept. `Ok(false)` when the session has no record (not remembered, or
    /// deleted); an error when the record cannot be parsed or saved. `change` must not take a
    /// lock.
    pub(super) fn modify_meta(
        &self,
        id: &str,
        change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) -> std::io::Result<bool> {
        let path = self.meta_path(id);
        let _meta = self.lock_meta();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(false);
        };
        let serde_json::Value::Object(mut meta) =
            serde_json::from_str(&text).map_err(std::io::Error::other)?
        else {
            return Err(std::io::Error::other("the session record is not an object"));
        };
        change(&mut meta);
        write_meta(&path, &serde_json::Value::Object(meta).to_string())?;
        Ok(true)
    }

    /// Takes `meta_lock`, held by every read-modify-write of a session's record. The innermost
    /// lock: take no other lock while holding it.
    pub(super) fn lock_meta(&self) -> std::sync::MutexGuard<'_, ()> {
        self.meta_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records the file identities of a session's folders again (`root_ids`), after the file
    /// pane found a folder replaced by a plain one at the same place.
    pub(crate) fn record_root_ids(&self, id: &str, roots: &[crate::files::RecordedRoot]) {
        self.update_meta(id, |meta| {
            meta.insert("root_ids".into(), serde_json::json!(roots));
        });
    }

    /// Records a session's pull-request binding (its URL, switches and last status) with the
    /// session so it survives a restart; `None` removes it. A session that is gone, or not
    /// remembered, has nothing to record.
    pub(crate) fn record_pull_request(&self, id: &str, record: Option<serde_json::Value>) {
        if record.is_some() && self.session(id).is_none() {
            return;
        }
        self.update_meta(id, |meta| match record {
            Some(record) => {
                meta.insert("pull_request".into(), record);
            }
            None => {
                meta.remove("pull_request");
            }
        });
    }

    /// The configured resume policy for usage limits.
    pub(super) fn resume_policy(&self) -> ResumePolicy {
        let resume = &self.settings().resume;
        ResumePolicy {
            mode: resume.mode.clone(),
            at_time: resume.at_time.clone(),
            retry_every_minutes: resume.retry_every_minutes,
            max_wait_hours: resume.max_wait_hours,
        }
    }

    /// Pull requests sessions follow that are not yet merged or closed, by session id.
    pub fn watched(&self) -> Vec<(String, String, u64)> {
        self.pr_monitor.watched()
    }

    /// Binds a session to a pull request (the old `watch`, now the same as
    /// `pull_requests.bind` without its repository check, for the daemon's own callers); the
    /// monitor marks the session merged when the pull request merges. `None` unbinds.
    pub fn watch(&self, session: &Session, target: Option<(String, u64)>) {
        match target {
            Some((repo, number)) => self.pr_monitor.bind(self, session, &repo, number),
            None => {
                self.pr_monitor.unbind(self, session);
            }
        }
    }

    /// Stops and forgets a session so it does not continue after a restart, removing its
    /// worktrees when asked (their branches stay). A persistent agent's session is refused:
    /// the agent is deleted in its environment instead.
    pub fn delete_session(
        &self,
        id: &str,
        remove_worktrees: bool,
    ) -> Result<SessionDeleteResult, String> {
        if let Some(why) = self.handover_refusal(id) {
            return Err(why);
        }
        self.delete_session_frozen(id, remove_worktrees)
    }

    /// [`Self::delete_session`] without the hand-over freeze: only for the erasing that
    /// `handover.close` and the operator's `erase` do, of a session a hand-over made.
    pub(super) fn delete_session_frozen(
        &self,
        id: &str,
        remove_worktrees: bool,
    ) -> Result<SessionDeleteResult, String> {
        let workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.is_moving(id) {
            return Err(format!(
                "session {id} is being moved to another project; try again in a moment"
            ));
        }
        let placement = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            // An archived session is deleted the same way, from its record.
            .or_else(|| {
                self.take_archived(id).map(|summary| Placement {
                    environment_id: summary.environment_id,
                    worktrees: summary.worktrees,
                    ..Placement::default()
                })
            });
        let Some(placement) = placement else {
            return Err(format!("no session {id}"));
        };
        if placement.persistent {
            return Err(
                "this is a persistent agent of its environment; delete the agent in the environment".into(),
            );
        }
        // Its background commands end first, and the kills finish before the scratch folder is
        // deleted below: a command still running in it would keep the folder from being removed.
        // Its agents are stopped first: a subagent goes on without the handle.
        let handle = self.session(id);
        if let Some(session) = &handle {
            // Ended here: the run's record goes below, maybe before its watch task sees the
            // stop, and only the end tells the parent and starts the next queued run.
            self.end_workflow(session, imperium_protocol::methods::WorkflowStatus::Stopped);
            session.stop();
            super::archive::run_blocking(|| session.stop_processes_now());
        }
        self.forget_session(id);
        // Once more, in case a command started between the first stop and the session leaving.
        if let Some(session) = &handle {
            super::archive::run_blocking(|| session.stop_processes_now());
        }
        // A browser profile of its own goes with it.
        self.forget_browser(id, true);
        // A pull request it had turned auto-merge on for is not watched any more: off.
        self.pr_monitor().forget(self, id);
        self.forget_eval(id);
        // So does its creator's right to answer its requests.
        self.forget_caller_key(id);
        self.forget_release(id);
        // The user's requests go with it.
        self.remove_requests(id);
        // Files copied into its attachments folder go with it.
        let _ = std::fs::remove_dir_all(crate::attachments::store_dir(self.paths.data_dir(), id));
        let sessions = self.paths.data_dir().join("sessions");
        // The branch point it recorded, read before its record goes. Under `meta_lock`, so a
        // writer that read the record before cannot put it back after the delete.
        let recorded_base = {
            let _meta = self.lock_meta();
            let recorded_base = std::fs::read_to_string(sessions.join(format!("{id}.meta.json")))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .and_then(|meta| {
                    serde_json::from_value::<Vec<crate::merge::BranchBase>>(meta["base"].clone())
                        .ok()
                })
                .unwrap_or_default();
            let _ = std::fs::remove_file(sessions.join(format!("{id}.meta.json")));
            recorded_base
        };
        // So do its checkpoints: their refs in each repository and their records.
        crate::checkpoints::forget(self.paths.data_dir(), id);
        // A deleted branch's waiting memory changes go with it (MG/6).
        if let Err(error) =
            imperium_memory::overlay::Overlay::new(self.paths.data_dir(), id).discard()
        {
            tracing::warn!(session = %id, %error, "could not drop the waiting memory changes");
        }
        // And the branch point it kept for merging back.
        self.forget_branch_base(id, &placement, &recorded_base);
        // So do a workflow run's journal and what a hand-over staged: both hold its text.
        self.workflow_runs.forget(id);
        for path in self.run_and_stage_dirs(id) {
            if let Err(error) = std::fs::remove_dir_all(&path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %path.display(), %error, "could not delete the session's run files");
            }
        }
        // So does its scratch folder.
        if let Some(environment) = &placement.environment_id {
            self.remove_session_scratch(environment, id);
        }
        // So do its Ratio key and its agents' store heads (before the folder that names the
        // agents), and the harness it pinned is forgotten.
        self.ratio_state().forget_session(id);
        self.set_session_harness_info(id, None);
        // So do the large tool results it saved to files.
        let results = imperium_engine::results_dir(&sessions.join(format!("{id}.jsonl")));
        if results.exists()
            && let Err(error) = std::fs::remove_dir_all(&results)
        {
            tracing::warn!(path = %results.display(), %error, "could not delete the session's saved tool results");
        }
        // So do the ejected scopes it kept (the same lifetime as the saved results).
        let scopes = imperium_engine::scopes_dir(&sessions.join(format!("{id}.jsonl")));
        if scopes.exists()
            && let Err(error) = std::fs::remove_dir_all(&scopes)
        {
            tracing::warn!(path = %scopes.display(), %error, "could not delete the session's ejected scopes");
        }
        // And the harnesses its model wrote.
        let harnesses =
            imperium_engine::ratio::harnesses_dir(&sessions.join(format!("{id}.jsonl")));
        if harnesses.exists()
            && let Err(error) = std::fs::remove_dir_all(&harnesses)
        {
            tracing::warn!(path = %harnesses.display(), %error, "could not delete the session's authored harnesses");
        }
        let mut result = SessionDeleteResult::default();
        // The worktrees of its writer subagents go first (they were made from the session's
        // folders, which may be its own worktrees), on the same terms; branches stay.
        let journal = sessions.join(format!("{id}.jsonl"));
        let mut writer_failures = Vec::new();
        if remove_worktrees {
            let (removed, failed) = crate::writers::GitWriterTrees::remove_recorded(
                &journal,
                self.settings().harness.commit_coauthors,
            );
            result.removed_worktrees.extend(removed);
            writer_failures.clone_from(&failed);
            result.failed.extend(failed);
        }
        // Writer recovery needs its edit records before we delete the agent state.
        let agents = imperium_engine::agents_dir(&sessions.join(format!("{id}.jsonl")));
        if agents.exists()
            && let Err(error) = std::fs::remove_dir_all(&agents)
        {
            tracing::warn!(path = %agents.display(), %error, "could not delete the session's agent state");
        }
        // The record goes, except for the writers whose worktrees could not be removed, which it
        // keeps naming for cleaning up by hand.
        crate::writers::GitWriterTrees::settle(&journal, remove_worktrees, &writer_failures);
        if remove_worktrees && !placement.worktrees.is_empty() {
            // A worktree another session also works in (a branch shares its source's) is
            // theirs too, and may hold uncommitted work: it stays.
            let others = self.worktree_paths_in_use();
            let own: Vec<_> = placement
                .worktrees
                .iter()
                .filter(|tree| !others.iter().any(|path| same_path(path, &tree.path)))
                .cloned()
                .collect();
            if !own.is_empty() {
                let (removed, failed) = crate::worktrees::remove(&own);
                result.removed_worktrees.extend(removed);
                result.failed.extend(failed);
                self.prune_owned();
            }
        }
        self.announce(
            imperium_protocol::methods::SESSION_DELETED,
            SessionDeleteParams {
                session_id: id.to_string(),
                remove_worktrees,
            },
        );
        // A temporary environment goes with its last session. After the working-folders lock is
        // let go: a session start takes the temporary-environment lock before that one.
        drop(workspaces);
        if let Some(environment) = &placement.environment_id {
            self.sweep_temporary_environment(environment);
        }
        Ok(result)
    }

    /// Permanently deletes a session, running or archived (`session.erase`), in this order: a
    /// running session is stopped and given a bounded time to end its turn, so nothing writes to
    /// its files any more; then [`Self::delete_session`] forgets it and removes what it stores;
    /// then the transcript goes (the journal, the saved conversation and the branch turns file
    /// beside it). Only the session's own storage is touched: its git worktrees stay, and so do
    /// the project's files and every branch. A persistent agent's session is refused, and so is
    /// an unknown id. Fails, naming each path, when a file could not be removed (the session is
    /// forgotten all the same).
    pub async fn erase_session(&self, id: &str) -> Result<(), String> {
        let persistent = self
            .placements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .is_some_and(|placement| placement.persistent);
        if persistent {
            return Err(
                "this is a persistent agent of its environment; delete the agent in the environment".into(),
            );
        }
        let running = self.session(id);
        let mut stopped = true;
        if let Some(session) = &running {
            session.stop();
            let deadline = tokio::time::Instant::now() + ERASE_STOP_WAIT;
            while session.status().0 == SessionStatus::Working {
                if tokio::time::Instant::now() >= deadline {
                    stopped = false;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        // Refuses an id that names no session, so `id` is a known one below.
        self.delete_session(id, false)?;
        // Let go of the session: its journal closes with the last holder.
        drop(running);
        // A stopped agent may still save its state as it halts, after the first removal: sweep
        // until a sweep finds nothing, so nothing of the session comes back.
        // Only the last sweep's failures count: an earlier one may have lost a race.
        let mut left = Vec::new();
        let mut settled = false;
        for _ in 0..ERASE_SWEEPS {
            left.clear();
            if !self.sweep_erased(id, &mut left) {
                settled = true;
                break;
            }
            tokio::time::sleep(ERASE_SETTLE).await;
        }
        // A turn that ended meanwhile may have saved a store head again.
        self.ratio_state().forget_session(id);
        let mut problems = Vec::new();
        if !stopped {
            problems.push(format!(
                "it did not stop within {} s, so it may have kept writing",
                ERASE_STOP_WAIT.as_secs()
            ));
        }
        if !settled {
            problems.push("its files kept coming back".to_string());
        }
        if !left.is_empty() {
            left.sort();
            left.dedup();
            problems.push(format!("these could not be removed: {}", left.join("; ")));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "the session was deleted from the lists, but {}",
                problems.join("; ")
            ))
        }
    }

    /// The folders outside `sessions/` that hold session `id`'s text: its workflow run's
    /// journal and its hand-over stage and project files.
    fn run_and_stage_dirs(&self, id: &str) -> impl Iterator<Item = PathBuf> {
        let data = self.paths.data_dir();
        let handover = data.join(super::protect::HANDOVER_DIR);
        let pieces = [
            handover.join(format!("{id}.stage")),
            handover.join(format!("{id}.files")),
        ];
        crate::workflow_runs::journal::dir(data, id)
            .into_iter()
            .chain(pieces)
    }

    /// The files and the folders of `id`'s transcript and its other storage beside the journal.
    fn erasable(&self, id: &str) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let sessions = self.paths.data_dir().join("sessions");
        let journal = sessions.join(format!("{id}.jsonl"));
        // The conversation with the copies its replacement leaves beside it: an erased
        // session keeps none of them.
        let mut files = vec![journal.clone(), sessions.join(format!("{id}.turns.jsonl"))];
        files.extend(imperium_engine::conversation_files(&journal));
        files.push(imperium_engine::sent_file(&journal));
        files.extend(imperium_engine::key_and_lock_files(&journal));
        let dirs = [
            imperium_engine::segments_dir(&journal),
            imperium_engine::agents_dir(&journal),
            imperium_engine::results_dir(&journal),
            imperium_engine::scopes_dir(&journal),
            imperium_engine::ratio::harnesses_dir(&journal),
        ]
        .into_iter()
        .chain(self.run_and_stage_dirs(id))
        .collect();
        (files, dirs)
    }

    /// Whether anything of session `id` is still on disk.
    #[cfg(feature = "handover")]
    pub(super) fn has_session_files(&self, id: &str) -> bool {
        let (files, dirs) = self.erasable(id);
        self.meta_path(id).exists() || files.iter().chain(&dirs).any(|path| path.exists())
    }

    /// Removes what is left of an erased session's own storage beside its journal; whether
    /// anything was there. A failure is named in `failed`.
    pub(super) fn sweep_erased(&self, id: &str, failed: &mut Vec<String>) -> bool {
        let mut found = false;
        let mut note = |path: &Path, result: std::io::Result<()>| match result {
            Ok(()) => found = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => failed.push(format!("{}: {error}", path.display())),
        };
        let (files, dirs) = self.erasable(id);
        for path in files {
            note(&path, std::fs::remove_file(&path));
        }
        for path in dirs {
            note(&path, std::fs::remove_dir_all(&path));
        }
        found
    }

    /// The `[worktrees]` settings (with `sessions.worktree_dir`, the deprecated folder), read
    /// afresh from the user's config file and the environment, so a change made after the
    /// daemon started applies to the next worktree. No project's or environment's own
    /// `.imperium/config.toml` is read: they cannot change them. With no user file, or one that
    /// does not load, the settings the daemon started with stand in.
    pub(crate) fn worktree_settings(&self) -> imperium_config::Settings {
        let fresh = crate::connectors::saved_settings(&self.paths);
        let current = self.settings();
        fresh.unwrap_or_else(|| (*current).clone())
    }

    /// Whether `worktrees.mode` is `off`: sessions never start on worktrees, and a request for
    /// one shares the folders instead.
    pub fn worktrees_off(&self) -> bool {
        self.worktree_settings().worktrees.mode == imperium_config::WorktreeMode::Off
    }

    /// Whether `worktrees.mode` is `per-session`: new sessions in a git environment start on
    /// worktrees unless they ask not to.
    pub fn worktrees_per_session(&self) -> bool {
        self.worktree_settings().worktrees.mode == imperium_config::WorktreeMode::PerSession
    }

    /// How the sessions of `environment_id` make their worktrees (and the session `session`'s
    /// writers): the environment's own folder when it sets one, else `[worktrees]`.
    pub fn worktree_layout_for(
        &self,
        environment_id: Option<&str>,
        session: &str,
    ) -> crate::worktrees::Layout {
        let env_dir = environment_id
            .and_then(|id| self.environments.get(id))
            .and_then(|env| env.worktree_dir)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        let mut layout = crate::worktrees::Layout::from_settings(
            &self.worktree_settings(),
            env_dir,
            self.paths.data_dir(),
            session,
        );
        // What sessions record counts against the limits, whatever its branch is called.
        layout.recorded = self.worktree_paths_in_use();
        layout
    }

    /// Worktree folders that running and archived sessions work in.
    pub(super) fn worktree_paths_in_use(&self) -> Vec<String> {
        self.worktree_paths_in_use_except("")
    }

    /// [`Self::worktree_paths_in_use`] without what the session `except` itself works in.
    pub(super) fn worktree_paths_in_use_except(&self, except: &str) -> Vec<String> {
        let mut paths: Vec<String> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(id, _)| id.as_str() != except)
            .flat_map(|(_, placement)| placement.worktrees.iter().map(|tree| tree.path.clone()))
            .collect();
        paths.extend(
            self.archived_sessions()
                .into_iter()
                .filter(|summary| summary.session_id != except)
                .flat_map(|summary| summary.worktrees.into_iter().map(|tree| tree.path)),
        );
        // Sessions with a meta file on disk that are neither running nor archived (not resumed
        // yet, or past `agents.resume_days`) still own their worktrees.
        if let Ok(entries) = std::fs::read_dir(self.paths.data_dir().join("sessions")) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.ends_with(".meta.json") && name != format!("{except}.meta.json")
                    })
                {
                    continue;
                }
                let Some(meta) = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                else {
                    continue;
                };
                if let Some(trees) = meta["worktrees"].as_array() {
                    paths.extend(
                        trees
                            .iter()
                            .filter_map(|tree| tree["path"].as_str().map(str::to_string)),
                    );
                }
            }
        }
        paths
    }

    /// Test hook: `session.compare` fails after creating its `branches`th branch. Compiled only
    /// for this crate's tests or with the `testing` feature.
    #[cfg(any(test, feature = "testing"))]
    pub fn inject_compare_failure(&self, branches: usize) {
        self.compare_fault
            .store(branches, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn meta_path(&self, id: &str) -> PathBuf {
        self.paths
            .data_dir()
            .join("sessions")
            .join(format!("{id}.meta.json"))
    }

    /// Sets a session's permission mode from its agents' next calls on, records it with the
    /// session so it survives a restart, and tells every client. An evaluation session is held to
    /// `default` for its whole life, not only when it is made: a wider mode becomes `default`.
    pub fn set_permission_mode(&self, session: &Session, mode: imperium_api::PermissionMode) {
        let mode = if self.eval_run(session.id()).is_some() {
            crate::eval::at_most_default(mode)
        } else {
            mode
        };
        let mode = self.settings().permissions.allowed_mode(mode);
        session.set_permission_mode(mode);
        self.update_meta(session.id(), |meta| {
            meta.insert("permission_mode".into(), mode.as_str().into());
            // Somebody set this one.
            meta.insert("auto_by_default".into(), false.into());
        });
        tracing::info!(session = %session.id(), mode = %mode, "the session's permission mode changed");
        self.announce(
            imperium_protocol::methods::SESSION_UPDATED,
            self.summary(session),
        );
    }

    /// Whether the model `spec` names (a model table id or `<endpoint>:<model>`) can reason:
    /// the table row's `reasoning` setting or tags, else a local model's chat template (or
    /// its `reasoning` setting), else whether its name is a known reasoning model.
    pub fn model_reasons(&self, spec: &str) -> bool {
        let settings = self.settings();
        let row = settings
            .models
            .catalog
            .iter()
            .find(|entry| entry.spec == spec || entry.id == spec);
        if let Some(set) = row.and_then(imperium_config::CatalogEntry::reasoning_setting) {
            return set;
        }
        let spec = row.map_or(spec, |entry| entry.spec.as_str());
        let (endpoint, model) = spec.split_once(':').unwrap_or(("", spec));
        let local = imperium_config::is_local_endpoint(endpoint);
        let runtime = self.local.get().filter(|_| local);
        runtime
            .and_then(|runtime| LocalModels::reasons(&*runtime.supervisor, model))
            .unwrap_or_else(|| imperium_api::reasoning_by_name(model))
    }

    /// Pins or unpins a session, records it with the session so it survives a restart, and
    /// tells every client.
    pub fn set_pinned(&self, session: &Session, pinned: bool) -> std::io::Result<()> {
        // Sessions that are not remembered (project agents) have no meta file; their pin lasts
        // until the daemon stops.
        self.modify_meta(session.id(), |meta| {
            meta.insert("pinned".into(), serde_json::Value::Bool(pinned));
        })?;
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session.id().to_string())
            .or_default()
            .pinned = pinned;
        self.announce(
            imperium_protocol::methods::SESSION_UPDATED,
            self.summary(session),
        );
        Ok(())
    }

    /// What else a session is (see [`SessionMarks`](super::SessionMarks)): as held while it
    /// runs, else as its record says; unset for a session that has neither.
    pub fn session_marks(&self, id: &str) -> super::SessionMarks {
        let held = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|placement| placement.marks.clone());
        held.unwrap_or_else(|| {
            std::fs::read_to_string(self.meta_path(id))
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .map(|meta| super::SessionMarks::read(&meta))
                .unwrap_or_default()
        })
    }

    /// Changes a session's marks, in memory and in its record. A session that is not
    /// remembered keeps them only while it runs.
    pub fn update_session_marks(&self, id: &str, change: impl FnOnce(&mut super::SessionMarks)) {
        let mut marks = self.session_marks(id);
        change(&mut marks);
        if let Some(placement) = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(id)
        {
            placement.marks = marks.clone();
        }
        self.update_meta(id, |meta| marks.write_into(meta));
    }

    /// A session as lists show it, with its environment and folders.
    pub fn summary(&self, session: &Session) -> SessionSummary {
        let placement = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session.id())
            .cloned()
            .unwrap_or_default();
        let harness = self
            .session_harness_info(session.id())
            .unwrap_or_else(imperium_protocol::methods::HarnessInfo::native);
        SessionSummary {
            environment_id: placement.environment_id,
            folders: placement.folders,
            persistent: placement.persistent,
            worktrees: placement.worktrees,
            pinned: placement.pinned,
            branched_from: placement.branched_from,
            comparison_id: placement.comparison_id,
            read_only: placement.read_only,
            started_by: placement.started_by,
            kind: placement.marks.kind,
            workflow: self
                .workflow_runs
                .shown(session.id(), placement.marks.workflow),
            imported_from: placement.marks.imported_from,
            away: placement.marks.away,
            pull_request_url: self.pr_monitor.url_of(session.id()),
            capped: session
                .workspace()
                .permissions()
                .is_capped()
                .then_some(true),
            created_at: created_at(&self.journal_path(session.id())),
            further_by_mode_only: self.further_by_mode_only(session.id()).then_some(true),
            reaches_further: self.session_reaches_further(session.id()),
            open_requests: self.open_requests(session.id()),
            harness: Some(harness.clone()),
            mode: Some(harness.mode()),
            title: placement
                .title
                .unwrap_or_else(|| titles::from_first_message(&session.title())),
            reasoning: session
                .model()
                .is_some_and(|model| self.model_reasons(&model)),
            effort_sent: self.effort_sent(session),
            isolation_notice: self.isolation_notice(session.workspace()),
            ..summary(session)
        }
    }

    /// Kills every session's background commands and waits up to `timeout` for the kills, so
    /// none outlives the daemon (called on shutdown).
    pub async fn stop_background_processes(&self, timeout: Duration) {
        let mut sessions = self.sessions();
        sessions.extend(self.project_agents.sessions());
        let mut stops = tokio::task::JoinSet::new();
        for session in &sessions {
            let processes = session.workspace().processes().clone();
            stops.spawn(async move { processes.stop_all_and_wait(timeout).await });
        }
        let _ = tokio::time::timeout(timeout, stops.join_all()).await;
    }

    /// Every running session, ordered by id.
    pub fn sessions(&self) -> Vec<Arc<Session>> {
        let mut sessions: Vec<_> = self
            .sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held")
            .values()
            .cloned()
            .collect();
        sessions.sort_by(|a, b| a.id().cmp(b.id()));
        sessions
    }

    /// The persistent agent that started the session, if one did.
    pub(crate) fn started_by_agent(&self, id: &str) -> Option<String> {
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .and_then(|placement| placement.started_by.as_ref())
            .map(|started| started.agent_id.clone())
    }

    /// Stops tracking a session; once its other handles are gone it ends. Its journal is closed
    /// here and stays, so it can be resumed later: nothing more of this session is written.
    pub fn forget_session(&self, id: &str) {
        let removed = self
            .sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held")
            .remove(id);
        self.forget_browser(id, false);
        // Its background commands end with it, even while something still holds the session.
        if let Some(session) = removed {
            session.stop_processes();
            // The next session of this journal may start while the handle is still held, and
            // two must not write it.
            session.close_journal();
        }
        // So do its terminals, and its file handles (before anything is removed).
        self.end_session_terminals(id);
        self.end_session_files(id);
        // So do the approval cards that stand for its calls. After the session left the map:
        // `bridge_permission` queues no card for it from then on, so none is left behind.
        self.approvals().deny_session(id, "tool");
        if let Some(local) = self.local_supervisor() {
            local.end_session(id);
        }
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
    }

    /// A running session's checkpoints, when it records them.
    pub(crate) fn checkpoints_of(
        &self,
        id: &str,
    ) -> Option<Arc<crate::checkpoints::SessionCheckpoints>> {
        self.checkpoints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Copies the tool results session `parent` saved to files into a folder for `child`, so a
    /// conversation copied from the parent (a branch, a rewind) keeps paths that stay valid
    /// when the parent is deleted. Only the files `referenced` (the text the child's
    /// conversation is made of: its messages and journal) names are copied, so a branch made
    /// early in a long session does not carry the whole folder. A folder that is a link, in
    /// either session, is never followed. The copied messages are rewritten with
    /// [`rewrite_results_prefix`].
    pub(crate) fn inherit_saved_results(
        &self,
        parent: &str,
        child: &str,
        referenced: &[&str],
    ) -> Result<(), String> {
        let sessions = self.paths.data_dir().join("sessions");
        let from = imperium_engine::results_dir(&sessions.join(format!("{parent}.jsonl")));
        let to = imperium_engine::results_dir(&sessions.join(format!("{child}.jsonl")));
        copy_referenced_results(&from, &to, referenced)
            .map_err(|error| format!("could not copy the session's saved tool results: {error}"))
    }

    /// Gives `child` its own copy of the ejected scopes of session `parent` that `referenced`
    /// names (see [`imperium_engine::inherit_scopes`]): the paths in the copies name the
    /// child's saved results, so a recall in the child reads the child's own folder.
    pub(crate) fn inherit_saved_scopes(
        &self,
        parent: &str,
        child: &str,
        referenced: &[&str],
    ) -> Result<(), String> {
        let sessions = self.paths.data_dir().join("sessions");
        imperium_engine::inherit_scopes(
            &sessions.join(format!("{parent}.jsonl")),
            &sessions.join(format!("{child}.jsonl")),
            parent,
            child,
            referenced,
        )
        .map_err(|error| format!("could not copy the session's ejected scopes: {error}"))
    }

    /// The preview `session` must have been shown before it goes to `model`: `None` when none
    /// is needed (the model is local, the session is already hosted, or it holds no message
    /// from the user yet). Its token holds for this session, model and conversation only.
    pub(crate) fn hosted_pick(
        &self,
        session: &imperium_engine::Session,
        model: &imperium_engine::ResolvedModel,
    ) -> Result<Option<imperium_protocol::methods::HostedPreview>, String> {
        // A session whose model cannot be told apart is taken to be local.
        let local = session.model().is_some_and(|spec| {
            self.resolve_model(Some(&spec))
                .map_or(true, |current| current.local)
        });
        if model.local || !local {
            return Ok(None);
        }
        let secrets = crate::export::redaction::SessionSecrets {
            state: self.me.clone(),
            session_id: session.id().to_string(),
        };
        let preview = imperium_engine::switch_preview(&self.journal_path(session.id()), &secrets)?;
        if !preview.has_user_message {
            return Ok(None);
        }
        let (provider, name) = model.spec.split_once(':').unwrap_or(("", &model.spec));
        let bound = format!(
            "{}\n{}\n{}",
            session.id(),
            model.spec,
            session.recorded_events()
        );
        let mut lines = vec![format!("Provider {provider}, model {name}.")];
        lines.extend(preview.lines);
        Ok(Some(imperium_protocol::methods::HostedPreview {
            token: imperium_api::encoding::hex(
                &<sha2::Sha256 as sha2::Digest>::digest(bound.as_bytes())[..16],
            ),
            provider: provider.to_string(),
            model: name.to_string(),
            lines,
        }))
    }

    /// What hosted models were sent of session `id` so far.
    pub(crate) fn hosted_sent(&self, id: &str) -> Vec<imperium_protocol::methods::SentRecord> {
        imperium_engine::sent_records(&self.journal_path(id))
    }

    /// Deletes the folders of the tool results and the ejected scopes a session saved.
    pub(crate) fn forget_saved_results(&self, id: &str) {
        let journal = self
            .paths
            .data_dir()
            .join("sessions")
            .join(format!("{id}.jsonl"));
        let _ = std::fs::remove_dir_all(imperium_engine::results_dir(&journal));
        let _ = std::fs::remove_dir_all(imperium_engine::scopes_dir(&journal));
    }

    /// Starts a new session from session `id` as it was when its journal was `journal_bytes`
    /// long, with `messages` (its saved root conversation then) as its conversation. Returns the
    /// new session's id; the original is left as it is.
    pub(crate) fn fork_session(
        &self,
        id: &str,
        journal_bytes: u64,
        messages: Option<Vec<u8>>,
    ) -> Result<String, String> {
        let sessions = self.paths.data_dir().join("sessions");
        let mut meta: serde_json::Value = std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .ok_or("the session is not recorded, so it cannot be forked")?;
        let (journal, complete) =
            imperium_engine::journal_bytes(&sessions.join(format!("{id}.jsonl")))
                .map_err(|error| format!("could not read the session's journal: {error}"))?;
        let limit = usize::try_from(journal_bytes)
            .unwrap_or(usize::MAX)
            .min(journal.len());
        // Whole lines only.
        let cut = journal[..limit]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |at| at + 1);
        let new_id = new_session_id().map_err(|error| error.to_string())?;
        let new_journal = sessions.join(format!("{new_id}.jsonl"));
        // The fork is one file; a source with a part missing is copied as labelled.
        let mut copied = journal[..cut].to_vec();
        if !complete {
            copied.extend(imperium_engine::missing_part_line());
        }
        std::fs::write(&new_journal, &copied).map_err(|error| error.to_string())?;
        // Everything the fork made is removed if any step fails: the journal and its
        // companions, the metadata and the copied tool results.
        let cleanup = |state: &Self| {
            let _ = std::fs::remove_file(&new_journal);
            let _ = std::fs::remove_file(imperium_engine::messages_path(&new_journal));
            let _ = std::fs::remove_file(state.meta_path(&new_id));
            state.forget_saved_results(&new_id);
            state.remove_requests(&new_id);
        };
        let made = (|| -> Result<(), String> {
            // The tool results the new conversation points at: its messages when it is given
            // some, else its journal.
            let given = messages
                .as_deref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
            let kept = String::from_utf8_lossy(&journal[..cut]);
            let mut referenced: Vec<&str> = vec![kept.as_ref()];
            if let Some(given) = &given {
                referenced.push(given);
            }
            self.inherit_saved_results(id, &new_id, &referenced)?;
            self.inherit_saved_scopes(id, &new_id, &referenced)?;
            // What hosted models were sent of the parent stays true of the branch.
            imperium_engine::inherit_sent(
                &self.paths.data_dir().join(format!("sessions/{id}.jsonl")),
                &new_journal,
            )
            .map_err(|error| error.to_string())?;
            self.copy_requests(id, &new_id);
            if let Some(messages) = messages {
                let messages = match String::from_utf8(messages) {
                    Ok(text) => rewrite_results_prefix(&text, id, &new_id).into_bytes(),
                    Err(bytes) => bytes.into_bytes(),
                };
                std::fs::write(imperium_engine::messages_path(&new_journal), messages)
                    .map_err(|error| error.to_string())?;
            }
            if let Some(fields) = meta.as_object_mut() {
                let title = fields
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .filter(|title| !title.trim().is_empty())
                    .map(|title| format!("{title} (rewound)"));
                if let Some(title) = title {
                    fields.insert("title".into(), title.into());
                }
                fields.insert("pinned".into(), false.into());
                fields.insert("forked_from".into(), id.into());
                fields.remove("deferred_brief");
                // The report is owed by the session it was forked from alone.
                fields.remove("report_owed");
                // The pull request belongs to the session it was bound to.
                fields.remove("pull_request");
                // So does the right to answer its requests: the creator's caller key.
                fields.remove(super::caller_keys::META_FIELD);
                fields.remove(super::release::META_FIELD);
            }
            write_meta(&self.meta_path(&new_id), &meta.to_string())
                .map_err(|error| error.to_string())?;
            self.resume_from_meta(&new_id, &meta, &new_journal, false)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })();
        match made {
            Ok(()) => Ok(new_id),
            Err(error) => {
                cleanup(self);
                Err(error)
            }
        }
    }

    /// Records that the user took the session off the saved cookies, so a resume keeps it.
    pub(crate) fn record_browser_opt_out(
        &self,
        id: &str,
    ) -> Result<(), imperium_protocol::jsonrpc::ErrorObject> {
        self.modify_meta(id, |meta| {
            meta.insert(crate::browser_policy::RECORD_KEY.into(), true.into());
        })
        .map(|_| ())
        .map_err(|error| {
            imperium_protocol::jsonrpc::ErrorObject::new(
                imperium_protocol::jsonrpc::codes::INTERNAL_ERROR,
                format!("could not record the opt-out: {error}"),
            )
        })
    }

    /// Deletes the shared browser profile (`browser.clear_data` with no session).
    pub(crate) async fn clear_shared_browser_data(&self) -> Result<(), String> {
        let service = self
            .browser_service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(service) = service {
            return service.clear_shared().await;
        }
        let folder = self.paths.browser_profile_dir().join("shared");
        match std::fs::remove_dir_all(folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("could not delete the shared profile: {error}"))
            }
            _ => Ok(()),
        }
    }

    /// A running session's browser, which the user may take over.
    pub fn browser_of(&self, id: &str) -> Option<BrowserSetup> {
        self.browsers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Lets go of a session's browser handle and closes its browser, so the browser ends with
    /// the session. With `delete_profile` (the session was archived or deleted), a profile
    /// folder of the session's own goes too; otherwise it stays for when the session resumes.
    pub(crate) fn forget_browser(&self, id: &str, delete_profile: bool) {
        self.browsers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        let service = self
            .browser_service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(service) = service {
            service.end_session_detached(id, delete_profile);
        }
    }

    /// The browser service for `program`: the daemon's one, made first if there is none.
    pub(crate) fn browser_service(&self, program: PathBuf, headless: bool) -> Arc<BrowserService> {
        let existing = self
            .browser_service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(service) = existing {
            // New settings end the browsers that run under the old ones (they start again on
            // their next use, and placing one waits for the old processes to be gone). The
            // service does that in the background, outside this lock.
            service.reconfigure(program, headless);
            return service;
        }
        let mut config = BrowserConfig::new(program, self.paths.browser_profile_dir(), headless);
        config.preview = self.preview_ports.clone();
        let service = BrowserService::new(config);
        let mut slot = self
            .browser_service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Another session may have made it first.
        if let Some(first) = slot.as_ref() {
            return Arc::clone(first);
        }
        *slot = Some(Arc::clone(&service));
        drop(slot);
        // A per-session profile of a session that is gone (neither live nor resumable: an
        // archived one counts as gone), and a throwaway one left by a daemon that stopped, are
        // removed; placing a session waits for it.
        service.remove_orphans(&|id| {
            imperium_engine::journal_exists(&self.journal_path(id))
                && !self.archived_map().contains_key(id)
        });
        service
    }

    /// The ids of the browser processes the daemon runs, for the tests that look at what the
    /// operating system sees.
    #[doc(hidden)]
    pub fn browser_process_ids(&self) -> Vec<u32> {
        self.browser_service
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|service| service.process_ids())
            .unwrap_or_default()
    }

    pub fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions
            .lock()
            .expect("session map lock is never poisoned by a panic while held")
            .get(id)
            .cloned()
    }
}

/// Copies into `to` the regular files of the saved-results folder `from` whose names any of
/// `referenced` contains (the names are unique and have no characters JSON would escape, so
/// the text of a conversation holds them as they are). A folder that is a link is never
/// followed: a `from` that is one has nothing to copy, a `to` that is one is an error. Links
/// and other non-files inside `from` are skipped.
pub(super) fn copy_referenced_results(
    from: &std::path::Path,
    to: &std::path::Path,
    referenced: &[&str],
) -> std::io::Result<()> {
    if imperium_tools::is_link(from) || !from.is_dir() {
        return Ok(());
    }
    if imperium_tools::is_link(to) {
        return Err(std::io::Error::other(
            "the results folder is a link, which is never followed",
        ));
    }
    let mut made = false;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_text) = name.to_str() else {
            continue;
        };
        // `DirEntry::file_type` does not follow a link, so a link is not a file here.
        if !entry.file_type()?.is_file() || !referenced.iter().any(|text| text.contains(name_text))
        {
            continue;
        }
        if !made {
            std::fs::create_dir_all(to)?;
            if imperium_tools::is_link(to) {
                return Err(std::io::Error::other(
                    "the results folder is a link, which is never followed",
                ));
            }
            made = true;
        }
        // A new file only: a link planted under the name is never written through.
        let mut source = std::fs::File::open(entry.path())?;
        let mut copy = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to.join(&name))?;
        std::io::copy(&mut source, &mut copy)?;
    }
    Ok(())
}

/// `text` (a saved conversation) with the folder of the parent session's saved tool results,
/// `<parent>.results`, renamed to the child's, whose copy of the files the paths now name.
pub(super) fn rewrite_results_prefix(text: &str, parent: &str, child: &str) -> String {
    text.replace(&format!("{parent}.results"), &format!("{child}.results"))
}

/// What a list shows of a session whose saved conversation cannot be read.
fn unloadable_detail(fault: &imperium_engine::ConversationFault) -> String {
    let choices = if fault.previous_copy {
        "Open its previous copy (without what the last turn added), or start again with an \
         empty conversation; either keeps every file."
    } else {
        "There is no earlier copy: start again with an empty conversation, which keeps every \
         file, or leave it as it is."
    };
    format!(
        "This session could not be opened: its saved conversation cannot be read ({}). {choices}",
        fault.reason
    )
}

#[cfg(test)]
mod saved_results_tests {
    use super::{copy_referenced_results, rewrite_results_prefix};
    use std::path::Path;

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn link(target: &Path, at: &Path) {
        std::os::unix::fs::symlink(target, at).unwrap();
    }

    #[cfg(windows)]
    fn link(target: &Path, at: &Path) {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[tokio::test]
    async fn a_fork_that_cannot_resume_leaves_nothing_behind_in_sessions() {
        let config = "[models]
default = \"fake:m\"
[endpoints.fake]
base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false
";
        let settings = imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("test".into()),
                config.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let state =
            crate::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        let (session, _) = state
            .create_session(&folder.path().display().to_string(), None)
            .unwrap();
        let id = session.id().to_string();
        let sessions = imperium_config::Paths::under(home.path())
            .data_dir()
            .join("sessions");
        // A saved result in the parent, which the fork's conversation names.
        let results = sessions.join(format!("{id}.results"));
        std::fs::create_dir_all(&results).unwrap();
        std::fs::write(results.join("1-grep.txt"), "the whole output").unwrap();
        // The meta now names a workspace that is gone, so the fork cannot resume.
        let meta_path = sessions.join(format!("{id}.meta.json"));
        let mut meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&meta_path).unwrap()).unwrap();
        meta["project_dir"] = folder.path().join("gone").display().to_string().into();
        meta.as_object_mut().unwrap().remove("environment_id");
        std::fs::write(&meta_path, meta.to_string()).unwrap();
        let before = files(&sessions);

        let messages = format!(
            "Full output saved to {}",
            results.join("1-grep.txt").display()
        );
        let error = state.fork_session(&id, 0, Some(messages.into_bytes()));
        assert!(error.is_err(), "the fork should not resume: {error:?}");
        // No journal, messages, meta or results folder of the failed fork is left.
        assert_eq!(files(&sessions), before);
    }

    #[test]
    fn only_the_files_the_conversation_names_are_copied() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.results"), dir.path().join("b.results"));
        std::fs::create_dir(&from).unwrap();
        for name in ["1-grep.txt", "2-grep.txt", "3-run_command.txt"] {
            std::fs::write(from.join(name), name).unwrap();
        }
        let messages = r#"[{"content":"saved to /d/a.results/1-grep.txt"}]"#;
        let journal = "{\"output\":\"Full output saved to /d/a.results/3-run_command.txt\"}";
        copy_referenced_results(&from, &to, &[messages, journal]).unwrap();
        assert_eq!(files(&to), ["1-grep.txt", "3-run_command.txt"]);
        assert_eq!(
            std::fs::read_to_string(to.join("1-grep.txt")).unwrap(),
            "1-grep.txt"
        );
    }

    #[test]
    fn nothing_referenced_copies_nothing_and_makes_no_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.results"), dir.path().join("b.results"));
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("1-grep.txt"), "x").unwrap();
        copy_referenced_results(&from, &to, &["no paths here"]).unwrap();
        assert!(!to.exists());
        // No parent folder at all is also nothing to copy.
        copy_referenced_results(&dir.path().join("none"), &to, &["1-grep.txt"]).unwrap();
        assert!(!to.exists());
    }

    #[test]
    fn a_linked_folder_is_never_followed_on_either_side() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("1-grep.txt"), "secret").unwrap();
        // A linked parent folder has nothing to copy.
        let linked_from = dir.path().join("a.results");
        link(&real, &linked_from);
        let to = dir.path().join("b.results");
        copy_referenced_results(&linked_from, &to, &["1-grep.txt"]).unwrap();
        assert!(!to.exists());
        // A linked child folder is refused, and nothing is written through it.
        let from = dir.path().join("c.results");
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("1-grep.txt"), "x").unwrap();
        let target = dir.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        let linked_to = dir.path().join("d.results");
        link(&target, &linked_to);
        assert!(copy_referenced_results(&from, &linked_to, &["1-grep.txt"]).is_err());
        assert!(files(&target).is_empty());
    }

    #[test]
    fn only_the_parents_results_folder_is_renamed() {
        let text = r#"saved to /d/sessions/aaaa.results/1-grep.txt; also /d/sessions/aaaa.jsonl and /d/sessions/bbbb.results/x"#;
        assert_eq!(
            rewrite_results_prefix(text, "aaaa", "cccc"),
            r#"saved to /d/sessions/cccc.results/1-grep.txt; also /d/sessions/aaaa.jsonl and /d/sessions/bbbb.results/x"#
        );
    }
}
