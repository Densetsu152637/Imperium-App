//! Pause, resume, restart, fresh conversation, delete and restore of a persistent agent.

use std::sync::{Arc, PoisonError};

use imperium_api::time::unix_ms;
use imperium_engine::Session;
use imperium_protocol::agents::{AgentActivityEntry, AgentActivityKind, EnvironmentAgent};
use imperium_protocol::methods::EnvironmentInfo;
use imperium_protocol::session::{ROOT_AGENT, StopCause};

use crate::DaemonState;
use crate::agent_store::inbox::{Item, Limit, Origin};
use crate::agent_store::{self, AgentStore, Tombstone};

/// How long a deleted agent can be restored.
pub(crate) const RESTORABLE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

fn definition(
    daemon: &DaemonState,
    environment_id: &str,
    agent_id: &str,
) -> Result<EnvironmentAgent, String> {
    daemon
        .environments()
        .get(environment_id)
        .and_then(|env| env.agents.into_iter().find(|agent| agent.id == agent_id))
        .ok_or_else(|| "no such agent".to_string())
}

/// Cancels the session's running turn without waiting for it to end.
fn cancel_turn(session: &Arc<Session>) {
    let session = Arc::clone(session);
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move {
            let _ = session.cancel_turn(StopCause::User).await;
        });
    }
}

/// Stops the agent's session, its subagents, the sessions it started and their background
/// commands. A stopped session holds its queued messages and makes no model or tool call, also
/// after a restart. Returns what was stopped, one line each.
fn stop_everything(daemon: &Arc<DaemonState>, agent_id: &str) -> Vec<String> {
    let own = daemon.project_agents().agent(agent_id);
    let started = daemon
        .sessions()
        .into_iter()
        .filter(|session| daemon.started_by_agent(session.id()).as_deref() == Some(agent_id));
    let mut stopped = Vec::new();
    for session in own.into_iter().chain(started) {
        // Stopped before anything is cancelled, so that nothing begins in between.
        session.stop();
        for sub in session.agents() {
            if sub.agent_id != ROOT_AGENT && session.cancel_agent(&sub.agent_id).is_ok() {
                stopped.push(format!(
                    "subagent {} of session {}",
                    sub.agent_id,
                    session.id()
                ));
            }
        }
        cancel_turn(&session);
        stopped.push(format!(
            "session {}: its turn and background commands",
            session.id()
        ));
    }
    stopped
}

pub(crate) fn pause_agent(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
) -> Result<Vec<String>, String> {
    definition(daemon, environment_id, agent_id)?;
    agent_store::set_paused(daemon.data_dir(), agent_id, true)?;
    Ok(stop_everything(daemon, agent_id))
}

/// Pauses an agent for a reason of the daemon's own, such as a used-up budget.
pub(crate) fn pause_agent_for(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
    reason: &str,
) -> Result<(), String> {
    definition(daemon, environment_id, agent_id)?;
    agent_store::set_paused_for(daemon.data_dir(), agent_id, reason)?;
    stop_everything(daemon, agent_id);
    Ok(())
}

/// Lifts the pause: the held messages run in order. Stopped sessions stay stopped.
pub(crate) fn resume_agent(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
) -> Result<(), String> {
    definition(daemon, environment_id, agent_id)?;
    agent_store::set_paused(daemon.data_dir(), agent_id, false)?;
    match daemon.project_agents().agent(agent_id) {
        Some(session) => session.resume_work(),
        None => daemon.sync_environment_agent(environment_id),
    }
    Ok(())
}

const INTERRUPTED: &str = "Go on with this work, which restarts interrupted. What was already \
     done is in this conversation: check before repeating a call.";

/// As whom a waiting item's work is sent again.
#[derive(Debug, PartialEq)]
enum Again {
    /// As the sender it had, which carries the turn's limit (a schedule's asks before
    /// anything but a read).
    From(String),
    User,
    Report,
}

fn again_as(item: &Item) -> Again {
    match &item.message.sender {
        Some(sender) => Again::From(sender.clone()),
        None if item.limit == Some(Limit::Nothing) && item.origin == Origin::User => Again::User,
        None => Again::Report,
    }
}

