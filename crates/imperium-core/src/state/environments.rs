use super::*;
use imperium_automation::RunOutcome;
use imperium_protocol::session::SessionStatus;

/// The most messages that wait on a persistent or project agent's root queue. Reports, reviews
/// and steering do not count against it and are never refused.
pub(crate) const AGENT_QUEUE_LIMIT: usize = 50;

/// Where a message to several agents went.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Told {
    pub(crate) delivered: usize,
    pub(crate) held: usize,
    /// Not taken: the agent's queue is full, or its session is closed.
    pub(crate) refused: usize,
}

impl Told {
    pub(crate) fn taken(&self) -> usize {
        self.delivered + self.held
    }

    pub(crate) fn outcome(&self) -> RunOutcome {
        if self.held > 0 {
            RunOutcome::Held
        } else if self.delivered > 0 {
            RunOutcome::Delivered
        } else {
            RunOutcome::NotDelivered
        }
    }
}

/// Whether an agent's queue takes no more: a message of a `sender` that already waits is merged
/// into it, so it is always taken.
pub(crate) fn queue_full(session: &Session, sender: Option<&str>) -> bool {
    let waiting = session.queue(None).unwrap_or_default();
    waiting.iter().filter(|message| !message.steer).count() >= AGENT_QUEUE_LIMIT
        && !(sender.is_some()
            && waiting
                .iter()
                .any(|message| message.sender.as_deref() == sender))
}

impl DaemonState {
    /// Records an agent's changed profile with the sessions it binds, so a session of an agent
    /// deleted later is not looser than the agent was.
    pub(crate) fn agent_permissions_changed(
        &self,
        agent_id: &str,
        permissions: &imperium_protocol::agents::AgentPermissions,
    ) {
        let bound: Vec<String> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, placement)| placement.agent_id.as_deref() == Some(agent_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in bound {
            self.update_meta(&id, |meta| {
                meta.insert(
                    "agent_permissions".into(),
                    serde_json::to_value(permissions).unwrap_or_default(),
                );
            });
        }
    }

    pub fn project_agents(&self) -> &ProjectAgents {
        &self.project_agents
    }

    /// Whether a session of the user's own (not background, not a persistent agent) in the
    /// environment has a turn running, waits on the user, or had activity within `idle`.
    pub(crate) fn environment_user_active(&self, environment_id: &str, idle: Duration) -> bool {
        for session in self.sessions() {
            let placement = self
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(session.id())
                .cloned()
                .unwrap_or_default();
            if placement.environment_id.as_deref() != Some(environment_id) {
                continue;
            }
            // Talking to one of the environment's persistent agents is being active in it.
            if placement.persistent {
                let talked = self
                    .project_agents
                    .environment_agents()
                    .into_iter()
                    .find(|(_, _, session_id)| session_id == session.id())
                    .is_some_and(|(_, agent_id, _)| {
                        self.initiative.chatted_within(&agent_id, idle_ms(idle))
                    });
                if talked {
                    return true;
                }
                continue;
            }
            if session.is_background() {
                continue;
            }
            if matches!(
                session.status().0,
                SessionStatus::Working | SessionStatus::NeedsAttention
            ) {
                return true;
            }
            let recent = self
                .session_activity_ms(session.id())
                .is_some_and(|at| imperium_api::time::unix_ms().saturating_sub(at) < idle_ms(idle));
            if recent {
                return true;
            }
        }
        false
    }

