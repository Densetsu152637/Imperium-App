//! A persistent agent's status, derived from the events of its session, and the activity it
//! leaves behind.

use super::{AgentStore, Saved};
use crate::DaemonState;
use imperium_api::time::unix_ms;
use imperium_protocol::agents::{
    AGENT_STATUS_CHANGED, AgentActivityEntry, AgentActivityKind, AgentStatusChanged,
    EnvironmentAgent, PersistentAgentState, PersistentAgentStatus, WaitingWorkItem,
};
use imperium_protocol::initiative::NoticeKind;
use imperium_protocol::session::{
    AgentEvent, ROOT_AGENT, SessionEvent, StepStatus, TurnFailReason,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// How many summaries fail in a row before the status warns.
const SUMMARY_WARNING: u32 = 3;
/// How the engine's notice of a failed summary begins (`agent/compaction.rs`).
const SUMMARY_FAILED: &str = "the conversation could not be compacted: ";
/// How the engine's notice of a fixed context over its share begins (`agent/lean.rs`).
const FIXED_OVER: &str = "the fixed context is over its share of the window: ";

/// What the events of one agent's session have said so far.
#[derive(Debug, Default)]
struct Tracker {
    environment_id: String,
    running: bool,
    /// Requests waiting for the user: permissions, questions and plan reviews.
    asks: HashSet<(u8, u64)>,
    saved: Saved,
    /// The engine's notice that the fixed context stays over its share of the window. Not
    /// saved: a restarted agent is measured again.
    fixed_over: Option<String>,
    /// The running step of the plan and the steps done and in total.
    plan: Option<(String, usize, usize)>,
    /// The status last announced.
    sent: Option<PersistentAgentStatus>,
    /// The user was told that it could not start. A start that works forgets this.
    told_not_started: bool,
}

/// An activity entry's kind, line and tokens.
type Note = (AgentActivityKind, String, Option<u64>);

impl Tracker {
    /// Takes in one event of the root agent.
    fn apply(&mut self, event: &SessionEvent) -> Option<Note> {
        use AgentActivityKind as Kind;
        match event {
            SessionEvent::TurnStarted { .. } => {
                self.running = true;
                self.saved.blocked = false;
                Some((Kind::TurnStarted, "turn started".into(), None))
            }
            SessionEvent::TurnCompleted { usage, .. } => {
                self.turn_over();
                let tokens = usage.prompt_tokens + usage.completion_tokens;
                Some((Kind::TurnEnded, "turn ended".into(), Some(tokens)))
            }
            SessionEvent::TurnFailed {
                message, reason, ..
            } => {
                self.turn_over();
                self.saved.blocked = *reason == Some(TurnFailReason::ContextBlocked);
                Some((Kind::Failure, message.clone(), None))
            }
            SessionEvent::PermissionRequested {
                request_id,
                summary,
                ..
            } => {
                self.asks.insert((0, *request_id));
                Some((Kind::RequestAsked, summary.clone(), None))
            }
            SessionEvent::QuestionsAsked { request_id, .. } => {
                self.asks.insert((1, *request_id));
                Some((Kind::RequestAsked, "asked questions".into(), None))
            }
            SessionEvent::PlanReviewRequested { request_id, .. } => {
                self.asks.insert((2, *request_id));
                Some((Kind::RequestAsked, "asked to review a plan".into(), None))
            }
            SessionEvent::PermissionResolved { request_id } => {
                self.asks.remove(&(0, *request_id));
                None
            }
            SessionEvent::QuestionsAnswered { request_id } => {
                self.asks.remove(&(1, *request_id));
                None
            }
            SessionEvent::PlanReviewResolved { request_id, .. } => {
                self.asks.remove(&(2, *request_id));
                None
            }
            SessionEvent::PlanUpdated { plan } => {
                let total = plan.steps.len();
                let done = plan
                    .steps
                    .iter()
                    .filter(|step| matches!(step.status, StepStatus::Done))
                    .count();
                self.plan = plan
                    .steps
                    .iter()
                    .find(|step| matches!(step.status, StepStatus::InProgress))
                    .map(|step| (step.title.clone(), done, total));
                None
            }
            SessionEvent::ContextCompacted { .. } => {
                self.saved.summary_failures = 0;
                Some((
                    Kind::Compaction,
                    "older messages were summarised".into(),
                    None,
                ))
            }
            SessionEvent::Notice { message } if message.starts_with(SUMMARY_FAILED) => {
                self.saved.summary_failures = self.saved.summary_failures.saturating_add(1);
                Some((Kind::Failure, message.clone(), None))
            }
            SessionEvent::Notice { message } if message.starts_with(FIXED_OVER) => {
                self.fixed_over = Some(message.clone());
                None
            }
            // The drop of old rounds is told in a notice (`compact/ladder.rs`).
            SessionEvent::Notice { message } if message.contains(" oldest messages") => {
                Some((Kind::RoundsDropped, message.clone(), None))
            }
            _ => None,
        }
    }

    fn turn_over(&mut self) {
        self.running = false;
        self.asks.clear();
        self.plan = None;
    }

    fn status(&self, reviewing: bool, paused: bool) -> PersistentAgentStatus {
        use PersistentAgentState as State;
        let (state, reason) = if paused {
            (State::Paused, None)
        } else if self.saved.blocked {
            let reason = "the conversation does not fit the model's context window";
            (State::ContextBlocked, Some(reason.to_string()))
        } else if !self.asks.is_empty() {
            (State::WaitingForYou, None)
        } else if self.running {
            let step = self
                .plan
                .as_ref()
                .map(|(title, done, total)| format!("{title} ({done}/{total})"));
            let label = if reviewing { "Reviewing" } else { "Working" };
            (
                State::Working,
                Some(step.unwrap_or_else(|| label.to_string())),
            )
        } else {
            (State::Idle, None)
        };
        let warning = (self.saved.summary_failures >= SUMMARY_WARNING)
            .then(|| "the conversation could not be summarised several times in a row".to_string())
            .or_else(|| self.fixed_over.clone());
        PersistentAgentStatus {
            state,
            reason,
            warning,
            waiting_item: None,
        }
    }
}

/// The trackers of every persistent agent that has run, by agent id.
#[derive(Debug, Default)]
pub(crate) struct AgentStatuses(Mutex<HashMap<String, Tracker>>);

impl AgentStatuses {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Tracker>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn record(daemon: &DaemonState, agent_id: &str, note: Note, session_id: Option<String>) {
    let Ok(store) = AgentStore::open(daemon.data_dir(), agent_id) else {
        return;
    };
    let (kind, text, tokens) = note;
    store.append(&AgentActivityEntry {
        at_ms: unix_ms(),
        kind,
        // A line to show, not the whole of a long error.
        text: text.chars().take(500).collect(),
        session_id,
        tokens,
    });
}

/// A session the agent has (its own, or one it launched) started.
/// Forgets where the agent stood, for a conversation that starts afresh.
pub(crate) fn forget(daemon: &DaemonState, agent_id: &str) {
    daemon.project_agents().statuses().lock().remove(agent_id);
    if let Ok(store) = AgentStore::open(daemon.data_dir(), agent_id) {
        store.save(super::Saved::default());
    }
}

pub(crate) fn session_started(daemon: &DaemonState, agent_id: &str, session_id: &str) {
    let note = (
        AgentActivityKind::SessionStarted,
        "session started".to_string(),
        None,
    );
    record(daemon, agent_id, note, Some(session_id.to_string()));
}

/// A request of the agent expired unanswered; what expires requests calls this.
#[allow(dead_code)]
pub(crate) fn request_expired(daemon: &DaemonState, agent_id: &str, summary: &str) {
    let note = (AgentActivityKind::RequestExpired, summary.to_string(), None);
    record(daemon, agent_id, note, None);
    let body = "A request was not answered in time and was denied.";
    tell(daemon, agent_id, NoticeKind::RequestExpired, body);
}

/// Keeps and shows a notice about the agent. The body is fixed text: event messages can carry
/// anything a model or a provider said.
fn tell(daemon: &DaemonState, agent_id: &str, kind: NoticeKind, body: &str) {
    let Some((env, agent)) = daemon.environments().find_agent_anywhere(agent_id) else {
        return;
    };
    let title = match kind {
        NoticeKind::NotStarted => "could not be started",
        NoticeKind::Blocked => "cannot go on",
        NoticeKind::WaitingForYou => "is waiting for you",
        NoticeKind::RequestExpired => "had a request expire",
        NoticeKind::CannotSummarise => "cannot summarise its conversation",
        _ => "needs attention",
    };
    let title = format!("{} {title}", agent.name);
    crate::initiative::notice(daemon, &env, &agent, kind, title, body.to_string(), None);
}

/// The notices a change between two trackers calls for: only the step into a condition, never
/// its staying.
fn entered(before: (Saved, bool), after: (Saved, bool)) -> Vec<(NoticeKind, &'static str)> {
    let mut notices = Vec::new();
    if after.0.blocked && !before.0.blocked {
        notices.push((
            NoticeKind::Blocked,
            "The conversation does not fit the model's context window.",
        ));
    }
    if before.0.summary_failures < SUMMARY_WARNING && after.0.summary_failures >= SUMMARY_WARNING {
        notices.push((
            NoticeKind::CannotSummarise,
            "Summarising older messages failed three times in a row.",
        ));
    }
    if after.1 && !before.1 {
        notices.push((
            NoticeKind::WaitingForYou,
            "A request waits for your answer.",
        ));
    }
    notices
}

/// The agent's session was made: its status starts from what was saved.
pub(crate) fn started(daemon: &DaemonState, environment_id: &str, agent_id: &str) {
    let saved = AgentStore::open(daemon.data_dir(), agent_id)
        .map(|store| store.load())
        .unwrap_or_default();
    daemon.project_agents().statuses().lock().insert(
        agent_id.to_string(),
        Tracker {
            environment_id: environment_id.to_string(),
            saved,
            ..Tracker::default()
        },
    );
    publish(daemon, agent_id);
}

/// The agent could not start.
pub(crate) fn start_failed(
    daemon: &DaemonState,
    environment_id: &str,
    agent_id: &str,
    reason: &str,
) {
    let status = not_running(Some(reason.to_string()));
    let (changed, tell_user) = {
        let mut trackers = daemon.project_agents().statuses().lock();
        let tracker = trackers.entry(agent_id.to_string()).or_default();
        tracker.environment_id = environment_id.to_string();
        let changed = tracker.sent.as_ref() != Some(&status);
        tracker.sent = Some(status.clone());
        let tell_user = !tracker.told_not_started;
        tracker.told_not_started = true;
        (changed, tell_user)
    };
    // A retry that fails the same way is not news.
    if changed {
        let note = (AgentActivityKind::Failure, reason.to_string(), None);
        record(daemon, agent_id, note, None);
        announce(daemon, environment_id, agent_id, status);
    }
    if tell_user {
        let body = "The agent could not be started. Open it to see why.";
        tell(daemon, agent_id, NoticeKind::NotStarted, body);
    }
}

/// Takes in one event of an agent's session.
pub(crate) fn observe(daemon: &DaemonState, agent_id: &str, event: &AgentEvent) {
    if event.agent_id != ROOT_AGENT {
        return;
    }
    let (note, saved, notices) = {
        let mut trackers = daemon.project_agents().statuses().lock();
        let Some(tracker) = trackers.get_mut(agent_id) else {
            return;
        };
        let before = (tracker.saved, !tracker.asks.is_empty());
        let note = tracker.apply(&event.event);
        let after = (tracker.saved, !tracker.asks.is_empty());
        let saved = (before.0 != after.0).then_some(after.0);
        (note, saved, entered(before, after))
    };
    if let Some(saved) = saved
        && let Ok(store) = AgentStore::open(daemon.data_dir(), agent_id)
    {
        store.save(saved);
    }
    if let Some(note) = note {
        record(daemon, agent_id, note, None);
    }
    publish(daemon, agent_id);
    for (kind, body) in notices {
        tell(daemon, agent_id, kind, body);
    }
}

fn not_running(reason: Option<String>) -> PersistentAgentStatus {
    PersistentAgentStatus {
        state: PersistentAgentState::NotRunning,
        reason,
        ..PersistentAgentStatus::default()
    }
}

/// The status of a running agent.
fn current(daemon: &DaemonState, agent_id: &str) -> Option<PersistentAgentStatus> {
    let session = daemon.project_agents().agent(agent_id)?;
    let reviewing = daemon.initiative().is_reviewing(agent_id);
    // Read before the trackers are locked: the inbox has its own lock.
    let waiting = daemon
        .project_agents()
        .inbox(agent_id)
        .and_then(|inbox| inbox.with(|inbox| inbox.waiting().into_iter().next()));
    let trackers = daemon.project_agents().statuses().lock();
    let mut status = trackers
        .get(agent_id)?
        .status(reviewing, session.is_stopped());
    if let Some(waiting) = waiting {
        if status.state == PersistentAgentState::Idle {
            status.state = PersistentAgentState::WaitingForYou;
        }
        status.waiting_item = Some(WaitingWorkItem {
            item_id: waiting.item.message.id,
            summary: waiting.item.message.text.chars().take(200).collect(),
            completed_calls: waiting.completed_calls,
        });
    }
    if status.state == PersistentAgentState::Paused {
        status.reason = super::pause_reason(daemon.data_dir(), agent_id);
    }
    Some(status)
}

/// Announces the agent's status when it changed.
pub(crate) fn publish(daemon: &DaemonState, agent_id: &str) {
    let Some(status) = current(daemon, agent_id) else {
        return;
    };
    let environment_id = {
        let mut trackers = daemon.project_agents().statuses().lock();
        let Some(tracker) = trackers.get_mut(agent_id) else {
            return;
        };
        if tracker.sent.as_ref() == Some(&status) {
            return;
        }
        tracker.sent = Some(status.clone());
        tracker.environment_id.clone()
    };
    announce(daemon, &environment_id, agent_id, status);
}

fn announce(
    daemon: &DaemonState,
    environment_id: &str,
    agent_id: &str,
    status: PersistentAgentStatus,
) {
    daemon.announce(
        AGENT_STATUS_CHANGED,
        AgentStatusChanged {
            environment_id: environment_id.to_string(),
            agent_id: agent_id.to_string(),
            status,
        },
    );
}

/// Puts each listed agent's status on it, after its start error.
pub(crate) fn fill(daemon: &DaemonState, agents: &mut [EnvironmentAgent]) {
    for agent in agents {
        agent.status = Some(match &agent.start_error {
            Some(reason) => not_running(Some(reason.clone())),
            None => current(daemon, &agent.id).unwrap_or_else(|| not_running(None)),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(value: serde_json::Value) -> SessionEvent {
        serde_json::from_value(value).unwrap()
    }

    fn start() -> SessionEvent {
        event(json!({"type": "turn_started", "text": "go"}))
    }

    #[test]
    fn each_condition_gives_its_status() {
        use PersistentAgentState as State;
        let mut tracker = Tracker::default();
        assert_eq!(tracker.status(false, false).state, State::Idle);
        tracker.apply(&start());
        assert_eq!(tracker.status(false, false).state, State::Working);
        assert_eq!(
            tracker.status(true, false).reason.as_deref(),
            Some("Reviewing")
        );
        tracker.apply(&event(
            json!({"type": "questions_asked", "request_id": 1, "questions": []}),
        ));
        assert_eq!(tracker.status(false, false).state, State::WaitingForYou);
        assert_eq!(tracker.status(false, true).state, State::Paused);
        tracker.apply(&event(
            json!({"type": "questions_answered", "request_id": 1}),
        ));
        assert_eq!(tracker.status(false, false).state, State::Working);
        tracker.apply(&event(json!({
            "type": "turn_failed", "message": "too large", "reason": "context_blocked"
        })));
        assert_eq!(tracker.status(false, false).state, State::ContextBlocked);
        assert_eq!(
            not_running(Some("no model".into())).state,
            State::NotRunning
        );
    }

    #[test]
    fn a_condition_is_told_once_when_it_begins() {
        let clear = Saved::default();
        let blocked = Saved {
            blocked: true,
            summary_failures: 3,
        };
        let kinds: Vec<NoticeKind> = entered((clear, false), (blocked, true))
            .into_iter()
            .map(|(kind, _)| kind)
            .collect();
        assert_eq!(
            kinds,
            [
                NoticeKind::Blocked,
                NoticeKind::CannotSummarise,
                NoticeKind::WaitingForYou
            ]
        );
        assert!(entered((blocked, true), (blocked, true)).is_empty());
    }

    #[test]
    fn working_names_the_plan_step_and_progress() {
        let mut tracker = Tracker::default();
        tracker.apply(&start());
        tracker.apply(&event(
            json!({"type": "plan_updated", "plan": {"goal": "g", "steps": [
                {"title": "read", "status": "done"},
                {"title": "write", "status": "in_progress"},
            ]}}),
        ));
        assert_eq!(
            tracker.status(false, false).reason.as_deref(),
            Some("write (1/2)")
        );
    }

    #[test]
    fn three_failed_summaries_warn_and_a_summary_clears_it() {
        let mut tracker = Tracker::default();
        let over = SessionEvent::Notice {
            message: format!("{FIXED_OVER}about 20000 tokens"),
        };
        tracker.apply(&over);
        let warning = tracker.status(false, false).warning;
        assert!(warning.is_some_and(|text| text.contains("20000 tokens")));
        tracker.fixed_over = None;
        let failed = SessionEvent::Notice {
            message: format!("{SUMMARY_FAILED}no model"),
        };
        for _ in 0..2 {
            tracker.apply(&failed);
        }
        assert_eq!(tracker.status(false, false).warning, None);
        tracker.apply(&failed);
        assert!(tracker.status(false, false).warning.is_some());
        tracker.saved.summary_failures = 3;
        let compacted = event(json!({
            "type": "context_compacted", "before_tokens": 2, "after_tokens": 1,
            "summarised_messages": 1, "model": "m", "budget": 1, "context_window": null,
            "method": "exact", "summary_model": "m"
        }));
        tracker.apply(&compacted);
        assert_eq!(tracker.status(false, false).warning, None);
    }

    #[test]
    fn events_leave_their_activity_entries() {
        use AgentActivityKind as Kind;
        let mut tracker = Tracker::default();
        let kind = |tracker: &mut Tracker, event: &SessionEvent| {
            tracker.apply(event).map(|(kind, _, tokens)| (kind, tokens))
        };
        assert_eq!(
            kind(&mut tracker, &start()),
            Some((Kind::TurnStarted, None))
        );
        let done = event(json!({
            "type": "turn_completed", "cost_usd": null, "steps": 1,
            "usage": {"prompt_tokens": 3, "completion_tokens": 4, "cached_tokens": 0}
        }));
        assert_eq!(kind(&mut tracker, &done), Some((Kind::TurnEnded, Some(7))));
        let asked = event(json!({"type": "questions_asked", "request_id": 1, "questions": []}));
        assert_eq!(kind(&mut tracker, &asked), Some((Kind::RequestAsked, None)));
        let dropped = SessionEvent::Notice {
            message: "dropped the 6 oldest messages".into(),
        };
        assert_eq!(
            kind(&mut tracker, &dropped),
            Some((Kind::RoundsDropped, None))
        );
        let failed = event(json!({"type": "turn_failed", "message": "x"}));
        assert_eq!(kind(&mut tracker, &failed), Some((Kind::Failure, None)));
    }

    #[test]
    fn a_client_that_ignores_the_new_fields_still_reads_an_agent() {
        #[derive(serde::Deserialize)]
        struct Old {
            id: String,
        }
        let new = json!({"id": "a1", "status": {"state": "idle"}});
        assert_eq!(serde_json::from_value::<Old>(new).unwrap().id, "a1");
    }
}
