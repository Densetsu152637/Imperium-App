//! Workflow runs: what the daemon knows of each, built from its own session events, and the
//! `workflow.event` notifications. The tree lives in memory only; what is needed to continue
//! a run is in its journal (see [`journal`]).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use imperium_engine::{Session, WorkflowGuard, WorkflowNote};
use imperium_protocol::methods::{
    WORKFLOW_EVENT, WORKFLOW_EVENT_VERSION, WorkflowAgent, WorkflowEvent, WorkflowEventParams,
    WorkflowLimits, WorkflowPhase, WorkflowRun, WorkflowStatus, WorkflowSummary,
};
use imperium_protocol::session::{AgentEvent, SessionEvent};
use tokio::sync::broadcast;

use crate::DaemonState;

pub(crate) mod journal;
mod resume;
#[cfg(test)]
mod tests;

/// The most phases, agents and notes one run keeps.
const MAX_ENTRIES: usize = 1000;
const UNPHASED: &str = "run";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One run's record. `apply` is the only way it changes, so `seq` orders every event.
pub(crate) struct Record {
    pub(crate) run: WorkflowRun,
    /// The session that started the run, told when it ends.
    pub(crate) parent: Option<String>,
    notes: usize,
    /// The folder of the run's journal; `None` when it has none or must not be written.
    pub(crate) journal: Option<std::path::PathBuf>,
    /// The agents waiting for a hardware lease, and who holds it (another program's text).
    waiting: HashMap<String, String>,
}

impl Record {
    pub(crate) fn new(
        session_id: &str,
        workflow: &str,
        limits: WorkflowLimits,
        hosted_strong: bool,
    ) -> Self {
        Record {
            run: WorkflowRun {
                session_id: session_id.to_owned(),
                workflow: workflow.to_owned(),
                status: WorkflowStatus::Running,
                phases: Vec::new(),
                limits,
                hosted_strong,
                last_seq: 0,
            },
            parent: None,
            notes: 0,
            journal: None,
            waiting: HashMap::new(),
        }
    }

    fn agent(&mut self, id: &str) -> Option<&mut WorkflowAgent> {
        self.run
            .phases
            .iter_mut()
            .flat_map(|p| p.agents.iter_mut())
            .find(|a| a.agent_id == id)
    }

    fn phase(&mut self, name: &str) {
        if self.run.phases.len() < MAX_ENTRIES {
            self.run.phases.push(WorkflowPhase {
                name: name.to_owned(),
                agents: Vec::new(),
            });
        }
    }

    /// Takes `event` into the tree and numbers it; `None` when it is not reported (the run is
    /// over, or it is full).
    pub(crate) fn apply(&mut self, event: WorkflowEvent) -> Option<WorkflowEventParams> {
        if !live(self.run.status) {
            return None;
        }
        match &event {
            WorkflowEvent::Phase { name } => {
                if self.run.phases.len() >= MAX_ENTRIES {
                    return None;
                }
                self.phase(name);
            }
            WorkflowEvent::Log { .. } => {
                self.notes += 1;
                if self.notes > MAX_ENTRIES {
                    return None;
                }
            }
            WorkflowEvent::AgentQueued {
                agent_id,
                label,
                profile,
            } => {
                let label = match self.waiting.get(agent_id) {
                    Some(holder) if !label.contains(WAITING) => {
                        format!("{label} ({WAITING}{holder})")
                    }
                    _ => label.clone(),
                };
                // An agent already in the tree is queued again where it is.
                if let Some(agent) = self.agent(agent_id) {
                    agent.status = WorkflowStatus::Queued;
                    agent.label = label;
                    self.run.last_seq += 1;
                    return Some(self.params(event.clone()));
                }
                if self.run.phases.is_empty() {
                    self.phase(UNPHASED);
                }
                let agent = WorkflowAgent {
                    agent_id: agent_id.clone(),
                    label,
                    profile: profile.clone(),
                    model: None,
                    status: WorkflowStatus::Queued,
                    tokens: 0,
                    cost_usd: None,
                };
                if let Some(phase) = self.run.phases.last_mut()
                    && phase.agents.len() < MAX_ENTRIES
                {
                    phase.agents.push(agent);
                }
            }
            WorkflowEvent::AgentStarted { agent_id, model } => {
                // Not running while it waits for a lease.
                if self.waiting.contains_key(agent_id) {
                    return None;
                }
                if let Some(agent) = self.agent(agent_id) {
                    agent.status = WorkflowStatus::Running;
                    agent.model.clone_from(model);
                }
            }
            WorkflowEvent::AgentFinished {
                agent_id,
                status,
                tokens,
                cost_usd,
            } => {
                if let Some(agent) = self.agent(agent_id) {
                    agent.status = *status;
                    agent.tokens = *tokens;
                    agent.cost_usd = *cost_usd;
                }
            }
            WorkflowEvent::RunFinished { status } => self.run.status = *status,
            WorkflowEvent::RunStarted { .. } | WorkflowEvent::Unknown => {}
        }
        self.run.last_seq += 1;
        Some(self.params(event))
    }

