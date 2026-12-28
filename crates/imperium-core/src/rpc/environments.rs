use super::*;
use crate::state::{CreateWorktreeParams, CreateWorktreeResult};

/// `environments.create_worktree`, which only the daemon's own MCP server calls.
struct CreateWorktree;

impl imperium_protocol::methods::Method for CreateWorktree {
    const NAME: &'static str = "environments.create_worktree";
    type Params = CreateWorktreeParams;
    type Result = CreateWorktreeResult;
}
use crate::environments::FolderGuard;
use std::path::Path;

/// What a caller that is not the user is refused, for `sessions`.
const SESSIONS_CALL: &str = "set how an environment's sessions start";

impl Connection {
    /// The `environments` methods: `None` for a method of another group.
    pub(super) fn dispatch_environments(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            EnvironmentTestRuntime::NAME => {
                call_later::<EnvironmentTestRuntime, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move {
                        let env = state.environments().find(&params.id).map_err(|error| {
                            ErrorObject::new(codes::INVALID_PARAMS, error.to_string())
                        })?;
                        let runner = state.runner();
                        Ok(
                            crate::runtimes::test(&env.runtime, runner.as_ref(), cfg!(windows))
                                .await,
                        )
                    }
                })
            }
            // Asks nothing, so it is for a process of the user's own only (their MCP client),
            // never a token holder, a phone or an agent's process.
            CreateWorktree::NAME => call_later::<CreateWorktree, _>(
                c.params.take(),
                c.later,
                |params: CreateWorktreeParams| {
                    let admitted = self.user_only("create a worktree in an environment");
                    let state = Arc::clone(&self.state);
                    async move {
                        admitted?;
                        blocking(move || state.create_agent_worktree(&params)).await
                    }
                },
            ),
            // A request to widen an environment is decided by the user's rules and, failing
            // those, their answer; the caller (the MCP server) cannot answer it itself.
            EnvironmentRequestFolder::NAME => {
                call_later::<EnvironmentRequestFolder, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move { crate::environment_access::request_folder(&state, params).await }
                })
            }
            EnvironmentRequestMemory::NAME => {
                call_later::<EnvironmentRequestMemory, _>(c.params.take(), c.later, |params| {
                    let state = Arc::clone(&self.state);
                    async move { crate::environment_access::request_memory(&state, params).await }
                })
            }
            method if method.starts_with("environments.") => {
                self.environment_call(method, c.params.take())
            }
            _ => return None,
        })
    }
}

impl Connection {
    /// The protected-folder check (`environment_access::protected_folder_guard`) for a caller
    /// that is not the user, `None` for the user's own process.
    pub(super) fn protected_folders_guard(
        &self,
    ) -> Option<impl Fn(&str, &str) -> Option<String> + use<>> {
        (!self.is_the_user())
            .then(|| crate::environment_access::protected_folder_guard(&self.state))
    }

