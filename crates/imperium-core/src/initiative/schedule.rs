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
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::Taken;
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
    let waiting = gate(daemon, env, agent, Trigger::Schedule).err();
    let next = data.last_review_at.map(|at| {
        at.saturating_add(backed_off(
            review_interval(daemon),
            daemon.initiative().timeouts(&agent.id),
        ))
    });
    InitiativeState {
        keep_awake: Some(settings.initiative.keep_awake),
        keep_awake_unavailable: daemon.keep_awake().unavailable(),
        environment_id: env.id.clone(),
        agent_id: agent.id.clone(),
        mode: agent.initiative,
        reviewing: book.is_reviewing(&agent.id),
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
    let notice = crate::agent_store::notices::add(
        daemon.data_dir(),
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
        unix_ms(),
    );
    daemon.announce(INITIATIVE_NOTICE, notice);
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
            // Not awaited: a review that hangs holds its slot, not the timetable.
            start_due(&daemon);
        }
    });
}

/// One look at every agent, waiting for the reviews it starts. Returns the agents reviewed, by
/// agent id.
pub(crate) async fn tick(daemon: &Arc<DaemonState>) -> Vec<String> {
    let mut reviewed = Vec::new();
    for started in start_due(daemon) {
        reviewed.extend(started.await.unwrap_or_default());
    }
    reviewed
}

/// How long ago `agent_id` became due: the more, the sooner it goes. `None` when nothing is due;
/// an agent never reviewed is the most overdue.
fn overdue(daemon: &DaemonState, agent_id: &str, now: u64) -> Option<u64> {
    let tasks = due(daemon, agent_id, now);
    if !tasks.review && !tasks.digest {
        return None;
    }
    let book = daemon.initiative().snapshot(agent_id);
    let (last, every) = if tasks.review {
        let every = backed_off(review_interval(daemon), book.timeouts);
        (book.last_review_at, every)
    } else {
        let every = digest_interval(daemon).unwrap_or_default();
        (book.last_digest_at, every)
    };
    Some(overdue_by(last, every, now))
}

fn overdue_by(last: Option<u64>, every: u64, now: u64) -> u64 {
    last.map_or(u64::MAX, |at| now.saturating_sub(at.saturating_add(every)))
}

/// The longest waiting first; ties by agent id.
fn by_overdue(mut waiting: Vec<(u64, String)>) -> Vec<String> {
    waiting.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    waiting.into_iter().map(|(_, id)| id).collect()
}

/// The local model the agent's review would run on, when it is a local one.
fn local_model(daemon: &DaemonState, agent_id: &str) -> Option<String> {
    let spec = daemon.project_agents().agent(agent_id)?.model()?;
    let model = daemon.resolve_model(Some(&spec)).ok()?;
    model.local.then_some(model.model)
}

/// Starts reviews of the most overdue agents, as many side by side as
/// `initiative.max_parallel_reviews` leaves slots for. Each task goes on to the next waiting
/// agent when its review ends, and returns the agents it reviewed.
fn start_due(daemon: &Arc<DaemonState>) -> Vec<tokio::task::JoinHandle<Vec<String>>> {
    let now = unix_ms();
    crate::project_agent::purge_deleted_agents(daemon, now);
    let waiting: Vec<(u64, String)> = daemon
        .environments()
        .list()
        .iter()
        .flat_map(|env| &env.agents)
        .filter(|agent| agent.initiative != Initiative::Off)
        .filter_map(|agent| Some((overdue(daemon, &agent.id, now)?, agent.id.clone())))
        .collect();
    let waiting = by_overdue(waiting);
    let limit = review_slots(daemon);
    let free = limit.saturating_sub(daemon.initiative().slots_taken());
    let count = free.min(waiting.len());
    let waiting = Arc::new(Mutex::new(waiting));
    (0..count)
        .map(|_| {
            let daemon = Arc::clone(daemon);
            let waiting = Arc::clone(&waiting);
            tokio::spawn(async move {
                let mut reviewed = Vec::new();
                while let Some(slot) = claim(&daemon, &waiting) {
                    match run_review(&daemon, &slot.agent_id, Trigger::Schedule).await {
                        Ok(_) => reviewed.push(slot.agent_id.clone()),
                        Err(reason) => {
                            tracing::debug!(agent = %slot.agent_id, %reason, "no initiative review now");
                        }
                    }
                }
                reviewed
            })
        })
        .collect()
}

fn review_slots(daemon: &DaemonState) -> usize {
    daemon.settings().initiative.max_parallel_reviews.max(1) as usize
}

/// A review's slot, given back when dropped.
struct Slot {
    daemon: Arc<DaemonState>,
    agent_id: String,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.daemon.initiative().free_slot(&self.agent_id);
    }
}

/// Takes the first waiting agent that can be reviewed now. One whose local model would have to
/// wait for another (the gate runs one local model at a time) stays in the list and takes no
/// slot.
fn claim(daemon: &Arc<DaemonState>, waiting: &Mutex<Vec<String>>) -> Option<Slot> {
    let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
    let mut index = 0;
    while index < waiting.len() {
        let agent_id = waiting[index].clone();
        let model = local_model(daemon, &agent_id);
        let gate = &daemon.load_monitor().unattended;
        if model.as_deref().is_some_and(|model| gate.would_wait(model)) {
            index += 1;
            continue;
        }
        match daemon
            .initiative()
            .take_slot(&agent_id, model, review_slots(daemon))
        {
            Taken::Yes => {
                waiting.remove(index);
                return Some(Slot {
                    daemon: Arc::clone(daemon),
                    agent_id,
                });
            }
            // In flight already: not twice.
            Taken::InFlight => {
                waiting.remove(index);
            }
            Taken::OtherModel => index += 1,
            Taken::Full => return None,
        }
    }
    None
}

#[cfg(test)]
mod order_tests {
    use super::*;

    #[test]
    fn the_longest_waiting_agent_goes_first_and_one_never_reviewed_before_all() {
        let now = 10_000;
        let waiting = [
            ("b", Some(1_000)),
            ("c", Some(100)),
            ("a", Some(1_000)),
            ("d", None),
        ]
        .map(|(id, last)| (overdue_by(last, 500, now), id.to_string()));
        assert_eq!(by_overdue(waiting.to_vec()), ["d", "c", "a", "b"]);
    }
}
