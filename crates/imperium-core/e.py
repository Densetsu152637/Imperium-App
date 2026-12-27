import io
def sub(f,old,new,count=1):
    s=open(f,encoding='utf-8',newline='').read()
    nl='\r\n' if '\r\n' in s else '\n'
    old=old.replace('\n',nl); new=new.replace('\n',nl)
    assert s.count(old)>=1,(f,old)
    s=s.replace(old,new,count)
    open(f,'w',encoding='utf-8',newline='').write(s)

sub('agent_store/mod.rs','/// Deletes the agent\'s folder with the agent.\n','''const PAUSED_FILE: &str = "paused";
const DELETED_FILE: &str = "deleted.json";

/// Whether the agent is paused. A store that cannot be looked into counts as paused.
pub(crate) fn is_paused(data_dir: &Path, agent_id: &str) -> bool {
    folder(data_dir, agent_id)
        .is_some_and(|dir| dir.join(PAUSED_FILE).try_exists().unwrap_or(true))
}

/// Keeps the pause across daemon restarts, or lifts it.
pub(crate) fn set_paused(data_dir: &Path, agent_id: &str, paused: bool) -> Result<(), String> {
    let dir = AgentStore::open(data_dir, agent_id)?.dir;
    let marker = dir.join(PAUSED_FILE);
    let done = if paused {
        std::fs::write(marker, [])
    } else {
        match std::fs::remove_file(marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    };
    done.map_err(|error| format!("the agent's pause cannot be kept: {error}"))
}

/// What is kept of a deleted agent until it is purged.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Tombstone {
    pub(crate) environment_id: String,
    pub(crate) agent: imperium_protocol::agents::EnvironmentAgent,
    pub(crate) deleted_at: u64,
}

pub(crate) fn write_tombstone(data_dir: &Path, tombstone: &Tombstone) -> Result<(), String> {
    let dir = AgentStore::open(data_dir, &tombstone.agent.id)?.dir;
    let bytes = serde_json::to_vec(tombstone).map_err(|error| error.to_string())?;
    std::fs::write(dir.join(DELETED_FILE), bytes)
        .map_err(|error| format!("the deleted agent cannot be kept: {error}"))
}

pub(crate) fn tombstone(data_dir: &Path, agent_id: &str) -> Option<Tombstone> {
    let dir = folder(data_dir, agent_id)?;
    serde_json::from_slice(&std::fs::read(dir.join(DELETED_FILE)).ok()?).ok()
}

pub(crate) fn drop_tombstone(data_dir: &Path, agent_id: &str) {
    if let Some(dir) = folder(data_dir, agent_id)
        && let Err(error) = std::fs::remove_file(dir.join(DELETED_FILE))
    {
        tracing::warn!(%error, "could not drop a restored agent's deletion record");
    }
}

/// Every deleted agent still kept, oldest deletion first.
pub(crate) fn tombstones(data_dir: &Path) -> Vec<Tombstone> {
    let mut found: Vec<Tombstone> = std::fs::read_dir(data_dir.join(crate::state::protect::AGENTS_DIR))
        .into_iter()
        .flatten()
        .filter_map(|entry| tombstone(data_dir, entry.ok()?.file_name().to_str()?))
        .collect();
    found.sort_by_key(|tombstone| tombstone.deleted_at);
    found
}

/// Deletes the agent's folder with the agent.
''')

sub('agent_store/status.rs','pub(crate) fn session_started(','''/// Forgets where the agent stood, for a conversation that starts afresh.
pub(crate) fn forget(daemon: &DaemonState, agent_id: &str) {
    daemon.project_agents().statuses().lock().remove(agent_id);
    if let Ok(store) = AgentStore::open(daemon.data_dir(), agent_id) {
        store.save(super::Saved::default());
    }
}

pub(crate) fn session_started(''')

sub('environments.rs','    /// Removes an agent and returns it (its session id says what to archive).\n','''    /// Puts a deleted agent back with its id and settings. Its name must still be free.
    pub fn restore_agent(
        &self,
        id: &str,
        mut restored: EnvironmentAgent,
    ) -> Result<EnvironmentInfo, EnvironmentError> {
        restored.status = None;
        restored.start_error = None;
        restored.deleted_at = None;
        self.change_one(id, |env| {
            if let Some(taken) = env.agents.iter().find(|agent| {
                agent.id == restored.id || folded(&agent.name) == folded(&restored.name)
            }) {
                return Err(EnvironmentError::Invalid(format!(
                    "{} already has an agent named {:?}; rename it before restoring",
                    env.name, taken.name
                )));
            }
            env.agents.push(restored);
            Ok(())
        })
    }

    /// Removes an agent and returns it (its session id says what to archive).
''')

sub('state/sessions.rs','    /// Stops tracking a session; once its other handles are gone it ends after its current\n','''    /// The persistent agent that started the session, if one did.
    pub(crate) fn started_by_agent(&self, id: &str) -> Option<String> {
        self.placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .and_then(|placement| placement.started_by.as_ref())
            .map(|started| started.agent_id.clone())
    }

    /// Stops tracking a session; once its other handles are gone it ends after its current
''')