    fn params(&self, event: WorkflowEvent) -> WorkflowEventParams {
        WorkflowEventParams {
            session_id: self.run.session_id.clone(),
            seq: self.run.last_seq,
            version: WORKFLOW_EVENT_VERSION,
            event,
        }
    }
}

const WAITING: &str = "waiting for lease: ";

/// Whether a run with this status is not over yet.
fn live(status: WorkflowStatus) -> bool {
    matches!(status, WorkflowStatus::Queued | WorkflowStatus::Running)
}

/// A run waiting for its turn under `workflow.max_concurrent_runs`: all it takes to start it.
pub(crate) struct Pending {
    pub(crate) session: Arc<Session>,
    pub(crate) guard: Arc<WorkflowGuard>,
    pub(crate) events: broadcast::Receiver<AgentEvent>,
    pub(crate) args: String,
    pub(crate) runtime: tokio::runtime::Handle,
    /// Continued from its journal: its interrupted children go on first.
    pub(crate) resume: bool,
}

/// The daemon's runs.
#[derive(Default)]
pub(crate) struct Runs {
    records: Mutex<HashMap<String, Arc<Mutex<Record>>>>,
    queue: Mutex<VecDeque<Pending>>,
    /// Held over a whole resume, so two requests for one run do not both pass its checks.
    resuming: Mutex<()>,
}

impl std::fmt::Debug for Runs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runs").finish_non_exhaustive()
    }
}

impl Runs {
    fn get(&self, id: &str) -> Option<Arc<Mutex<Record>>> {
        lock(&self.records).get(id).cloned()
    }

    /// Lets go of the run of session `id`, so that nothing writes its journal again.
    pub(crate) fn forget(&self, id: &str) {
        let record = lock(&self.records).remove(id);
        if let Some(record) = record {
            lock(&record).journal = None;
        }
    }

    pub(crate) fn add(&self, record: Record) {
        let id = record.run.session_id.clone();
        lock(&self.records).insert(id, Arc::new(Mutex::new(record)));
    }

    /// The runs executing now.
    fn running(&self) -> Vec<String> {
        lock(&self.records)
            .iter()
            .filter(|(_, record)| lock(record).run.status == WorkflowStatus::Running)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// What a session list shows: a run the daemon does not hold is not running.
    pub(crate) fn shown(
        &self,
        id: &str,
        recorded: Option<WorkflowSummary>,
    ) -> Option<WorkflowSummary> {
        let mut summary = recorded?;
        if let Some(record) = self.get(id) {
            summary.status = lock(&record).run.status;
        } else if matches!(
            summary.status,
            WorkflowStatus::Running | WorkflowStatus::Queued
        ) {
            summary.status = WorkflowStatus::Stopped;
        }
        Some(summary)
    }

    /// The run of session `id`, from memory, else from its record (no tree survives a restart).
    pub(crate) fn run(&self, id: &str, recorded: Option<WorkflowSummary>) -> Option<WorkflowRun> {
        if let Some(record) = self.get(id) {
            return Some(lock(&record).run.clone());
        }
        let summary = self.shown(id, recorded)?;
        let mut record = Record::new(id, &summary.workflow, WorkflowLimits::default(), false);
        record.run.status = summary.status;
        Some(record.run)
    }
}

impl DaemonState {
    /// Changes the header of run `id`'s journal, when it has one.
    pub(crate) fn journal_update(&self, id: &str, change: impl FnOnce(&mut journal::Header)) {
        let Some(record) = self.workflow_runs.get(id) else {
            return;
        };
        // Held across the read and the write, so two updates cannot lose one.
        let record = lock(&record);
        let Some(dir) = record.journal.as_deref() else {
            return;
        };
        if let Ok(mut header) = journal::load(dir) {
            change(&mut header);
            if journal::save(dir, &header).is_err() {
                tracing::warn!(run = %id, "the run journal cannot be written");
            }
        }
    }

