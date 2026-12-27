//! When a review is due and may run: the timetable, the gates, the panel's view of an agent and the
//! poll loop.

use crate::DaemonState;
use imperium_api::Load;
use imperium_api::time::unix_ms;
use imperium_protocol::agents::EnvironmentAgent;
use imperium_protocol::initiative::{
    INITIATIVE_CHANGED, INITIATIVE_NOTICE, Initiative, InitiativeNotice, InitiativeState,
    NoticeKind, SuggestionStatus, WorkSuggestion,
};
use imperium_protocol::methods::EnvironmentInfo;
use imperium_protocol::session::SessionStatus;
use std::sync::Arc;
use std::time::Duration;

use super::limits::backed_off;
use super::prompt;
use super::run::run_review;

/// Why a review runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// The daemon's own timetable: waits for a quiet machine and an idle environment.
    Schedule,
    /// A person asked for it: does not wait.
    User,
}

fn review_interval(daemon: &DaemonState) -> u64 {
    daemon
        .settings()
        .initiative
        .review_every_min
        .max(1)
        .saturating_mul(60_000)
}

fn digest_interval(daemon: &DaemonState) -> Option<u64> {
    match daemon.settings().initiative.digest_every_hours {
        0 => None,
        hours => Some(hours.saturating_mul(3_600_000)),
    }
}

/// What is due for an agent now, by its own timetable (not whether it may run).
pub(super) fn due(daemon: &DaemonState, agent_id: &str, now: u64) -> prompt::Tasks {
    let book = daemon.initiative().snapshot(agent_id);
    let review = book.last_review_at.is_none_or(|at| {
        now.saturating_sub(at) >= backed_off(review_interval(daemon), book.timeouts)
    });
    let digest = digest_interval(daemon).is_some_and(|every| {
        book.last_digest_at
            .is_none_or(|at| now.saturating_sub(at) >= every)
    });
    prompt::Tasks { review, digest }
}

/// Why a review cannot run now, or the agent's session that will do it.
pub(super) fn gate(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    trigger: Trigger,
) -> Result<Arc<imperium_engine::Session>, String> {
    if agent.initiative == Initiative::Off {
        return Err("initiative is off for this agent".into());
    }
    let session = daemon
        .project_agents()
        .agent(&agent.id)
        .ok_or_else(|| "the agent is not running".to_string())?;
    if daemon.initiative().is_reviewing(&agent.id) {
        return Err("a review is running".into());
    }
    if session.status().0 != SessionStatus::Idle {
        return Err("the agent is busy".into());
    }
    if trigger == Trigger::Schedule {
        if daemon.load_view().level() != Load::Quiet {
            return Err("the machine is busy".into());
        }
        if user_active(daemon, &env.id) {
            return Err("you are working in this environment".into());
        }
    }
    Ok(session)
}

/// Whether the user is active in the environment now, or was lately: one of their sessions has
/// a turn running, waits on them, or wrote its journal, or they talked to any of the
/// environment's persistent agents.
pub(crate) fn user_active(daemon: &DaemonState, environment_id: &str) -> bool {
    let idle = Duration::from_secs(daemon.settings().initiative.idle_min.saturating_mul(60));
    daemon.environment_user_active(environment_id, idle)
}

/// The mode a review runs in: `act` only while the agent's limits leave room to start a
/// session.
pub(super) fn effective_mode(daemon: &DaemonState, agent: &EnvironmentAgent) -> Initiative {
    let settings = daemon.settings();
    let book = daemon.initiative();
    if agent.initiative == Initiative::Act
        && book.started_today(&agent.id) < settings.initiative.max_sessions_per_day
        && book.running(&agent.id) < settings.initiative.max_concurrent
    {
        Initiative::Act
    } else {
        Initiative::Suggest
    }
}