/// Sends a waiting item's work to the agent again, under the limit it had.
pub(crate) fn continue_item(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
    item_id: &str,
) -> Result<(), String> {
    definition(daemon, environment_id, agent_id)?;
    let agents = daemon.project_agents();
    let (Some(session), Some(inbox)) = (agents.agent(agent_id), agents.inbox(agent_id)) else {
        return Err("the agent is not running".to_string());
    };
    let item = inbox
        .with(|inbox| inbox.waiting())
        .into_iter()
        .find(|waiting| waiting.item.message.id == item_id)
        .ok_or("no work with this id is waiting for you")?
        .item;
    let text = format!("{INTERRUPTED}\n\n{}", item.message.text);
    // Work the daemon wrote stays marked as its own when it is taken up again.
    let daemons = imperium_engine::is_daemon_turn(&item.message.id);
    let reserved = session.reserve_message_id();
    let again = again_as(&item);
    let id = if matches!(again, Again::User) && !daemons {
        reserved
    } else {
        imperium_engine::daemon_turn_id(&reserved)
    };
    match again {
        Again::From(sender) => {
            daemon.approvals().mark_unattended(session.id(), &id);
            session
                .send_from(id, text, sender)
                .map_err(|error| error.to_string())?;
        }
        Again::User => session
            .send_as(id, text)
            .map_err(|error| error.to_string())?,
        Again::Report => {
            daemon.initiative().register_report(agent_id, &id);
            session
                .send_unattended_as(id, text)
                .map_err(|error| error.to_string())?;
        }
    }
    inbox.with(|inbox| inbox.take_waiting(item_id))?;
    agent_store::status::publish(daemon, agent_id);
    Ok(())
}

/// Drops a waiting item and records that it was.
pub(crate) fn discard_item(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
    item_id: &str,
) -> Result<(), String> {
    definition(daemon, environment_id, agent_id)?;
    let inbox = daemon
        .project_agents()
        .inbox(agent_id)
        .ok_or("the agent is not running")?;
    let waiting = inbox.with(|inbox| inbox.take_waiting(item_id))?;
    AgentStore::open(daemon.data_dir(), agent_id)?.append(&AgentActivityEntry {
        at_ms: unix_ms(),
        kind: AgentActivityKind::ItemDiscarded,
        text: waiting.item.message.text.chars().take(500).collect(),
        session_id: None,
        tokens: None,
    });
    agent_store::status::publish(daemon, agent_id);
    Ok(())
}

/// Starts the agent's session again on the same conversation and settings.
pub(crate) fn restart_agent(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
) -> Result<(), String> {
    definition(daemon, environment_id, agent_id)?;
    if let Some(session) = daemon.project_agents().agent(agent_id) {
        cancel_turn(&session);
    }
    super::restart_environment_agents(daemon, environment_id, Some(agent_id))
        .into_iter()
        .find(|(id, _)| id == agent_id)
        .map_or(Ok(()), |(_, reason)| Err(reason))
}

/// Archives the agent's conversation, linked from its activity, and starts an empty one. The
/// agent keeps everything else; its notes go only when asked.
pub(crate) fn fresh_conversation(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
    clear_notes: bool,
) -> Result<(), String> {
    {
        let lock = daemon.project_agents().sync_lock(environment_id);
        let _sync = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let agent = definition(daemon, environment_id, agent_id)?;
        if clear_notes {
            agent_store::notes::clear(daemon.data_dir(), agent_id)?;
        }
        let running = daemon.project_agents().forget_agent(agent_id);
        let old = running
            .as_ref()
            .map(|session| session.id().to_string())
            .or(agent.session_id);
        daemon
            .environments()
            .set_agent_session(environment_id, agent_id, None)
            .map_err(|error| error.to_string())?;
        if let Some(old) = old {
            if let Err(error) = daemon.archive_retired_agent(&old) {
                tracing::warn!(agent = %agent_id, %error, "could not archive the old conversation");
                daemon.forget_session(&old);
            }
            if let Ok(store) = AgentStore::open(daemon.data_dir(), agent_id) {
                store.append(&AgentActivityEntry {
                    at_ms: unix_ms(),
                    kind: AgentActivityKind::ConversationArchived,
                    text: "Started a fresh conversation".to_string(),
                    session_id: Some(old),
                    tokens: None,
                });
            }
        }
        agent_store::status::forget(daemon, agent_id);
    }
    daemon.sync_environment_agent(environment_id);
    Ok(())
}

/// Stops the agent as a pause does and keeps it, with its settings, initiative book and store,
/// for [`RESTORABLE_MS`].
pub(crate) fn delete_agent(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
) -> Result<(), String> {
    let agent = definition(daemon, environment_id, agent_id)?;
    agent_store::set_paused(daemon.data_dir(), agent_id, true)?;
    stop_everything(daemon, agent_id);
    agent_store::write_tombstone(
        daemon.data_dir(),
        &Tombstone {
            environment_id: environment_id.to_string(),
            agent,
            deleted_at: unix_ms(),
        },
    )?;
    daemon
        .environments()
        .remove_agent(environment_id, agent_id)
        .map_err(|error| error.to_string())?;
    daemon.sync_environment_agent(environment_id);
    purge_deleted_agents(daemon, unix_ms());
    Ok(())
}