    /// The daemon is going: the journal keeps saying the run is running, so it is continued.
    pub(crate) fn journal_detach(&self, id: &str) {
        if let Some(record) = self.workflow_runs.get(id) {
            lock(&record).journal = None;
        }
    }

    /// Records `event` of run `id` and tells the clients.
    pub(crate) fn workflow_report(&self, id: &str, event: WorkflowEvent) {
        let Some(record) = self.workflow_runs.get(id) else {
            return;
        };
        // Sent under the record's lock, so notifications leave in `seq` order.
        let mut record = lock(&record);
        if let Some(params) = record.apply(event) {
            self.announce(WORKFLOW_EVENT, params);
        }
    }

    pub(crate) fn workflow_note(&self, id: &str, note: WorkflowNote) {
        let event = match note {
            WorkflowNote::Phase(name) => WorkflowEvent::Phase { name },
            WorkflowNote::Log(text) => WorkflowEvent::Log { text },
        };
        self.workflow_report(id, event);
    }

    /// Queues `pending`, whose record is added already, and starts what the limit allows.
    pub(crate) fn queue_workflow(&self, pending: Pending) {
        let id = pending.session.id().to_string();
        if let Some(record) = self.workflow_runs.get(&id) {
            lock(&record).run.status = WorkflowStatus::Queued;
        }
        lock(&self.workflow_runs.queue).push_back(pending);
        self.start_queued_workflows();
        let waits = self
            .workflow_runs
            .get(&id)
            .is_some_and(|record| lock(&record).run.status == WorkflowStatus::Queued);
        if waits {
            let active = self.workflow_runs.running().join(", ");
            self.workflow_report(
                &id,
                WorkflowEvent::Log {
                    text: format!("queued behind the active run {active}"),
                },
            );
            self.mark_workflow(&id, WorkflowStatus::Queued);
        }
    }

    fn mark_workflow(&self, id: &str, status: WorkflowStatus) {
        let Some(record) = self.workflow_runs.get(id) else {
            return;
        };
        let workflow = lock(&record).run.workflow.clone();
        self.update_session_marks(id, |marks| {
            marks.workflow = Some(WorkflowSummary { workflow, status });
        });
    }

    fn start_queued_workflows(&self) {
        let Some(state) = self.me.upgrade() else {
            return;
        };
        let max = self.settings().workflow.max_concurrent_runs.max(1) as usize;
        loop {
            // Chosen and marked running under the queue's lock, so two ends start one each.
            let next = {
                let mut queue = lock(&self.workflow_runs.queue);
                if self.workflow_runs.running().len() >= max {
                    return;
                }
                let Some(next) = queue.pop_front() else {
                    return;
                };
                let mut waited = None;
                if let Some(record) = self.workflow_runs.get(next.session.id()) {
                    let mut record = lock(&record);
                    if record.run.status == WorkflowStatus::Queued {
                        waited = Some(record.run.workflow.clone());
                    }
                    record.run.status = WorkflowStatus::Running;
                }
                (next, waited)
            };
            let (next, waited) = next;
            let id = next.session.id().to_string();
            // A run that was shown as queued is told to have started.
            if let Some(workflow) = waited {
                self.workflow_report(&id, WorkflowEvent::RunStarted { workflow });
            }
            self.mark_workflow(&id, WorkflowStatus::Running);
            // Its wall time starts now, not when it was asked for.
            next.guard.start();
            // The journal counts from the same moment, so a later resume is not charged for the
            // time spent in the queue.
            if !next.resume {
                self.journal_update(&id, |header| {
                    header.started_ms = imperium_api::time::unix_ms();
                });
            }
            let runtime = next.runtime.clone();
            if next.session.is_ready() {
                let _runtime = runtime.enter();
                state.begin_workflow(next);
                continue;
            }
            // A session still starting (a run resumed with the daemon) has not yet marked the
            // children the restart cut off, and reports the turn it cut off: both come first.
            let state = Arc::clone(&state);
            runtime.spawn(async move {
                let mut next = next;
                if !next.session.ready().await {
                    state.journal_detach(next.session.id());
                    state.end_workflow(&next.session, WorkflowStatus::Stopped);
                } else if !next.guard.halted() {
                    next.events = next.session.subscribe();
                    if next.session.is_stopped() {
                        next.session.resume_work();
                    }
                    state.begin_workflow(next);
                }
            });
        }
    }