/// An agent's initiative as its panel shows it.
pub(crate) fn state(
    daemon: &Arc<DaemonState>,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
) -> InitiativeState {
    let settings = daemon.settings();
    let book = daemon.initiative();
    let data = book.snapshot(&agent.id);
    let mut suggestions: Vec<WorkSuggestion> = data.suggestions.clone();
    // Open first, then the latest handled; newest first within each.
    suggestions.sort_by(|a, b| {
        (a.status != SuggestionStatus::Open)
            .cmp(&(b.status != SuggestionStatus::Open))
            .then(b.created_at.cmp(&a.created_at))
    });
    // A review whose agent was stopped has not ended; it is paused until the agent is resumed.
    let paused = book.is_reviewing(&agent.id)
        && daemon
            .project_agents()
            .agent(&agent.id)
            .is_some_and(|session| session.is_stopped());
    let waiting = if paused {
        Some("paused: the review was stopped; resume the agent to let its turn end".to_string())
    } else {
        gate(daemon, env, agent, Trigger::Schedule).err()
    };
    let next = data.last_review_at.map(|at| {
        at.saturating_add(backed_off(
            review_interval(daemon),
            daemon.initiative().timeouts(&agent.id),
        ))
    });
    InitiativeState {
        environment_id: env.id.clone(),
        agent_id: agent.id.clone(),
        mode: agent.initiative,
        reviewing: book.is_reviewing(&agent.id) && !paused,
        waiting: waiting.filter(|reason| reason != "a review is running"),
        last_review_at: data.last_review_at,
        next_review_at: next,
        last_error: data.last_error,
        suggestions,
        digest: data.digest,
        started_today: book.started_today(&agent.id),
        max_per_day: settings.initiative.max_sessions_per_day,
        running: book.running(&agent.id),
        max_concurrent: settings.initiative.max_concurrent,
        note_proposals: book.note_proposals(&agent.id),
    }
}

/// Tells every client where an agent's initiative stands.
pub(crate) fn announce(daemon: &Arc<DaemonState>, agent_id: &str) {
    if let Some((env, agent)) = daemon.environments().find_agent_anywhere(agent_id) {
        daemon.announce(INITIATIVE_CHANGED, state(daemon, &env, &agent));
    }
}

/// Tells every client what an agent's review left, to show as a notice.
pub(crate) fn notice(
    daemon: &DaemonState,
    env: &EnvironmentInfo,
    agent: &EnvironmentAgent,
    kind: NoticeKind,
    title: String,
    body: String,
    session_id: Option<String>,
) {
    daemon.announce(
        INITIATIVE_NOTICE,
        InitiativeNotice {
            environment_id: env.id.clone(),
            environment_name: env.name.clone(),
            agent_id: agent.id.clone(),
            agent_name: agent.name.clone(),
            kind,
            title,
            body,
            session_id,
            id: Default::default(),
            count: Default::default(),
            created_at: Default::default(),
            read: Default::default(),
            actions: Default::default(),
        },
    );
}

/// Starts looking for due reviews: every `initiative.poll_s` the daemon checks each persistent
/// agent that has initiative. Between looks it does nothing.
pub(crate) fn start(daemon: &Arc<DaemonState>) {
    let weak = Arc::downgrade(daemon);
    tokio::spawn(async move {
        loop {
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            let poll = daemon.settings().initiative.poll_s.max(1);
            drop(daemon);
            tokio::time::sleep(Duration::from_secs(poll)).await;
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            tick(&daemon).await;
        }
    });
}

/// One look at every agent: reviews those that have initiative, are due and may run now.
/// Returns the agents reviewed, by agent id.
pub(crate) async fn tick(daemon: &Arc<DaemonState>) -> Vec<String> {
    let now = unix_ms();
    let mut reviewed = Vec::new();
    crate::project_agent::purge_deleted_agents(daemon, now);
    for env in daemon.environments().list() {
        for agent in &env.agents {
            if agent.initiative == Initiative::Off {
                continue;
            }
            let tasks = due(daemon, &agent.id, now);
            if !tasks.review && !tasks.digest {
                continue;
            }
            match run_review(daemon, &agent.id, Trigger::Schedule).await {
                Ok(_) => reviewed.push(agent.id.clone()),
                Err(reason) => {
                    tracing::debug!(environment = %env.name, agent = %agent.name, %reason, "no initiative review now");
                }
            }
        }
    }
    reviewed
}