f='project_agent.rs'
sub(f,'mod model;\n','mod control;\nmod model;\n')
sub(f,'use imperium_api::time::unix_ms;\n','use imperium_api::time::unix_ms;\npub(crate) use control::*;\n')
sub(f,'''                let initiative = crate::initiative::initiative_turn(&daemon, agent);
                let reason''','''                if crate::agent_store::is_paused(daemon.data_dir(), agent) {
                    return Err("the agent is paused; nothing starts until it is resumed".into());
                }
                let initiative = crate::initiative::initiative_turn(&daemon, agent);
                let reason''')
sub(f,'''        } else if let Err(stop) = crate::budgets::check(&daemon, &id, false) {
            Err(stop.message)
        } else if session.send(brief).is_ok() {''','''        } else if session.is_stopped() && daemon.started_by_agent(&id).is_some() {
            // Its agent was paused (or it was stopped) before it began: it does not start.
            daemon.set_deferred_brief(&id, None);
            Err("it was stopped before it began".to_string())
        } else if let Err(stop) = crate::budgets::check(&daemon, &id, false) {
            Err(stop.message)
        } else if session.send(brief).is_ok() {''')

sub('initiative/run.rs','''    let session = gate(daemon, &env, &agent, trigger)?;
    if''','''    if crate::agent_store::is_paused(daemon.data_dir(), &agent.id) {
        return Err("the agent is paused".to_string());
    }
    let session = gate(daemon, &env, &agent, trigger)?;
    if''')
sub('initiative/schedule.rs','''    let mut reviewed = Vec::new();
    for env''','''    let mut reviewed = Vec::new();
    crate::project_agent::purge_deleted_agents(daemon, now);
    for env''')

sub('scheduler.rs','''                    format!("delivered to {delivered} agent(s) of {}", env.name),''','''                    crate::project_agent::delivery_note(daemon, env, action.to_agent.as_deref(), delivered),''')

sub('rpc/sessions.rs','''                "resume" => {
                    session.resume_work();''','''                "resume" => {
                    if crate::project_agent::held_by_pause(&self.state, session.id()) {
                        return Err(ErrorObject::new(
                            codes::INVALID_PARAMS,
                            "its agent is paused; resume the agent (environments.agent_resume)",
                        ));
                    }
                    session.resume_work();''')

f='rpc/environments.rs'
s=open(f,encoding='utf-8',newline='').read()
nl='\r\n' if '\r\n' in s else '\n'
a=s.index('            EnvironmentAgentPause::NAME =>')
b=s.index('            EnvironmentAgentItemContinue::NAME =>')
arms='''            EnvironmentAgentPause::NAME => {
                call::<EnvironmentAgentPause>(params, |p: EnvironmentAgentRef| {
                    // Open to every caller: it only takes rights away.
                    crate::project_agent::pause_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map(|stopped| AgentPauseResult { stopped })
                        .map_err(refused)
                })
            }
            EnvironmentAgentResume::NAME => {
                call::<EnvironmentAgentResume>(params, |p: EnvironmentAgentRef| {
                    self.user_only_widening(false, "resume a persistent agent")?;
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
'''.replace('\n',nl)
s=s[:a]+arms+s[b:]
open(f,'w',encoding='utf-8',newline='').write(s)
sub(f,'''                    envs.remove_agent(&p.environment_id, &p.agent_id)
                        .map_err(failed)?;
                    self.state.sync_environment_agent(&p.environment_id);
                    self.state.initiative().forget_agent(&p.agent_id);
                    crate::agent_store::remove(self.state.data_dir(), &p.agent_id);
''','''                    crate::project_agent::delete_agent(&self.state, &p.environment_id, &p.agent_id)
                        .map_err(refused)?;
''')
sub(f,'''                    envs.delete(&p.id).map_err(failed)?;
''','''                    envs.delete(&p.id).map_err(failed)?;
                    crate::project_agent::purge_environment(&self.state, &p.id);
''')
sub(f,'''                    crate::agent_store::status::fill(&self.state, &mut agents);
                    Ok(EnvironmentAgentListResult''','''                    crate::agent_store::status::fill(&self.state, &mut agents);
                    if p.include_deleted {
                        agents.extend(crate::project_agent::deleted_agents(
                            &self.state,
                            &p.environment_id,
                        ));
                    }
                    Ok(EnvironmentAgentListResult''')
s=open(f,encoding='utf-8',newline='').read().rstrip()
s+=nl+nl+'''fn refused(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}
'''.replace('\n',nl)
open(f,'w',encoding='utf-8',newline='').write(s)
sub('rpc.rs','    AgentActivityParams, AgentActivityResult, AgentFreshConversationParams, AgentItemParams,','    AgentActivityParams, AgentActivityResult, AgentFreshConversationParams, AgentItemParams,\n    AgentPauseResult,')