    /// The `environments.*` methods; every change is announced to all clients.
    pub(super) fn environment_call(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, ErrorObject> {
        let envs = self.state.environments();
        let failed = |error: EnvironmentError| {
            let code = match error {
                EnvironmentError::Save(_) | EnvironmentError::ReadOnly(_) => codes::INTERNAL_ERROR,
                EnvironmentError::Refused(_) => codes::FORBIDDEN,
                _ => codes::INVALID_PARAMS,
            };
            ErrorObject::new(code, error.to_string())
        };
        let result = match method {
            EnvironmentList::NAME => {
                return call::<EnvironmentList>(params, |_: EnvironmentListParams| {
                    Ok(self.state.environment_list())
                });
            }
            EnvironmentConfigGet::NAME => {
                return call::<EnvironmentConfigGet>(params, |p: EnvironmentRef| {
                    let env = envs.find(&p.id).map_err(failed)?;
                    Ok(self.state.environment_config(&env.id))
                });
            }
            EnvironmentCreate::NAME => {
                call::<EnvironmentCreate>(params, |p: EnvironmentCreateParams| {
                    // An environment's permission rules widen or narrow its sessions': setting
                    // them is the user's own call.
                    if p.permissions.is_some() {
                        self.user_only_widening(false, "set an environment's permission rules")?;
                    }
                    // Its worktree folder takes the place of `worktrees.location`, which is the
                    // user's own setting: a folder anywhere the daemon may write.
                    if p.worktree_dir.is_some() {
                        self.user_only_widening(false, "set an environment's worktree folder")?;
                    }
                    // Mode, profile and code mode say what its sessions run and may do.
                    if let Some(sessions) = &p.sessions {
                        self.user_only_widening(false, SESSIONS_CALL)?;
                        if let Some(profile) = sessions.profile.as_deref() {
                            let project = p.folders.first().map(Path::new);
                            self.state
                                .check_environment_profile(profile, None, project)
                                .map_err(|error| failed(EnvironmentError::Invalid(error)))?;
                        }
                    }
                    // The deprecated `persistent_agent` adds an agent, as `agent_create` does.
                    if p.persistent_agent == Some(true) {
                        self.user_only_widening(false, "add a persistent agent")?;
                    }
                    // A caller that is not the user (the MCP harness's temporary environments,
                    // an agent's command) may name only folders the daemon would hand out to
                    // `environments.request_folder`: never a protected one.
                    let guard = self
                        .protected_folders_guard()
                        .filter(|_| !p.folders.is_empty());
                    let env = envs
                        .create_guarded(p, guard.as_ref().map(|guard| guard as FolderGuard<'_>))
                        .map_err(failed)?;
                    self.state.sync_environment_agent(&env.id);
                    Ok(envs.get(&env.id).unwrap_or(env))
                })
            }
            EnvironmentUpdate::NAME => {
                call::<EnvironmentUpdate>(params, |p: EnvironmentUpdateParams| {
                    if p.permissions.is_some() {
                        self.user_only_widening(false, "change an environment's permission rules")?;
                    }
                    if p.worktree_dir.is_some() {
                        self.user_only_widening(false, "change an environment's worktree folder")?;
                    }
                    // The runtime of a container environment is its sandbox.
                    if p.runtime.is_some() {
                        self.user_only_widening(false, "change an environment's runtime")?;
                    }
                    if p.persistent_agent == Some(true) {
                        self.user_only_widening(false, "add a persistent agent")?;
                    }
                    if let Some(sessions) = &p.sessions {
                        self.user_only_widening(false, SESSIONS_CALL)?;
                        // A profile the environment already has is not refused again, so the
                        // other two can change after it stopped resolving.
                        let kept = envs.get(&p.id);
                        let kept_profile = kept
                            .as_ref()
                            .and_then(|env| env.sessions.as_ref())
                            .and_then(|sessions| sessions.profile.as_deref());
                        if let Some(profile) = sessions.profile.as_deref()
                            && Some(profile.trim()) != kept_profile
                        {
                            let project = kept
                                .as_ref()
                                .and_then(|env| env.folders.first())
                                .map(Path::new);
                            self.state
                                .check_environment_profile(profile, Some(&p.id), project)
                                .map_err(|error| failed(EnvironmentError::Invalid(error)))?;
                        }
                    }
                    let id = p.id.clone();
                    let renamed = p.name.is_some();
                    let runtime_changed = p.runtime.is_some();
                    let permissions_changed = p.permissions.is_some();
                    let env = envs.update(p).map_err(failed)?;
                    if permissions_changed {
                        // Running sessions follow the new rules from their next call.
                        self.state
                            .permissions()
                            .set_environment(&id, &env.permissions.rules);
                        // Whether its sessions reach further may have changed with them.
                        self.state.announce_environment_sessions(&id);
                    }
                    if runtime_changed {
                        // The agents' tools follow the new runtime from their next start.
                        crate::project_agent::restart_environment_agents(&self.state, &id, None);
                    } else {
                        self.state.sync_environment_agent(&id);
                    }
                    if renamed {
                        crate::project_agent::retitle_environment_agents(&self.state, &id);
                    }
                    Ok(envs.get(&id).unwrap_or(env))
                })
            }
            EnvironmentAgentList::NAME => {
                let environment_id = params
                    .as_ref()
                    .and_then(|params| params["environment_id"].as_str())
                    .unwrap_or_default()
                    .to_string();
                return call::<EnvironmentAgentList>(params, |p: EnvironmentAgentListParams| {
                    let env = envs.get(&p.environment_id).ok_or_else(|| {
                        failed(EnvironmentError::NotFound(p.environment_id.clone()))
                    })?;
                    let mut agents = env.agents;
                    self.state.project_agents().fill_start_errors(&mut agents);
                    crate::agent_store::status::fill(&self.state, &mut agents);
                    if p.include_deleted {
                        agents.extend(crate::project_agent::deleted_agents(
                            &self.state,
                            &p.environment_id,
                        ));
                    }
                    Ok(EnvironmentAgentListResult { agents })
                })
                .map(|listed| with_missing_folders(&self.state, &environment_id, listed));
            }
            EnvironmentAgentCreate::NAME => {
                // Not in the protocol's params: read from the same object.
                let first_task = first_task_of(params.as_ref());
                call::<EnvironmentAgentCreate>(params, |p: EnvironmentAgentCreateParams| {
                    // A persistent agent runs on its own (unrestricted when it has no profile):
                    // adding one is the user's own call.
                    self.user_only_widening(false, "add a persistent agent")?;
                    // Checked before the agent is added, so a refused profile adds nothing.
                    let permissions = p
                        .permissions
                        .as_ref()
                        .map(crate::permissions::checked_agent_permissions)
                        .transpose()
                        .map_err(|message| failed(EnvironmentError::Invalid(message)))?;
                    let model = p
                        .model
                        .as_deref()
                        .map(crate::environments::checked_agent_model)
                        .transpose()
                        .map_err(failed)?
                        .flatten();
                    let mode = run_setting::<imperium_api::PermissionMode>(
                        p.permission_mode.as_deref(),
                        "permission mode",
                    )
                    .map_err(failed)?;
                    let effort = run_setting::<imperium_api::Effort>(p.effort.as_deref(), "effort")
                        .map_err(failed)?;
                    let first_task = first_task.map_err(failed)?;
                    // No sync starts the agent before its first task is in its inbox.
                    let starting = self.state.project_agents().sync_lock(&p.environment_id);
                    let starting = starting
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let agent = envs
                        .add_agent(&p.environment_id, &p.name, p.role.as_deref())
                        .map_err(failed)?;
                    if let Some(task) = &first_task
                        && let Err(message) = keep_first_task(&self.state, &agent.id, task)
                    {
                        // A task that cannot be kept adds no agent, so the form can retry.
                        let _ = envs.remove_agent(&p.environment_id, &agent.id);
                        return Err(failed(EnvironmentError::Invalid(message)));
                    }
                    if let Some(initiative) = p.initiative {
                        envs.set_agent_initiative(&p.environment_id, &agent.id, initiative)
                            .map_err(failed)?;
                        if initiative == imperium_protocol::initiative::Initiative::Act {
                            self.state
                                .initiative()
                                .postpone_review(&agent.id, imperium_api::time::unix_ms());
                        }
                    }
                    let agent = match &permissions {
                        Some(permissions) => envs
                            .set_agent_permissions(&p.environment_id, &agent.id, permissions)
                            .map_err(failed)?,
                        None => agent,
                    };
                    let agent = envs
                        .set_agent_run_settings(&p.environment_id, &agent.id, mode, effort)
                        .map_err(failed)?;
                    let agent = match model {
                        Some(model) => envs
                            .set_agent_model(&p.environment_id, &agent.id, Some(model))
                            .map_err(failed)?,
                        None => agent,
                    };
                    if let Some(minutes) = p.request_expiry_minutes {
                        envs.set_agent_request_expiry(&p.environment_id, &agent.id, minutes)
                            .map_err(failed)?;
                    }
                    let agent = envs
                        .set_agent_limits(
                            &p.environment_id,
                            &agent.id,
                            p.max_concurrent,
                            p.max_per_day,
                        )
                        .map_err(failed)?;
                    drop(starting);
                    // Started at once; an environment without folders starts it when one is
                    // added. Whether it did, and if not why, goes back with it.
                    let failed = crate::project_agent::sync_environment_agent_report(
                        &self.state,
                        &p.environment_id,
                    );
                    let agent = self.agent_of(&p.environment_id, &agent.id).unwrap_or(agent);
                    let reason = failed
                        .into_iter()
                        .find(|(id, _)| *id == agent.id)
                        .map(|(_, reason)| reason);
                    Ok(EnvironmentAgentCreated {
                        started: self.state.project_agents().agent(&agent.id).is_some(),
                        reason,
                        agent,
                    })
                })
            }
            EnvironmentAgentUpdate::NAME => {
                call::<EnvironmentAgentUpdate>(params, |p: EnvironmentAgentUpdateParams| {
                    // Its permission profile and its initiative say what it may do on its own,
                    // and its model where its conversation is sent and what it costs.
                    // Its name and role are its standing instructions.
                    if p.name.is_some()
                        || p.role.is_some()
                        || p.permissions.is_some()
                        || p.initiative.is_some()
                        || p.model.is_some()
                        || p.permission_mode.is_some()
                        || p.effort.is_some()
                        || p.request_expiry_minutes.is_some()
                    {
                        self.user_only_widening(
                            false,
                            "change a persistent agent's name, role, permissions, initiative or model",
                        )?;
                    }
                    // Raising a session limit widens what the agent does alone; lowering it
                    // does not.
                    let kept = self.agent_of(&p.environment_id, &p.agent_id);
                    let raises = |new: Option<u32>, old: Option<u32>, default: u32| {
                        new.is_some_and(|new| {
                            let new = if new == 0 { default } else { new };
                            new > old.unwrap_or(default)
                        })
                    };
                    if raises(
                        p.max_concurrent,
                        kept.as_ref().and_then(|agent| agent.max_concurrent),
                        crate::project_agent::ENVIRONMENT_MAX_SESSIONS as u32,
                    ) || raises(
                        p.max_per_day,
                        kept.as_ref().and_then(|agent| agent.max_per_day),
                        crate::project_agent::ENVIRONMENT_MAX_PER_DAY,
                    ) {
                        self.user_only_widening(
                            false,
                            "raise a persistent agent's session limits",
                        )?;
                    }
                    // Checked before anything changes, so a refused name changes nothing.
                    let mode = run_setting::<imperium_api::PermissionMode>(
                        p.permission_mode.as_deref(),
                        "permission mode",
                    )
                    .map_err(failed)?;
                    let effort = run_setting::<imperium_api::Effort>(p.effort.as_deref(), "effort")
                        .map_err(failed)?;
                    let model = p
                        .model
                        .as_deref()
                        .map(crate::environments::checked_agent_model)
                        .transpose()
                        .map_err(failed)?;
                    let permissions = p
                        .permissions
                        .as_ref()
                        .map(crate::permissions::checked_agent_permissions)
                        .transpose()
                        .map_err(|message| failed(EnvironmentError::Invalid(message)))?;
                    let before = self.agent_of(&p.environment_id, &p.agent_id);
                    let was_act = before.as_ref().is_some_and(|agent| {
                        agent.initiative == imperium_protocol::initiative::Initiative::Act
                    });
                    let agent = envs
                        .update_agent(
                            &p.environment_id,
                            &p.agent_id,
                            p.name.as_deref(),
                            p.role.as_deref(),
                        )
                        .map_err(failed)?;
                    if let Some(minutes) = p.request_expiry_minutes {
                        envs.set_agent_request_expiry(&p.environment_id, &p.agent_id, minutes)
                            .map_err(failed)?;
                    }
                    let agent = if p.max_concurrent.is_some() || p.max_per_day.is_some() {
                        envs.set_agent_limits(
                            &p.environment_id,
                            &agent.id,
                            p.max_concurrent,
                            p.max_per_day,
                        )
                        .map_err(failed)?
                    } else {
                        agent
                    };
                    // What the agent may do changed: its schedules are approved again.
                    if (p.permissions.is_some() || p.permission_mode.is_some())
                        && let Some(scheduler) = self.state.scheduler()
                    {
                        scheduler.unapprove_agent_tasks(&p.agent_id);
                        scheduler.withdraw_messages(&self.state, |task| {
                            scheduler.task_agent(task).as_deref() == Some(p.agent_id.as_str())
                        });
                    }
                    // A changed profile applies at once to the agent's running sessions and
                    // to the ones it started, without a restart.
                    let agent = match &permissions {
                        Some(permissions) => {
                            let agent = envs
                                .set_agent_permissions(&p.environment_id, &agent.id, permissions)
                                .map_err(failed)?;
                            self.state
                                .permissions()
                                .set_agent(&agent.id, &agent.permissions);
                            self.state
                                .agent_permissions_changed(&agent.id, &agent.permissions);
                            agent
                        }
                        None => agent,
                    };
                    let mut model_changed = false;
                    let agent = match model {
                        Some(model) if model != agent.model => {
                            model_changed = true;
                            let cleared = model.is_none();
                            let agent = envs
                                .set_agent_model(&p.environment_id, &agent.id, model)
                                .map_err(failed)?;
                            self.state
                                .project_agents()
                                .note_model_cleared(&agent.id, cleared);
                            agent
                        }
                        _ => agent,
                    };
                    let agent = match (mode, effort) {
                        (None, None) => agent,
                        (mode, effort) => envs
                            .set_agent_run_settings(&p.environment_id, &agent.id, mode, effort)
                            .map_err(failed)?,
                    };
                    // Only a changed name, role, mode or effort restarts the agent (resuming its
                    // conversation); saving the same values leaves it running untouched.
                    let changed = before.as_ref().is_none_or(|before| {
                        before.name != agent.name
                            || before.role != agent.role
                            || before.permission_mode != agent.permission_mode
                            || before.effort != agent.effort
                    });
                    // In the middle of a turn, it takes them from its next one instead.
                    let live = changed
                        && before.as_ref().is_some_and(|before| {
                            // A new mode or effort takes the restart.
                            before.permission_mode == agent.permission_mode
                                && before.effort == agent.effort
                                && crate::project_agent::update_busy_agent(
                                    &self.state,
                                    before,
                                    &agent,
                                )
                        });
                    if live {
                        crate::project_agent::retitle_environment_agents(
                            &self.state,
                            &p.environment_id,
                        );
                    }
                    let could_not_start = if changed && !live {
                        let could_not_start = crate::project_agent::restart_environment_agents(
                            &self.state,
                            &p.environment_id,
                            Some(&agent.id),
                        );
                        crate::project_agent::retitle_environment_agents(
                            &self.state,
                            &p.environment_id,
                        );
                        could_not_start
                    } else if model_changed {
                        // The session is kept: the switch applies from its next turn.
                        crate::project_agent::apply_agent_model(
                            &self.state,
                            &p.environment_id,
                            &agent.id,
                        )
                    } else {
                        Vec::new()
                    };
                    if let Some(initiative) = p.initiative {
                        // Applies from the agent's next look; nothing restarts.
                        envs.set_agent_initiative(&p.environment_id, &agent.id, initiative)
                            .map_err(failed)?;
                        // The first review after `act` is turned on is a full interval away, so
                        // the user can see what the agent suggests before it starts anything.
                        if initiative == imperium_protocol::initiative::Initiative::Act && !was_act
                        {
                            self.state
                                .initiative()
                                .postpone_review(&agent.id, imperium_api::time::unix_ms());
                        }
                        crate::initiative::announce(&self.state, &agent.id);
                    }
                    let agent = self.agent_of(&p.environment_id, &agent.id).unwrap_or(agent);
                    let reason = could_not_start
                        .into_iter()
                        .find(|(id, _)| *id == agent.id)
                        .map(|(_, reason)| reason);
                    Ok(EnvironmentAgentCreated {
                        started: self.state.project_agents().agent(&agent.id).is_some(),
                        reason,
                        agent,
                    })
                })
            }
            EnvironmentAgentDelete::NAME => {
                call::<EnvironmentAgentDelete>(params, |p: EnvironmentAgentRef| {
                    // Removing a persistent agent ends its work and forgets its initiative.
                    self.user_only_widening(false, "remove a persistent agent")?;
                    crate::project_agent::delete_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map_err(refused)?;
                    Ok(Accepted {})
                })
            }
            EnvironmentDeletePreview::NAME => {
                call::<EnvironmentDeletePreview>(params, |p: EnvironmentRef| {
                    self.user_only_widening(false, "preview deleting an environment")?;
                    Ok(self.state.delete_preview(&p.id))
                })
            }
            EnvironmentDelete::NAME => {
                call::<EnvironmentDelete>(params, |p: EnvironmentDeleteParams| {
                    // Deleting an environment takes its agents, rules and folders with it.
                    self.user_only_widening(false, "delete an environment")?;
                    let agents: Vec<String> = envs
                        .get(&p.id)
                        .map(|env| env.agents.iter().map(|agent| agent.id.clone()).collect())
                        .unwrap_or_default();
                    // Nothing is removed for an environment that cannot be deleted.
                    if envs.get(&p.id).is_some_and(|env| !env.builtin) {
                        self.state
                            .delete_owned(&p)
                            .map_err(|message| ErrorObject::new(codes::INVALID_PARAMS, message))?;
                    }
                    envs.delete(&p.id).map_err(failed)?;
                    crate::project_agent::purge_environment(&self.state, &p.id);
                    for agent_id in &agents {
                        crate::agent_store::remove(self.state.data_dir(), agent_id);
                    }
                    self.state.forget_candidates(&p.id);
                    self.state.sync_environment_agent(&p.id);
                    for agent in agents {
                        self.state.initiative().forget_agent(&agent);
                    }
                    Ok(Accepted {})
                })
            }
            EnvironmentAddFolder::NAME => {
                call::<EnvironmentAddFolder>(params, |p: EnvironmentFolderParams| {
                    // A folder widens what every session in the environment may reach: the
                    // user's own call. Anyone else asks with `environments.request_folder`,
                    // which the user's rules or answer decide.
                    self.user_only_widening(
                        false,
                        "add a folder to an environment (ask with environments.request_folder)",
                    )?;
                    // Where the gate stays open (a server), the protected folders are still
                    // refused, by the store itself.
                    let guard = self.protected_folders_guard();
                    let (env, ..) = envs
                        .add_folder_stored(
                            &p.id,
                            &p.folder,
                            guard.as_ref().map(|guard| guard as FolderGuard<'_>),
                        )
                        .map_err(failed)?;
                    // An agent waiting for a first folder can start now.
                    self.state.sync_environment_agent(&p.id);
                    Ok(envs.get(&p.id).unwrap_or(env))
                })
            }
            EnvironmentRemoveFolder::NAME => {
                call::<EnvironmentRemoveFolder>(params, |p: EnvironmentFolderParams| {
                    self.user_only_widening(false, "remove a folder from an environment")?;
                    envs.remove_folder(&p.id, &p.folder).map_err(failed)
                })
            }
            EnvironmentAgentActivity::NAME => {
                call::<EnvironmentAgentActivity>(params, |p: AgentActivityParams| {
                    // What an agent did is the user's own business, not a phone's.
                    self.user_only_widening(false, "read an agent's activity")?;
                    let known = envs
                        .get(&p.environment_id)
                        .is_some_and(|env| env.agents.iter().any(|agent| agent.id == p.agent_id));
                    if !known {
                        return Err(ErrorObject::new(codes::INVALID_PARAMS, "no such agent"));
                    }
                    let limit = p.limit.unwrap_or(1000) as usize;
                    crate::agent_store::activity(
                        self.state.data_dir(),
                        &p.agent_id,
                        p.after_ms,
                        limit,
                    )
                    .map(|entries| AgentActivityResult { entries })
                    .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))
                })
            }
            EnvironmentAgentNotes::NAME => {
                call::<EnvironmentAgentNotes>(params, |p: EnvironmentAgentRef| {
                    self.user_only_widening(false, "read an agent's notes")?;
                    self.agent_notes(&p.environment_id, &p.agent_id)
                })
            }
            EnvironmentAgentPause::NAME => {
                call::<EnvironmentAgentPause>(params, |p: EnvironmentAgentRef| {
                    // Open to every caller: it only takes rights away.
                    crate::project_agent::pause_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map(|stopped| AgentPauseResult { stopped })
                        .map_err(refused)
                })
            }
            EnvironmentAgentResume::NAME => {
                call::<EnvironmentAgentResume>(params, |p: EnvironmentAgentRef| {
                    // A phone reaches this only with the `resume` scope.
                    self.user_only_widening(true, "resume a persistent agent")?;
                    crate::project_agent::resume_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map(|()| Accepted {})
                        .map_err(refused)
                })
            }
            EnvironmentAgentRestart::NAME => {
                call::<EnvironmentAgentRestart>(params, |p: EnvironmentAgentRef| {
                    self.user_only_widening(false, "restart a persistent agent")?;
                    crate::project_agent::restart_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map(|()| Accepted {})
                        .map_err(refused)
                })
            }
            EnvironmentAgentFreshConversation::NAME => call::<EnvironmentAgentFreshConversation>(
                params,
                |p: AgentFreshConversationParams| {
                    self.user_only_widening(false, "start an agent's conversation afresh")?;
                    crate::project_agent::fresh_conversation(
                        &self.state,
                        &p.environment_id,
                        &p.agent_id,
                        p.clear_notes,
                    )
                    .map(|()| Accepted {})
                    .map_err(refused)
                },
            ),
            EnvironmentAgentRestore::NAME => {
                call::<EnvironmentAgentRestore>(params, |p: EnvironmentAgentRef| {
                    self.user_only_widening(false, "restore a persistent agent")?;
                    crate::project_agent::restore_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map(|()| Accepted {})
                        .map_err(refused)
                })
            }
            EnvironmentAgentItemContinue::NAME => {
                call::<EnvironmentAgentItemContinue>(params, |p: AgentItemParams| {
                    self.user_only_widening(false, "continue an agent's waiting work")?;
                    crate::project_agent::continue_item(
                        &self.state,
                        &p.environment_id,
                        &p.agent_id,
                        &p.item_id,
                    )
                    .map(|()| Accepted {})
                    .map_err(refused)
                })
            }
            EnvironmentAgentItemDiscard::NAME => {
                call::<EnvironmentAgentItemDiscard>(params, |p: AgentItemParams| {
                    self.user_only_widening(false, "discard an agent's waiting work")?;
                    crate::project_agent::discard_item(
                        &self.state,
                        &p.environment_id,
                        &p.agent_id,
                        &p.item_id,
                    )
                    .map(|()| Accepted {})
                    .map_err(refused)
                })
            }
            EnvironmentAgentNoteWrite::NAME => {
                call::<EnvironmentAgentNoteWrite>(params, |p: AgentNoteWriteParams| {
                    self.user_only("write an agent's notes")?;
                    self.known_agent(&p.environment_id, &p.agent_id)?;
                    crate::agent_store::notes::edit(
                        self.state.data_dir(),
                        &p.agent_id,
                        self.state.settings().initiative.notes_max_chars,
                        p.entry_id.as_deref(),
                        &p.text,
                    )
                    .map_err(refused)?;
                    self.agent_notes(&p.environment_id, &p.agent_id)
                })
            }
            EnvironmentAgentNotesClear::NAME => {
                call::<EnvironmentAgentNotesClear>(params, |p: EnvironmentAgentRef| {
                    self.user_only("clear an agent's notes")?;
                    self.known_agent(&p.environment_id, &p.agent_id)?;
                    crate::agent_store::notes::clear(self.state.data_dir(), &p.agent_id)
                        .map_err(refused)?;
                    Ok(Accepted::default())
                })
            }
            EnvironmentAgentNoteDecide::NAME => {
                call::<EnvironmentAgentNoteDecide>(params, |p: AgentNoteDecideParams| {
                    self.user_only("decide on a suggested note")?;
                    self.known_agent(&p.environment_id, &p.agent_id)?;
                    let data_dir = self.state.data_dir();
                    let max = self.state.settings().initiative.notes_max_chars;
                    let keep = |proposal: &NoteProposal, labels: u32| {
                        crate::agent_store::notes::append(
                            data_dir,
                            &p.agent_id,
                            max,
                            &proposal.text,
                            Some(proposal.source.clone()),
                            labels,
                        )
                    };
                    self.state
                        .initiative()
                        .decide_note(&p.agent_id, &p.proposal_id, p.accept.then_some(&keep as _))
                        .map_err(refused)?;
                    crate::initiative::announce(&self.state, &p.agent_id);
                    Ok(Accepted::default())
                })
            }
            other => Err(ErrorObject::new(
                codes::METHOD_NOT_FOUND,
                format!("unknown method {other:?}"),
            )),
        };
        if result.is_ok() {
            self.state.announce_environments();
        }
        result
    }
}

/// A mode or effort as `agent_update` takes it: absent leaves it, `follow` (or empty) makes the
/// agent follow the global setting.
fn run_setting<T: std::str::FromStr>(
    value: Option<&str>,
    what: &str,
) -> Result<Option<Option<String>>, EnvironmentError> {
    match value {
        None => Ok(None),
        Some("" | "follow") => Ok(Some(None)),
        Some(value) if value.parse::<T>().is_ok() => Ok(Some(Some(value.to_string()))),
        Some(value) => Err(EnvironmentError::Invalid(format!(
            "unknown {what} {value:?}"
        ))),
    }
}

/// The most bytes a first task may hold.
const MAX_FIRST_TASK: usize = 32_000;

/// `first_task` of `environments.agent_create`: the first message to the new agent.
fn first_task_of(params: Option<&Value>) -> Result<Option<String>, EnvironmentError> {
    match params.and_then(|params| params.get("first_task")) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(task)) if task.len() > MAX_FIRST_TASK => Err(EnvironmentError::Invalid(
            format!("the first task is longer than {MAX_FIRST_TASK} bytes"),
        )),
        Some(Value::String(task)) => Ok(Some(task.trim().to_string()).filter(|t| !t.is_empty())),
        Some(_) => Err(EnvironmentError::Invalid(
            "the first task must be text".to_string(),
        )),
    }
}