    /// Takes up the run's children, watches it and sends it its arguments. On a runtime, and
    /// only for a session that has started.
    fn begin_workflow(self: &Arc<Self>, next: Pending) {
        if next.resume {
            resume::continue_children(&next.session);
        }
        next.runtime.spawn(watch(
            Arc::clone(self),
            Arc::clone(&next.session),
            next.events,
            next.guard,
        ));
        if next.session.send(next.args).is_err() {
            self.end_workflow(&next.session, WorkflowStatus::Failed);
        }
    }

    /// Whether run `id` is queued or going.
    pub(crate) fn workflow_is_live(&self, id: &str) -> bool {
        self.workflow_runs
            .get(id)
            .is_some_and(|record| live(lock(&record).run.status))
    }

    /// An agent of run `id` waits for the lease `holder` has, or (`None`) got it.
    pub(crate) fn workflow_agent_waits(&self, id: &str, agent: &str, holder: Option<&str>) {
        let Some(record) = self.workflow_runs.get(id) else {
            return;
        };
        let event = {
            let mut record = lock(&record);
            let shown = record.agent(agent).map(|a| {
                let base = a.label.split(" (waiting for lease: ").next();
                (base.unwrap_or_default().to_string(), a.model.clone())
            });
            let (label, model) = shown.unwrap_or_default();
            match holder {
                Some(holder) => {
                    record.waiting.insert(agent.to_string(), holder.to_string());
                    let waits = format!("{WAITING}{holder}");
                    WorkflowEvent::AgentQueued {
                        agent_id: agent.to_string(),
                        label: if label.is_empty() || label.starts_with(WAITING) {
                            waits
                        } else {
                            format!("{label} ({waits})")
                        },
                        profile: None,
                    }
                }
                None => {
                    record.waiting.remove(agent);
                    WorkflowEvent::AgentStarted {
                        agent_id: agent.to_string(),
                        model,
                    }
                }
            }
        };
        self.workflow_report(id, event);
    }