/// Brings a deleted agent back, paused.
pub(crate) fn restore_agent(
    daemon: &Arc<DaemonState>,
    environment_id: &str,
    agent_id: &str,
) -> Result<(), String> {
    purge_deleted_agents(daemon, unix_ms());
    let kept = agent_store::tombstone(daemon.data_dir(), agent_id)
        .filter(|kept| kept.environment_id == environment_id)
        .ok_or("no deleted agent with this id can be restored")?;
    agent_store::set_paused(daemon.data_dir(), agent_id, true)?;
    daemon
        .environments()
        .restore_agent(environment_id, kept.agent)
        .map_err(|error| error.to_string())?;
    agent_store::drop_tombstone(daemon.data_dir(), agent_id);
    daemon.sync_environment_agent(environment_id);
    Ok(())
}

/// The environment's deleted agents that can still be restored.
pub(crate) fn deleted_agents(daemon: &DaemonState, environment_id: &str) -> Vec<EnvironmentAgent> {
    agent_store::tombstones(daemon.data_dir())
        .into_iter()
        .filter(|kept| kept.environment_id == environment_id)
        .filter(|kept| unix_ms().saturating_sub(kept.deleted_at) < RESTORABLE_MS)
        .map(|kept| EnvironmentAgent {
            status: None,
            deleted_at: Some(kept.deleted_at),
            ..kept.agent
        })
        .collect()
}

fn purge(daemon: &DaemonState, gone: impl Fn(&Tombstone) -> bool) {
    for kept in agent_store::tombstones(daemon.data_dir()) {
        if gone(&kept)
            && daemon
                .environments()
                .find_agent_anywhere(&kept.agent.id)
                .is_none()
        {
            daemon.initiative().forget_agent(&kept.agent.id);
            agent_store::remove(daemon.data_dir(), &kept.agent.id);
        }
    }
}

/// Removes for good the agents deleted longer ago than [`RESTORABLE_MS`].
pub(crate) fn purge_deleted_agents(daemon: &DaemonState, now: u64) {
    purge(daemon, |kept| {
        now.saturating_sub(kept.deleted_at) >= RESTORABLE_MS
    });
}

/// Removes the deleted agents of a deleted environment: there is nothing to restore them into.
pub(crate) fn purge_environment(daemon: &DaemonState, environment_id: &str) {
    purge(daemon, |kept| kept.environment_id == environment_id);
}

/// Whether the session belongs to a paused agent: its own, or one it started.
pub(crate) fn held_by_pause(daemon: &DaemonState, session_id: &str) -> bool {
    let own = daemon
        .project_agents()
        .environment_agents()
        .into_iter()
        .find(|(_, _, session)| session == session_id)
        .map(|(_, agent, _)| agent);
    own.or_else(|| daemon.started_by_agent(session_id))
        .is_some_and(|agent| agent_store::is_paused(daemon.data_dir(), &agent))
}

/// What a schedule says about a message it delivered.
pub(crate) fn delivery_note(
    daemon: &DaemonState,
    env: &EnvironmentInfo,
    to_agent: Option<&str>,
    delivered: usize,
) -> String {
    let held = env
        .agents
        .iter()
        .filter(|agent| {
            to_agent.is_none_or(|name| {
                agent.id == name || agent.name.trim().to_lowercase() == name.trim().to_lowercase()
            })
        })
        .filter(|agent| agent_store::is_paused(daemon.data_dir(), &agent.id))
        .count();
    let note = format!("delivered to {delivered} agent(s) of {}", env.name);
    if held == 0 {
        note
    } else {
        format!("{note}; held by {held} paused agent(s) until resumed")
    }
}

#[cfg(test)]
mod again_tests {
    use super::*;

    #[test]
    fn work_that_had_a_sender_goes_on_as_that_sender() {
        let mut item: Item = serde_json::from_value(serde_json::json!({
            "message": {"id": "q1", "text": "go", "steer": false, "sender": "agent-schedule:t1"},
            "origin": serde_json::to_value(Origin::User).unwrap(),
            "limit": serde_json::to_value(Some(Limit::Nothing)).unwrap(),
        }))
        .unwrap();
        assert_eq!(again_as(&item), Again::From("agent-schedule:t1".into()));
        item.message.sender = None;
        assert_eq!(again_as(&item), Again::User);
    }
}