/// Puts the first task in the new agent's inbox, where the session that starts finds it.
fn keep_first_task(state: &DaemonState, agent_id: &str, task: &str) -> Result<(), String> {
    let store = crate::agent_store::AgentStore::open(state.data_dir(), agent_id)?;
    // `q0` is below every id a session gives its own messages.
    crate::agent_store::inbox::Inbox::open(&store)?.add_user_item("q0", task)
}

/// Adds `missing_folders` to an agent list: the environment's folders that do not exist. Left out
/// when the daemon cannot tell (another runtime than this machine).
fn with_missing_folders(state: &DaemonState, environment_id: &str, mut listed: Value) -> Value {
    let env = state.environments().get(environment_id);
    let local = |env: &imperium_protocol::methods::EnvironmentInfo| {
        matches!(
            env.runtime,
            imperium_protocol::methods::EnvironmentRuntime::Local
        )
    };
    if let Some(env) = env.filter(local) {
        let missing: Vec<&String> = env
            .folders
            .iter()
            .filter(|folder| !std::path::Path::new(folder.as_str()).is_dir())
            .collect();
        listed["missing_folders"] = serde_json::json!(missing);
    }
    listed
}

fn refused(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

impl Connection {
    fn known_agent(&self, environment_id: &str, agent_id: &str) -> Result<(), ErrorObject> {
        let known = self
            .state
            .environments()
            .get(environment_id)
            .is_some_and(|env| env.agents.iter().any(|agent| agent.id == agent_id));
        known.then_some(()).ok_or_else(|| refused("no such agent"))
    }

    fn agent_notes(&self, environment_id: &str, agent_id: &str) -> Result<AgentNotes, ErrorObject> {
        self.known_agent(environment_id, agent_id)?;
        let notes = crate::agent_store::notes::load(self.state.data_dir(), agent_id)
            .map_err(|message| ErrorObject::new(codes::INTERNAL_ERROR, message))?;
        Ok(AgentNotes {
            entries: notes.entries.into_iter().map(|entry| entry.note).collect(),
            max_bytes: self.state.settings().initiative.notes_max_chars,
        })
    }
}