    /// Ends the run with `status` and cancels its root and agents. False when it was over.
    pub(crate) fn end_workflow(&self, session: &Session, status: WorkflowStatus) -> bool {
        let id = session.id().to_string();
        let Some(record) = self.workflow_runs.get(&id) else {
            return false;
        };
        let (agents, workflow, parent) = {
            let record = lock(&record);
            if !live(record.run.status) {
                return false;
            }
            let agents: Vec<String> = record
                .run
                .phases
                .iter()
                .flat_map(|p| &p.agents)
                .filter(|a| matches!(a.status, WorkflowStatus::Queued | WorkflowStatus::Running))
                .map(|a| a.agent_id.clone())
                .collect();
            (agents, record.run.workflow.clone(), record.parent.clone())
        };
        self.journal_update(&id, |header| header.status = status);
        // Nothing starts and no call is made from here on, then the agents are reported and
        // cancelled. A completed run may leave agents its root never waited for: nothing would
        // count or time their calls any more, so they are stopped too.
        let left = if status == WorkflowStatus::Completed {
            session.end_workflow_agents();
            session.close_workflow();
            WorkflowStatus::Stopped
        } else {
            lock(&self.workflow_runs.queue).retain(|pending| pending.session.id() != id);
            session.cancel_workflow(status == WorkflowStatus::Stopped);
            status
        };
        for agent in agents {
            self.workflow_report(
                &id,
                WorkflowEvent::AgentFinished {
                    agent_id: agent,
                    status: left,
                    tokens: 0,
                    cost_usd: None,
                },
            );
        }
        self.workflow_report(&id, WorkflowEvent::RunFinished { status });
        if let Some(parent) = parent.and_then(|parent| self.session(&parent)) {
            // The name is a listed package's and the rest is the daemon's: nothing the run wrote.
            parent.report_workflow_end(&format!(
                "Workflow run {id} ({workflow}) ended: {status:?}. Its session holds the result."
            ));
        }
        self.update_session_marks(&id, |marks| {
            marks.workflow = Some(WorkflowSummary { workflow, status });
        });
        self.start_queued_workflows();
        true
    }
}

/// Turns the session's events into the run's until it ends or its wall time is up.
pub(crate) async fn watch(
    state: Arc<DaemonState>,
    session: Arc<Session>,
    mut events: broadcast::Receiver<AgentEvent>,
    guard: Arc<imperium_engine::WorkflowGuard>,
) {
    let id = session.id().to_string();
    let wall = tokio::time::sleep_until(guard.start().into());
    tokio::pin!(wall);
    loop {
        let event = tokio::select! {
            () = &mut wall => {
                state.end_workflow(&session, WorkflowStatus::BudgetExceeded);
                return;
            }
            event = events.recv() => event,
        };
        let AgentEvent { agent_id, event } = match event {
            Ok(event) => event,
            // Lost events may have held spent tokens: stop rather than run uncounted.
            Err(broadcast::error::RecvError::Lagged(_)) => {
                state.end_workflow(&session, WorkflowStatus::Failed);
                return;
            }
            Err(broadcast::error::RecvError::Closed) => {
                state.journal_detach(&id);
                state.end_workflow(&session, WorkflowStatus::Stopped);
                return;
            }
        };
        let root = agent_id == "root";
        match event {
            SessionEvent::TaskSpawned {
                task_id,
                model,
                profile,
                title,
                ..
            } => {
                state.workflow_report(
                    &id,
                    WorkflowEvent::AgentQueued {
                        agent_id: task_id.clone(),
                        label: title,
                        profile,
                    },
                );
                state.workflow_report(
                    &id,
                    WorkflowEvent::AgentStarted {
                        agent_id: task_id,
                        model: Some(model),
                    },
                );
            }
            SessionEvent::TaskFinished {
                task_id,
                ok,
                usage,
                cost_usd,
                ..
            } => state.workflow_report(
                &id,
                WorkflowEvent::AgentFinished {
                    agent_id: task_id,
                    status: if ok {
                        WorkflowStatus::Completed
                    } else {
                        WorkflowStatus::Failed
                    },
                    tokens: usage.prompt_tokens.saturating_add(usage.completion_tokens),
                    cost_usd,
                },
            ),
            SessionEvent::ModelCallCompleted { usage, .. } => {
                let spent =
                    guard.charge(usage.prompt_tokens.saturating_add(usage.completion_tokens));
                let (tokens, agents) = guard.used();
                state.journal_update(&id, |header| {
                    header.tokens = tokens;
                    header.agents = agents;
                });
                if spent {
                    state.end_workflow(&session, WorkflowStatus::BudgetExceeded);
                    return;
                }
            }
            SessionEvent::TurnCompleted { .. } if root => {
                state.end_workflow(&session, WorkflowStatus::Completed);
                return;
            }
            SessionEvent::TurnFailed { .. } if root => {
                state.end_workflow(&session, WorkflowStatus::Failed);
                return;
            }
            SessionEvent::WorkStopped {} => {
                state.end_workflow(&session, WorkflowStatus::Stopped);
                return;
            }
            _ => {}
        }
    }
}