    /// Whether a session that is not archived or deleted is in environment `environment_id`: a
    /// running one, or one saved on disk that was not resumed (it still resumes when used).
    fn environment_has_live_session(&self, environment_id: &str) -> bool {
        let running = self.sessions().into_iter().any(|session| {
            self.placement(session.id()).environment_id.as_deref() == Some(environment_id)
        });
        if running {
            return true;
        }
        let Ok(entries) = std::fs::read_dir(self.paths.data_dir().join("sessions")) else {
            // Unreadable: it is not known to be free, so it is kept.
            return true;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            if !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".meta.json"))
            {
                return false;
            }
            // A record that cannot be read or parsed may name this environment: it counts as
            // live, so an environment is never deleted under a session that may exist.
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .is_none_or(|meta| {
                    meta["environment_id"].as_str() == Some(environment_id)
                        && meta["archived"] != true
                })
        })
    }

    /// Deletes environment `environment_id` when it is temporary and no live session is in it
    /// any more, after its last session was archived or deleted. Only the environment's record
    /// goes: the folders and files it names, any worktree and any scratch folder are kept. True
    /// when it was deleted. The check and the delete run under `temporary_lock`, which a session
    /// started in a temporary environment holds from its environment lookup until it is
    /// registered, so a session cannot start in an environment this deletes.
    pub fn sweep_temporary_environment(&self, environment_id: &str) -> bool {
        // Most environments are the user's: they are left without taking the lock a session
        // start holds.
        let is_temporary = || {
            self.environments
                .get(environment_id)
                .is_some_and(|env| env.temporary)
        };
        if !is_temporary() {
            return false;
        }
        // Git runs before the lock: a session start must not wait for it.
        let removable = self
            .environments
            .get(environment_id)
            .is_some_and(|env| env.agents.is_empty() && !env.builtin);
        if removable && !self.environment_has_live_session(environment_id) {
            self.clean_owned(environment_id);
        }
        let _guard = self
            .temporary_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Again under the lock: it may have been kept, or deleted, since.
        if !is_temporary() || self.environment_has_live_session(environment_id) {
            return false;
        }
        match self.environments.delete_temporary(environment_id) {
            Ok(true) => {
                self.forget_candidates(environment_id);
                tracing::info!(environment = %environment_id, "removed a temporary environment whose sessions ended");
                self.announce_environments();
                true
            }
            Ok(false) => false,
            Err(error) => {
                tracing::warn!(environment = %environment_id, %error, "could not remove a temporary environment");
                false
            }
        }
    }

    /// At start: deletes the temporary environments no live session is in, which a daemon that
    /// ended before its sessions did left behind. Returns how many went.
    pub fn sweep_temporary_environments(&self) -> usize {
        self.environments
            .temporary_ids()
            .into_iter()
            .filter(|id| self.sweep_temporary_environment(id))
            .count()
    }

    /// Starts the agents of projects with `agent = true`, and the persistent agents of
    /// environments that have been given any.
    pub fn start_project_agents(self: &Arc<Self>) {
        crate::project_agent::start(self);
        crate::project_agent::start_environment_agents(self);
    }

    /// Tries again to start the persistent agents that could not, after a settings change.
    pub(crate) fn retry_failed_environment_agents(&self) {
        let failed = self.project_agents.environments_with_start_errors();
        // Starting a session needs the async runtime.
        if failed.is_empty() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        for environment_id in failed {
            me.sync_environment_agent(&environment_id);
        }
        self.announce_environments();
    }

    /// Starts an environment's persistent agents that are not running and stops the ones that
    /// were deleted.
    pub fn sync_environment_agent(self: &Arc<Self>, environment_id: &str) {
        crate::project_agent::sync_environment_agent(self, environment_id);
    }

    /// Wakes a project's agent with a message; false when the project has no agent.
    pub fn tell_project_agent(&self, project: &Path, text: String) -> bool {
        self.project_agents
            .get(project)
            .is_some_and(|agent| agent.send(text).is_ok())
    }

    /// Sends an agent a message of the daemon's own (a schedule's, `sender` naming it): the turn
    /// on it is unattended, and repeats that wait are merged. Says where it went, `None` when
    /// the queue is full or the session is closed.
    pub(crate) fn send_unattended(
        &self,
        session: &Session,
        text: String,
        sender: &str,
    ) -> Option<RunOutcome> {
        if queue_full(session, Some(sender)) {
            return None;
        }
        let held = session.is_stopped() || session.status().0 == SessionStatus::Paused;
        // The id says the daemon wrote it. It is journalled, so it stays so after a restart,
        // and a turn on it may not use the user's signed-in browser.
        let message_id = imperium_engine::daemon_turn_id(&session.reserve_message_id());
        self.approvals().mark_unattended(session.id(), &message_id);
        session
            .send_from(message_id, text, sender.to_string())
            .ok()?;
        Some(if held {
            RunOutcome::Held
        } else {
            RunOutcome::Delivered
        })
    }

    /// Wakes the agents of environment `environment_id` with a message: the one persistent agent
    /// `to_agent` names (by name or id, ignoring case), else all of them and the project agent
    /// attached to the environment (`[[projects]]` `environment`). Returns how many got it.
    pub fn tell_environment_agents(
        &self,
        environment_id: &str,
        to_agent: Option<&str>,
        text: &str,
    ) -> usize {
        self.tell_environment_agents_from(environment_id, to_agent, text, "daemon")
            .taken()
    }

    /// [`Self::tell_environment_agents`] for a named sender, saying where the message went.
    pub(crate) fn tell_environment_agents_from(
        &self,
        environment_id: &str,
        to_agent: Option<&str>,
        text: &str,
        sender: &str,
    ) -> Told {
        let mut told = Told::default();
        let Some(env) = self.environments.get(environment_id) else {
            return told;
        };
        let wanted: Vec<String> = env
            .agents
            .iter()
            .filter(|agent| {
                to_agent.is_none_or(|name| {
                    agent.id == name
                        || agent.name.trim().to_lowercase() == name.trim().to_lowercase()
                })
            })
            .map(|agent| agent.id.clone())
            .collect();
        let mut targets: Vec<Arc<Session>> = self
            .project_agents
            .agents_of(environment_id)
            .into_iter()
            .filter(|(agent_id, _)| wanted.contains(agent_id))
            .map(|(_, session)| session)
            .collect();
        if to_agent.is_none() {
            targets.extend(
                self.project_agents
                    .get(&crate::project_agent::environment_key(environment_id)),
            );
        }
        for session in targets {
            match self.send_unattended(&session, text.to_string(), sender) {
                Some(RunOutcome::Held) => told.held += 1,
                Some(_) => told.delivered += 1,
                None => told.refused += 1,
            }
        }
        told
    }

    /// The first local folder of environment `id`.
    pub(crate) fn environment_folder(&self, id: &str) -> Option<std::path::PathBuf> {
        self.environments
            .get(id)
            .filter(|env| !env.runtime.is_remote())
            .and_then(|env| env.folders.first().cloned())
            .map(std::path::PathBuf::from)
    }

    /// What environment `environment_id`'s own configuration files change, for
    /// `environments.config`.
    pub fn environment_config(&self, environment_id: &str) -> EnvironmentConfigResult {
        let folder = self
            .environments
            .get(environment_id)
            .filter(|env| !env.runtime.is_remote())
            .and_then(|env| env.folders.first().cloned());
        let trusted = folder.as_deref().is_some_and(|folder| {
            crate::project_trust::trusts(&self.paths, &self.settings(), Path::new(folder))
        });
        let settings = self.environment_settings(Some(environment_id));
        EnvironmentConfigResult {
            folder,
            files: settings
                .files
                .iter()
                .map(|file| file.display().to_string())
                .collect(),
            trusted,
            applied: settings.applied,
            refused: settings.refused,
        }
    }

    /// The settings a new session in `environment_id` starts with: the user's, narrowed by the
    /// environment's own `.imperium/config.toml` in its first folder, which can only narrow
    /// them ([`EnvironmentConfig`]). Sessions outside an environment, on a remote runtime, or
    /// in an environment without a folder have no such files.
    pub fn environment_settings(&self, environment_id: Option<&str>) -> EnvironmentSettings {
        let base = self.settings();
        let folder = environment_id
            .and_then(|id| self.environments.get(id))
            .filter(|env| !env.runtime.is_remote())
            .and_then(|env| env.folders.first().cloned().map(|folder| (env.id, folder)));
        match folder {
            Some((id, folder)) => {
                let folder = Path::new(&folder);
                let held = crate::project_trust::verified(&self.paths, &base, folder);
                let mut out = EnvironmentConfig::load(folder, &id).apply(&held);
                out.settings.mcp.trusted_projects = base.mcp.trusted_projects.clone();
                out
            }
            None => EnvironmentSettings::unchanged((*base).clone()),
        }
    }

    pub fn environments(&self) -> &Environments {
        &self.environments
    }

    /// The environments, with which of them can start sessions on git worktrees.
    pub fn environment_list(&self) -> imperium_protocol::methods::EnvironmentListResult {
        let mut environments = self.environments.list();
        for env in &mut environments {
            self.project_agents.fill_start_errors(&mut env.agents);
        }
        let git = environments
            .iter()
            .filter(|env| env.runtime == imperium_protocol::methods::EnvironmentRuntime::Local)
            .filter(|env| {
                env.folders
                    .iter()
                    .any(|folder| crate::worktrees::in_repository(Path::new(folder)))
            })
            .map(|env| env.id.clone())
            .collect();
        imperium_protocol::methods::EnvironmentListResult { environments, git }
    }

    /// Applies environment `id`'s saved rules to its running sessions (its grants apply to
    /// sessions started from now on) and tells every client.
    pub fn environment_permissions_changed(&self, id: &str) {
        if let Some(env) = self.environments.get(id) {
            self.permissions.set_environment(id, &env.permissions.rules);
        }
        self.announce_environments();
    }

    /// Refuses file-tool and sandboxed-command writes into the plugin folders every known
    /// environment's merged settings list (a trusted project's `.imperium/config.toml` can add
    /// folders, which skip the load-time gate). Run when the daemon starts, whenever the
    /// environments change and whenever the settings are replaced, so a folder is guarded before
    /// any session in it loads; a session's own load adds its folders too.
    pub(crate) fn guard_environment_plugin_folders(&self) {
        for env in self.environments.list() {
            let merged = self.environment_settings(Some(&env.id));
            for dir in &merged.settings.extensions.plugin_dirs {
                super::protect::guard_plugin_dir(dir);
            }
        }
    }

    /// Tells every client the summaries of environment `id`'s running sessions again
    /// (`session.updated`), after its own permissions changed: whether a session reaches
    /// further than a plain one (`SessionSummary.reaches_further`) follows them, and a client
    /// picks the connection for a turn by it.
    pub fn announce_environment_sessions(&self, id: &str) {
        for session in self.sessions() {
            if self.placement(session.id()).environment_id.as_deref() == Some(id) {
                self.announce(
                    imperium_protocol::methods::SESSION_UPDATED,
                    self.summary(&session),
                );
            }
        }
    }

    /// Tells every client the environments changed.
    pub fn announce_environments(&self) {
        self.guard_environment_plugin_folders();
        self.announce(
            imperium_protocol::methods::ENVIRONMENTS_CHANGED,
            self.environment_list(),
        );
    }
}
