//! Runs `[[schedules]]` while the daemon runs, whether or not any window is open. Each run is a
//! new session with the schedule's prompt, or a shell command; every client hears about runs
//! through `schedule.event` notifications, and `notify = ["os"]` adds a system notification.
//!
//! A schedule with `prefer_quiet` waits, once due, until the machine is quiet (the daemon's load
//! view), for at most `max_defer`, then runs anyway; `conditions.when_quiet` waits as long as it
//! takes. A person can run a waiting schedule at once. Prompt runs are background sessions: they
//! rank below the user's sessions and pause while the machine is busy.
//!
//! Nothing starts unapproved: see [`gate`].
//!
//! The tasks clients store ([`store`]) are listed beside the `[[schedules]]` and started the
//! same way, from their own triggers ([`tasks`]). Every run, and every start that was refused,
//! is one record in the run log ([`runs`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Local};
use imperium_api::Load;
use imperium_automation::{Missed, RunOutcome, Trigger, jittered, next_run, parse_duration};
use imperium_config::ScheduleSettings;
use imperium_engine::{RunNow, Session, Waited, wait_for_quiet};
use imperium_protocol::methods::{
    SCHEDULE_EVENT, ScheduleEventParams, ScheduleListResult, ScheduleNotify, ScheduleOrigin,
    ScheduleOutcome, ScheduleRow, ScheduleRunRecord, ScheduleRunRef, ScheduleTask,
    ScheduleTaskFields, WorkflowLimits, WorkflowStatus, WorkflowsRunParams,
};
use imperium_protocol::session::SessionEvent;
use tokio::sync::Notify;

use crate::{DaemonState, SessionOptions};

mod admit;
pub(crate) mod auto;
pub(crate) mod gate;
pub(crate) mod lease;
mod runs;
mod store;

pub(crate) use runs::run_was_cut_off;
mod tasks;

use gate::ConfigApprovals;
use runs::{Marks, Run, RunLog};
pub(crate) use store::TaskError;
use store::TaskStore;

/// The kind of the approval-queue card that asks for a schedule's approval.
pub(crate) const APPROVAL_KIND: &str = "schedule";

/// Longest a run may take unless the schedule says otherwise.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3600);
/// The loop wakes at least this often, so clock changes and sleep are noticed.
const MAX_SLEEP: Duration = Duration::from_secs(30);
/// Longest summary kept for a run.
const SUMMARY_CHARS: usize = 500;
/// How long a `prefer_quiet` run waits for a quiet machine unless the schedule says otherwise.
pub(crate) const DEFAULT_MAX_DEFER: Duration = Duration::from_secs(2 * 3600);

struct Entry {
    settings: ScheduleSettings,
    trigger: Result<Trigger, String>,
    missed: Missed,
    allow_overlap: bool,
    /// Wait for a quiet machine before a run starts, and for how long (`None`: as long as it
    /// takes).
    quiet: Option<Option<Duration>>,
}

/// Where a run keeps its session, so that stopping the run stops it.
type SessionSlot = Mutex<Option<Arc<Session>>>;

enum Job {
    Entry(usize),
    Task(Box<ScheduleTask>),
}

/// Runs to start.
struct Launch {
    job: Job,
    id: String,
    trigger: &'static str,
    /// One run per due time, one after another.
    dues: Vec<DateTime<Local>>,
    manual: bool,
    overlap: bool,
    quiet: Option<Option<Duration>>,
    jitter: Duration,
}

/// How a run ended.
struct Outcome {
    status: &'static str,
    summary: String,
    reason: Option<String>,
    session_id: Option<String>,
    tokens: Option<u64>,
    cost: Option<f64>,
    delivery: Option<RunOutcome>,
}

/// The hash of workflow `name` as environment `reference` sees it now; `None` when there is none.
pub(crate) fn package_hash(daemon: &DaemonState, name: &str, reference: &str) -> Option<String> {
    let environment = daemon.environments().find(reference).ok()?;
    daemon
        .workflow_package_hash(name, Some(&environment.id))
        .ok()
}

/// Puts the package's hash on a given workflow, in place of whatever the client sent.
fn pin_package(daemon: &DaemonState, fields: &mut ScheduleTaskFields, environment: Option<&str>) {
    if let Some(workflow) = fields.workflow.as_mut() {
        workflow.package_hash =
            environment.and_then(|reference| package_hash(daemon, &workflow.name, reference));
    }
}

impl Outcome {
    fn new(status: &'static str, summary: String) -> Self {
        Outcome {
            status,
            summary,
            reason: None,
            session_id: None,
            tokens: None,
            cost: None,
            delivery: None,
        }
    }
}

/// A run waiting for a quiet machine.
struct Deferred {
    /// The schedule of the run held.
    id: String,
    reason: String,
    run_now: Arc<RunNow>,
}

/// Why a task that asks for a worktree is neither stored nor run while none can be made.
const WORKTREES_OFF: &str =
    "worktrees.mode is off, so a run cannot have the worktree the task asks for";

fn refuse_worktree_off(daemon: &DaemonState, fields: &ScheduleTaskFields) -> Result<(), TaskError> {
    let asked = fields.worktree.as_ref().is_some_and(|w| w.enabled);
    if asked && daemon.worktrees_off() {
        return Err(TaskError::Invalid(WORKTREES_OFF.into()));
    }
    Ok(())
}

/// What a deferred run waits on.
struct Wait {
    view: Arc<dyn imperium_api::LoadView>,
    run_now: Arc<RunNow>,
    limit: Option<Duration>,
    reason: String,
}

/// A run going or waiting to go.
struct Active {
    id: String,
    /// Ends it.
    stop: Arc<Notify>,
}

pub struct Scheduler {
    /// The `[[schedules]]` of the user's configuration.
    entries: Vec<Entry>,
    /// The tasks clients stored.
    tasks: TaskStore,
    log: Mutex<RunLog>,
    marks: Mutex<Marks>,
    /// The next due time of each entry.
    next: Mutex<HashMap<String, Option<DateTime<Local>>>>,
    /// The runs going or waiting, by run id.
    active: Mutex<HashMap<String, Active>>,
    /// Runs waiting for a quiet machine, by schedule id.
    deferred: Mutex<HashMap<String, Deferred>>,
    wake: Notify,
    /// The scheduled runs that hold one of the `scheduler.max_running` slots.
    slots: admit::Slots,
    /// The machine-wide hardware leases.
    lease: Arc<lease::Lease>,
    /// The turn gate, whose queue says why a run's turn waits.
    turns: Arc<crate::unattended::UnattendedGate>,
    /// The approvals of the `[[schedules]]` entries.
    approvals: ConfigApprovals,
    /// The approval-queue card of each unapproved schedule.
    cards: Mutex<HashMap<String, u64>>,
    /// The record of the calls of `auto` runs.
    calls: std::sync::Arc<auto::CallFile>,
    /// The classifier models an `auto` run may rely on.
    measured: Mutex<Vec<String>>,
    streaks: Mutex<auto::Streaks>,
    /// Present while every schedule is paused, so that a restart keeps the pause.
    pause_flag: std::path::PathBuf,
    /// What each running task's session may still spend, by session id.
    spending: Mutex<HashMap<String, std::sync::Arc<auto::RunBudget>>>,
}

impl std::fmt::Debug for Scheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scheduler")
            .field("schedules", &self.entries.len())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Scheduler {
    /// Builds the scheduler for `daemon`'s schedules and starts its loop, and the tasks that
    /// run at a daemon start. Runs are recorded in `<data>/schedules/runs.jsonl`, stored tasks
    /// are kept in `<data>/schedules/tasks.json`.
    pub fn start(daemon: &Arc<DaemonState>) -> Arc<Self> {
        let now = Local::now();
        let folder = daemon.data_dir().join("schedules");
        let log = RunLog::load(folder.join("runs.jsonl"), &folder.join("history.json"), now);
        let mut marks = Marks::load(folder.join("state.json"));
        marks.count_runs(log.ids());
        let tasks = TaskStore::load(folder.join("tasks.json"));
        let entries: Vec<Entry> = daemon
            .settings()
            .schedules
            .iter()
            .map(|settings| {
                let trigger = Trigger::parse(
                    settings.trigger.cron.as_deref(),
                    settings.trigger.every.as_deref(),
                    settings.trigger.at.as_deref(),
                );
                if let Err(error) = &trigger {
                    tracing::warn!(schedule = %settings.id, %error, "schedule cannot run");
                }
                let max_defer = match settings.max_defer.as_deref().map(parse_duration) {
                    Some(Ok(length)) => length,
                    Some(Err(error)) => {
                        tracing::warn!(schedule = %settings.id, %error, "max_defer is not a length of time; using 2 h");
                        DEFAULT_MAX_DEFER
                    }
                    None => DEFAULT_MAX_DEFER,
                };
                let quiet = if settings.conditions.when_quiet {
                    Some(None)
                } else {
                    settings.prefer_quiet.then_some(Some(max_defer))
                };
                Entry {
                    quiet,
                    missed: match settings.missed.as_deref() {
                        Some("skip") => Missed::Skip,
                        _ => Missed::RunOnceOnWake,
                    },
                    allow_overlap: settings.overlap.as_deref() == Some("allow"),
                    trigger,
                    settings: settings.clone(),
                }
            })
            .collect();
        let next = entries
            .iter()
            .filter(|entry| entry.settings.enabled)
            .filter_map(|entry| {
                let trigger = entry.trigger.as_ref().ok()?;
                let last = log.last(&entry.settings.id).map(|run| run.due);
                let due = next_run(trigger, entry.missed, last, now);
                // A run the daemon stopped before it began is made up like a missed one.
                let owed = entry.missed == Missed::RunOnceOnWake
                    && log.unstarted(&entry.settings.id).is_some();
                Some((
                    entry.settings.id.clone(),
                    if owed { Some(now) } else { due },
                ))
            })
            .collect();
        // A stored task whose run never began goes back to before its due time.
        let owed: Vec<String> = log
            .ids()
            .map(|(task, _)| task)
            .filter(|task| {
                log.unstarted(task).is_some()
                    && marks
                        .before(task)
                        .is_some_and(|before| !log.began_since(task, before))
            })
            .map(str::to_string)
            .collect();
        for task in owed {
            marks.rewind(&task);
        }
        let approvals = ConfigApprovals::load(
            folder.join("approvals.json"),
            entries.iter().map(|entry| &entry.settings),
        );
        let scheduler = Arc::new(Scheduler {
            approvals,
            cards: Mutex::default(),
            pause_flag: folder.join("paused"),
            spending: Mutex::default(),
            calls: std::sync::Arc::new(auto::CallFile::new(folder.join("auto-calls.jsonl"))),
            measured: Mutex::new(
                imperium_engine::scheduled::MEASURED_CLASSIFIERS
                    .iter()
                    .map(|model| model.to_string())
                    .collect(),
            ),
            streaks: Mutex::new(auto::Streaks::load(folder.join("streaks.json"))),
            entries,
            tasks,
            log: Mutex::new(log),
            marks: Mutex::new(marks),
            next: Mutex::new(next),
            active: Mutex::default(),
            deferred: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            slots: admit::Slots::default(),
            lease: Arc::clone(&daemon.load_monitor().unattended.lease),
            turns: Arc::clone(&daemon.load_monitor().unattended),
        });
        let ids: Vec<String> = scheduler
            .list()
            .schedules
            .into_iter()
            .map(|row| row.id)
            .collect();
        for id in ids {
            scheduler.ask_approval(daemon, &id);
        }
        scheduler.start_tasks(daemon);
        tokio::spawn(run_loop(Arc::clone(&scheduler), Arc::downgrade(daemon)));
        scheduler
    }

    /// The configuration's schedules, then the stored tasks.
    pub fn list(&self) -> ScheduleListResult {
        let stored = self.tasks.list();
        let paused = self.paused();
        let next = lock(&self.next);
        let active = lock(&self.active);
        let deferred = lock(&self.deferred);
        let log = lock(&self.log);
        let schedules = self
            .entries
            .iter()
            .map(|entry| {
                let id = &entry.settings.id;
                let trigger = &entry.settings.trigger;
                let (kind, value) = match (&trigger.cron, &trigger.every, &trigger.at) {
                    (Some(cron), ..) => ("cron", cron.clone()),
                    (_, Some(every), _) => ("every", every.clone()),
                    (.., Some(at)) => ("at", at.clone()),
                    _ => ("none", String::new()),
                };
                let last = log.last(id);
                ScheduleRow {
                    id: id.clone(),
                    enabled: entry.settings.enabled,
                    trigger: format!("{kind} {value}"),
                    action: match &entry.settings.action {
                        action if action.prompt.is_some() => "prompt".into(),
                        action if action.agent.is_some() => "agent".into(),
                        action if action.workflow.is_some() => "workflow".into(),
                        _ => "command".into(),
                    },
                    project: entry.settings.action.project.display().to_string(),
                    environment: entry.settings.action.environment.clone(),
                    next_run: next.get(id).copied().flatten().map(|at| at.to_rfc3339()),
                    last_run: last.map(|run| run.due.to_rfc3339()),
                    last_ok: last.map(|run| run.status == "completed"),
                    running: active.values().any(|run| run.id == *id),
                    deferred: self.held(&deferred, &active, id),
                    problem: match self.approvals.may_start(&entry.settings) {
                        Ok(()) => entry.trigger.as_ref().err().cloned(),
                        Err(reason) => Some(match gate::entry_hash(&entry.settings) {
                            Some(hash) => format!("{reason} (hash {hash})"),
                            None => reason.to_string(),
                        }),
                    },
                    name: None,
                    origin: Some(ScheduleOrigin::Config),
                    // Shown only so that the user can read what there is to approve.
                    task: (self.approvals.may_start(&entry.settings).is_err()
                        || entry.settings.action.to_agent.is_some())
                    .then(|| gate::entry_task(&entry.settings)),
                    last_outcome: last.and_then(|run| run.outcome).map(shown_outcome),
                    last_outcome_reason: last
                        .filter(|run| run.outcome == Some(RunOutcome::NotDelivered))
                        .map(|run| run.summary.clone()),
                    hash: gate::entry_hash(&entry.settings),
                    approved: Some(self.approvals.may_start(&entry.settings).is_ok()),
                }
            })
            .chain(stored.into_iter().map(|task| {
                let next_run = self.task_next(&task);
                let last = log.last(&task.id);
                ScheduleRow {
                    next_run: next_run.map(|at| at.to_rfc3339()),
                    last_run: last.map(|run| run.due.to_rfc3339()),
                    last_ok: last.map(|run| run.status == "completed"),
                    running: active.values().any(|run| run.id == task.id),
                    deferred: self.held(&deferred, &active, &task.id),
                    last_outcome: last.and_then(|run| run.outcome).map(shown_outcome),
                    last_outcome_reason: last
                        .filter(|run| run.outcome == Some(RunOutcome::NotDelivered))
                        .map(|run| run.summary.clone()),
                    ..store::row(task)
                }
            }))
            .collect();
        ScheduleListResult {
            schedules,
            paused: Some(paused),
        }
    }

    /// Why a run of `id` waits: for its start, or for its turn on a local model.
    fn held(
        &self,
        deferred: &HashMap<String, Deferred>,
        active: &HashMap<String, Active>,
        id: &str,
    ) -> Option<String> {
        if let Some(run) = deferred.values().find(|run| run.id == id) {
            return Some(run.reason.clone());
        }
        let running = active.values().any(|run| run.id == id);
        running
            .then(|| self.turns.waiting(&format!("schedule:{id}")))
            .flatten()
    }

    /// Stores a task; only one the user made themselves (`origin` is theirs) is approved.
    pub(crate) fn create_task(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        mut fields: ScheduleTaskFields,
        origin: ScheduleOrigin,
        cost_cap: Option<f64>,
    ) -> Result<ScheduleTask, TaskError> {
        refuse_worktree_off(daemon, &fields)?;
        let environment = fields.environment.clone();
        pin_package(daemon, &mut fields, environment.as_deref());
        let task = self
            .tasks
            .create(daemon.environments(), fields, origin, cost_cap)?;
        self.reset_mark(&task);
        self.ask_approval(daemon, &task.id);
        self.wake.notify_one();
        Ok(task)
    }

    pub(crate) fn update_task(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        id: &str,
        mut fields: ScheduleTaskFields,
        by: ScheduleOrigin,
        proposal: bool,
        cost_cap: Option<f64>,
    ) -> Result<ScheduleTask, TaskError> {
        self.refuse_config(daemon, id)?;
        refuse_worktree_off(daemon, &fields)?;
        let environment = fields
            .environment
            .clone()
            .or_else(|| self.tasks.get(id).map(|task| task.environment));
        pin_package(daemon, &mut fields, environment.as_deref());
        let retimed = fields.triggers.is_some();
        let task = self
            .tasks
            .update(daemon.environments(), id, fields, by, proposal, cost_cap)?;
        // What the earlier task sent and no agent has answered is not this one's to run.
        self.withdraw_messages(daemon, |task| task == id);
        if retimed {
            self.reset_mark(&task);
        }
        self.ask_approval(daemon, id);
        self.wake.notify_one();
        Ok(task)
    }

    pub(crate) fn enable_task(
        &self,
        daemon: &DaemonState,
        id: &str,
        enabled: bool,
    ) -> Result<ScheduleTask, TaskError> {
        self.refuse_config(daemon, id)?;
        let task = self.tasks.enable(daemon.environments(), id, enabled)?;
        if !enabled {
            self.withdraw_messages(daemon, |task| task == id);
        }
        if enabled {
            // What came due while it was off is not made up.
            lock(&self.marks).set_handled(id, Local::now());
            self.wake.notify_one();
        }
        Ok(task)
    }

    /// Takes back every message a schedule sent an agent that has not been answered yet: those
    /// of the schedules `of` picks, stored tasks and `[[schedules]]` entries alike.
    pub(crate) fn withdraw_messages(&self, daemon: &DaemonState, of: impl Fn(&str) -> bool) {
        for session in daemon.project_agents().all_agent_sessions() {
            for message in session.queue(None).unwrap_or_default() {
                let task = message.sender.as_deref().and_then(|s| {
                    s.strip_prefix(imperium_engine::AGENT_SCHEDULE_SENDER)
                        .or_else(|| s.strip_prefix(CONFIG_SCHEDULE_SENDER))
                });
                if task.is_some_and(&of) {
                    session.withdraw_message(&message.id);
                }
            }
        }
    }

    /// Ends the approval of every stored task for the agent: what the agent may do widened.
    pub(crate) fn unapprove_agent_tasks(&self, agent_id: &str) {
        if let Err(error) = self.tasks.unapprove_agent(agent_id) {
            tracing::warn!(agent = %agent_id, error = ?error, "schedules of the agent stay approved");
        }
    }

    /// The agent the stored task `id` is for, if it is for one.
    pub(crate) fn task_agent(&self, id: &str) -> Option<String> {
        self.tasks.get(id).and_then(|task| task.to_agent)
    }

    pub(crate) fn delete_task(
        &self,
        daemon: &DaemonState,
        id: &str,
        proposal: bool,
    ) -> Result<(), TaskError> {
        self.refuse_config(daemon, id)?;
        // A change of an agent's ends the approval, so a task that has run could otherwise be
        // unapproved and then removed by a proposal, its run history with no task.
        if proposal && !lock(&self.log).newest(Some(id), 1).is_empty() {
            return Err(TaskError::Proposal("delete a task that has run"));
        }
        self.tasks.delete(id, proposal)?;
        self.withdraw_messages(daemon, |task| task == id);
        self.withdraw_card(daemon, id, "the schedule was deleted");
        Ok(())
    }

    /// Refuses `id` when it is a `[[schedules]]` entry, which only its file changes.
    fn refuse_config(&self, daemon: &DaemonState, id: &str) -> Result<(), TaskError> {
        if self.entries.iter().any(|entry| entry.settings.id == id) {
            return Err(TaskError::Config {
                id: id.to_string(),
                file: daemon.paths().user_config_file().display().to_string(),
            });
        }
        Ok(())
    }

    /// Starts a schedule now, whatever the load; a run waiting for a quiet machine is released
    /// instead. False when it is already running and does not allow overlap. One that may not
    /// start is refused with the reason, and recorded as skipped.
    pub fn run_now(self: &Arc<Self>, daemon: &Arc<DaemonState>, id: &str) -> Result<bool, String> {
        let Some(entry) = self
            .entries
            .iter()
            .position(|entry| entry.settings.id == id)
        else {
            return self.run_task_now(daemon, id);
        };
        if let Err(reason) = self.approvals.may_start(&self.entries[entry].settings) {
            self.skip(daemon, id, "run_now", Local::now(), &reason.to_string());
            return Err(format!("{id} is {reason}"));
        }
        if let Some(waiting) = lock(&self.deferred).values().find(|run| run.id == id) {
            waiting.run_now.release();
            return Ok(true);
        }
        Ok(self.spawn_run(daemon, entry, true))
    }

    /// Records and announces a start that was refused, or a missed one that is not made up.
    fn skip(
        &self,
        daemon: &DaemonState,
        id: &str,
        trigger: &str,
        due: DateTime<Local>,
        reason: &str,
    ) {
        let number = lock(&self.marks).next_run(id);
        let mut run = Run::new(format!("{id}-{number}"), id, trigger, due, "skipped");
        run.reason = Some(reason.to_string());
        run.end = Some(Local::now());
        let run_id = run.run_id.clone();
        lock(&self.log).add(run);
        announce(daemon, id, &run_id, "skipped", None, reason.to_string());
    }

    /// Ends a run that is going or waiting. False when there is no such run.
    pub(crate) fn stop_run(&self, run_id: &str) -> bool {
        let active = lock(&self.active);
        let found = active.get(run_id);
        if let Some(run) = found {
            run.stop.notify_one();
        }
        found.is_some()
    }

    /// Lets a test stand in for the measurement run: the shipped list is empty.
    #[cfg(feature = "testing")]
    pub fn measure_classifier_for_test(&self, model: &str) {
        lock(&self.measured).push(model.to_string());
    }

    /// Whether every schedule is paused.
    pub(crate) fn paused(&self) -> bool {
        // A flag that cannot be looked at counts as set: nothing starts in doubt.
        self.pause_flag.try_exists().unwrap_or(true)
    }

    /// Engages or lifts the kill switch. Engaging ends every run going or waiting; how many.
    pub(crate) fn pause(&self, engaged: bool) -> std::io::Result<u32> {
        if !engaged {
            return match std::fs::remove_file(&self.pause_flag) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(0),
            };
        }
        // The flag first: a run that starts from here on finds it.
        if let Some(folder) = self.pause_flag.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let written = std::fs::write(&self.pause_flag, b"");
        let active = lock(&self.active);
        for run in active.values() {
            run.stop.notify_one();
        }
        written.map(|()| active.len() as u32)
    }

    /// Whether the run whose session is `session_id` has spent its `budget`.
    pub(crate) fn over_budget(&self, session_id: &str) -> bool {
        lock(&self.spending)
            .get(session_id)
            .is_some_and(|budget| budget.spent())
    }

    /// Counts a model call against the run whose session is `session_id`, if it is one.
    pub(crate) fn spend(&self, session_id: &str, tokens: u64, cost_usd: f64) {
        if let Some(budget) = lock(&self.spending).get(session_id) {
            budget.add(tokens, cost_usd);
        }
    }

    /// Past runs, newest first.
    pub(crate) fn history(&self, id: Option<&str>, limit: usize) -> Vec<ScheduleRunRecord> {
        lock(&self.log)
            .newest(id, limit)
            .iter()
            .map(Run::shown)
            .collect()
    }

    /// Whether a run is going now (one still waiting for a quiet machine is not).
    pub(crate) fn run_going(&self) -> bool {
        let active = lock(&self.active);
        let deferred = lock(&self.deferred);
        active.keys().any(|run_id| !deferred.contains_key(run_id))
    }

    /// The user's approval of `id`, for the fields that `hash` stands for: refused when they are
    /// not the current ones. Answers with those fields.
    pub(crate) fn approve(
        &self,
        daemon: &DaemonState,
        id: &str,
        hash: &str,
    ) -> Result<ScheduleTask, TaskError> {
        let task = match self.entries.iter().find(|entry| entry.settings.id == id) {
            Some(entry) => {
                if gate::entry_hash(&entry.settings).as_deref() != Some(hash) {
                    return Err(store::changed());
                }
                self.approvals.record(id, hash).map_err(TaskError::Save)?;
                ScheduleTask {
                    approved_hash: Some(hash.to_string()),
                    ..gate::entry_task(&entry.settings)
                }
            }
            None => {
                // The package as it is now: one that changed since the user read the task
                // changes its hash, and the approval is asked for again.
                if let Some(task) = self.tasks.get(id)
                    && let Some(workflow) = &task.workflow
                {
                    let current = package_hash(daemon, &workflow.name, &task.environment);
                    self.tasks.pin(id, current)?;
                }
                self.tasks.approve(id, hash)?
            }
        };
        self.withdraw_card(daemon, id, "the schedule was approved");
        Ok(task)
    }

    fn withdraw_card(&self, daemon: &DaemonState, id: &str, reason: &str) {
        if let Some(card) = lock(&self.cards).remove(id) {
            daemon.approvals().withdraw(daemon, card, reason);
        }
    }

    /// Replaces the approval-queue card of `id`: one that shows what it would run and approves
    /// exactly that, or none when it is approved or gone. Cards live in memory only, so they are
    /// made again at every start.
    fn ask_approval(self: &Arc<Self>, daemon: &Arc<DaemonState>, id: &str) {
        self.withdraw_card(daemon, id, "the schedule changed");
        let entry = self.entries.iter().find(|entry| entry.settings.id == id);
        let unapproved = match entry {
            Some(entry) => self
                .approvals
                .may_start(&entry.settings)
                .err()
                .and_then(|_| {
                    Some((
                        gate::entry_hash(&entry.settings)?,
                        gate::entry_fields(&entry.settings)?,
                    ))
                }),
            None => self.tasks.get(id).and_then(|task| {
                gate::may_start(&task)
                    .err()
                    .map(|_| (gate::task_hash(&task), gate::run_fields(&task)))
            }),
        };
        let Some((hash, fields)) = unapproved else {
            return;
        };
        let summary = format!("Approve the schedule {id} so it may start? It would run: {fields}");
        let (card, answer) = daemon
            .approvals()
            .request_with_id(daemon, APPROVAL_KIND, summary);
        lock(&self.cards).insert(id.to_string(), card);
        let (scheduler, daemon, id) = (Arc::clone(self), Arc::downgrade(daemon), id.to_string());
        tokio::spawn(async move {
            if answer.await != Ok(true) {
                return;
            }
            let Some(daemon) = daemon.upgrade() else {
                return;
            };
            if let Err(error) = scheduler.approve(&daemon, &id, &hash) {
                tracing::warn!(schedule = %id, %error, "could not approve the schedule");
            }
        });
    }

    /// Marks a run of `id` as waiting for a quiet machine, if the schedule asks for one
    /// (`quiet`) and the machine is not quiet. Called with `deferred` locked, so a tick that
    /// comes due meanwhile sees the waiting run.
    fn defer(
        &self,
        daemon: &DaemonState,
        id: &str,
        run_id: &str,
        quiet: Option<Option<Duration>>,
        deferred: &mut HashMap<String, Deferred>,
    ) -> Option<Wait> {
        let limit = quiet?;
        let view = daemon.load_view();
        if view.level() == Load::Quiet {
            return None;
        }
        let run_now = Arc::new(RunNow::default());
        let reason = match limit {
            Some(limit) => format!(
                "waiting for a quiet machine (it is {}; runs anyway after {} min)",
                view.level().label(),
                limit.as_secs().div_ceil(60)
            ),
            None => format!(
                "waiting for a quiet machine (it is {})",
                view.level().label()
            ),
        };
        deferred.insert(
            run_id.to_string(),
            Deferred {
                id: id.to_string(),
                reason: reason.clone(),
                run_now: Arc::clone(&run_now),
            },
        );
        Some(Wait {
            view,
            run_now,
            limit,
            reason,
        })
    }

    /// Runs the schedule at `index`. A `manual` run (a person asked for it) does not wait for a
    /// quiet machine. False when the run is skipped: one is still going and overlap is not
    /// allowed, or (for a run that is not manual) one is already waiting for a quiet machine,
    /// which this tick then joins.
    fn spawn_run(self: &Arc<Self>, daemon: &Arc<DaemonState>, index: usize, manual: bool) -> bool {
        let entry = &self.entries[index];
        let id = entry.settings.id.clone();
        let trigger = if manual { "run_now" } else { "schedule" };
        let due = Local::now();
        if let Err(reason) = self.approvals.may_start(&entry.settings) {
            self.skip(daemon, &id, trigger, due, &reason.to_string());
            return false;
        }
        self.launch(
            daemon,
            Launch {
                job: Job::Entry(index),
                id,
                trigger,
                dues: vec![due],
                manual,
                overlap: entry.allow_overlap,
                quiet: entry.quiet,
                jitter: Duration::ZERO,
            },
        )
    }

    /// Starts the runs of `launch`, one after another. False when none is started, for the
    /// reasons [`Scheduler::spawn_run`] gives.
    fn launch(self: &Arc<Self>, daemon: &Arc<DaemonState>, launch: Launch) -> bool {
        if self.paused() {
            // Recorded, and not caught up after the resume.
            for due in &launch.dues {
                self.skip(daemon, &launch.id, launch.trigger, *due, "paused");
            }
            return false;
        }
        let stop = Arc::new(Notify::new());
        let (run_id, wait) = {
            let mut active = lock(&self.active);
            let mut deferred = lock(&self.deferred);
            if !launch.manual && deferred.values().any(|run| run.id == launch.id) {
                return false;
            }
            if !launch.overlap && active.values().any(|run| run.id == launch.id) {
                return false;
            }
            let number = lock(&self.marks).next_run(&launch.id);
            let run_id = format!("{}-{number}", launch.id);
            active.insert(
                run_id.clone(),
                Active {
                    id: launch.id.clone(),
                    stop: Arc::clone(&stop),
                },
            );
            let wait = if launch.manual {
                None
            } else {
                self.defer(daemon, &launch.id, &run_id, launch.quiet, &mut deferred)
            };
            (run_id, wait)
        };
        let scheduler = Arc::clone(self);
        let daemon = Arc::clone(daemon);
        let status = if wait.is_some() {
            "deferred"
        } else {
            "started"
        };
        let due = launch.dues.first().copied().unwrap_or_else(Local::now);
        let first = Run::new(run_id, &launch.id, launch.trigger, due, status);
        lock(&self.log).add(first.clone());
        tokio::spawn(async move { scheduler.drive(&daemon, launch, first, stop, wait).await });
        true
    }

    async fn drive(
        self: Arc<Self>,
        daemon: &Arc<DaemonState>,
        launch: Launch,
        first: Run,
        stop: Arc<Notify>,
        wait: Option<Wait>,
    ) {
        let id = launch.id.clone();
        let mut run_id = first.run_id.clone();
        let mut wait = wait;
        for (index, due) in launch.dues.iter().copied().enumerate() {
            if index > 0 {
                run_id = self.next_in_line(&launch, &run_id, &stop, due);
            }
            let slot = SessionSlot::default();
            let waiting = wait.take();
            let limit = self.max_defer(&launch);
            let work = async {
                // After `max_defer`, or when a person runs it now, the run goes ahead whatever
                // the load, and the session it starts does not give way again.
                let (run_now, person) = match waiting {
                    Some(wait) => {
                        announce(daemon, &id, &run_id, "deferred", None, wait.reason);
                        let waited = wait_for_quiet(&*wait.view, &wait.run_now, wait.limit).await;
                        lock(&self.deferred).remove(&run_id);
                        tracing::info!(schedule = %id, ?waited, "run no longer deferred");
                        let person = waited == Waited::RunNow;
                        (waited != Waited::Quiet, person)
                    }
                    None => (launch.manual, launch.manual),
                };
                if index == 0 && !launch.manual && !launch.jitter.is_zero() {
                    let mut random = [0u8; 8];
                    // Without randomness there is no delay.
                    let _ = getrandom::fill(&mut random);
                    let random = u64::from_le_bytes(random);
                    tokio::time::sleep(jittered(launch.jitter, random)).await;
                }
                let ask = admit::Ask {
                    id: &id,
                    run_id: &run_id,
                    person,
                    limit,
                    local: self.uses_local_model(daemon, &launch.job),
                };
                let admitted = self.admit(daemon, ask).await;
                self.switch_off_spent(daemon, &launch);
                let admitted = match admitted {
                    Ok(admitted) => admitted,
                    Err(reason) => {
                        return Outcome {
                            reason: Some(reason.clone()),
                            ..Outcome::new("skipped", reason)
                        };
                    }
                };
                lock(&self.log).change(&run_id, |run| {
                    run.status = "started".into();
                    run.start = Some(Local::now());
                });
                announce(daemon, &id, &run_id, "started", None, String::new());
                // Released from any wait by a person: the session does not give way again.
                let run_now = run_now || admitted.released;
                match &launch.job {
                    Job::Entry(entry) => {
                        let settings = &self.entries[*entry].settings;
                        run(daemon, settings, &run_id, run_now, &slot).await
                    }
                    Job::Task(task) => self.run_task(daemon, task, &run_id, run_now, &slot).await,
                }
            };
            let outcome = tokio::select! {
                biased;
                () = stop.notified() => None,
                outcome = work => Some(outcome),
            };
            let stopped = outcome.is_none();
            if stopped {
                self.switch_off_spent(daemon, &launch);
            }
            let outcome = outcome.unwrap_or_else(|| {
                lock(&self.deferred).remove(&run_id);
                if let Some(session) = lock(&slot).as_ref() {
                    session.stop();
                }
                Outcome::new("stopped", String::new())
            });
            let session_id = outcome
                .session_id
                .or_else(|| lock(&slot).as_ref().map(|session| session.id().to_string()));
            let (status, summary) = (outcome.status, outcome.summary);
            lock(&self.log).change(&run_id, |run| {
                run.status = status.into();
                run.end = Some(Local::now());
                run.session_id = session_id.clone();
                run.summary = summary.clone();
                run.reason = outcome.reason;
                run.tokens = outcome.tokens;
                run.outcome = outcome.delivery;
                run.cost = outcome.cost;
                run.outcome = outcome.delivery;
            });
            // The slot is freed before the event, so whoever hears it can start the next run.
            if stopped || index + 1 == launch.dues.len() {
                lock(&self.active).remove(&run_id);
            }
            announce(daemon, &id, &run_id, status, session_id, summary.clone());
            self.notify(&launch, status, &summary);
            if stopped {
                break;
            }
        }
        self.wake.notify_one();
    }

    /// How long a run of `launch` may be held back before it is skipped.
    fn max_defer(&self, launch: &Launch) -> Duration {
        let text = match &launch.job {
            Job::Entry(entry) => self.entries[*entry].settings.max_defer.as_deref(),
            Job::Task(task) => task.max_defer.as_deref(),
        };
        text.and_then(|text| parse_duration(text).ok())
            .unwrap_or(DEFAULT_MAX_DEFER)
    }

    /// Whether a run of `job` asks a local model for anything. A model that cannot be resolved
    /// does not run, so it counts as none.
    fn uses_local_model(&self, daemon: &DaemonState, job: &Job) -> bool {
        let model = match job {
            Job::Entry(entry) => {
                let action = &self.entries[*entry].settings.action;
                if action.prompt.is_none() {
                    return false;
                }
                action.model.as_deref()
            }
            Job::Task(task) => task.model.as_deref(),
        };
        daemon.resolve_model(model).is_ok_and(|model| model.local)
    }

    /// The record and the slot of the run that follows `done` in a catch-up.
    fn next_in_line(
        &self,
        launch: &Launch,
        done: &str,
        stop: &Arc<Notify>,
        due: DateTime<Local>,
    ) -> String {
        let number = lock(&self.marks).next_run(&launch.id);
        let run_id = format!("{}-{number}", launch.id);
        let mut active = lock(&self.active);
        active.remove(done);
        active.insert(
            run_id.clone(),
            Active {
                id: launch.id.clone(),
                stop: Arc::clone(stop),
            },
        );
        drop(active);
        let run = Run::new(run_id.clone(), &launch.id, launch.trigger, due, "started");
        lock(&self.log).add(run);
        run_id
    }

    /// A system notification, when the schedule asks for one.
    fn notify(&self, launch: &Launch, status: &str, summary: &str) {
        let (os, failure_only) = match &launch.job {
            Job::Entry(entry) => {
                let targets = &self.entries[*entry].settings.notify;
                (
                    targets.iter().any(|target| target == "os"),
                    targets.iter().any(|target| target == "failure_only"),
                )
            }
            Job::Task(task) => (
                task.notify.contains(&ScheduleNotify::Os),
                task.notify.contains(&ScheduleNotify::FailureOnly),
            ),
        };
        if wants_notification(os, failure_only, status) {
            notify_os(&launch.id, status, summary);
        }
    }
}

fn wants_notification(os: bool, failure_only: bool, status: &str) -> bool {
    os && !(failure_only && status == "completed")
}

fn shown_outcome(outcome: RunOutcome) -> ScheduleOutcome {
    match outcome {
        RunOutcome::Delivered => ScheduleOutcome::Delivered,
        RunOutcome::Held => ScheduleOutcome::Held,
        RunOutcome::NotDelivered => ScheduleOutcome::NotDelivered,
    }
}

/// Fires schedules as they come due.
async fn run_loop(scheduler: Arc<Scheduler>, daemon: std::sync::Weak<DaemonState>) {
    loop {
        let Some(daemon) = daemon.upgrade() else {
            return;
        };
        let now = Local::now();
        let mut soonest = now + chrono::Duration::from_std(MAX_SLEEP).unwrap_or_default();
        let due: Vec<usize> = {
            let mut next = lock(&scheduler.next);
            scheduler
                .entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| {
                    let slot = next.get_mut(&entry.settings.id)?;
                    let at = (*slot)?;
                    if at > now {
                        soonest = soonest.min(at);
                        return None;
                    }
                    *slot = entry.trigger.as_ref().ok()?.next_after(now);
                    Some(index)
                })
                .collect()
        };
        for index in due {
            if !scheduler.spawn_run(&daemon, index, false) {
                tracing::info!(schedule = %scheduler.entries[index].settings.id, "previous run still going or waiting for a quiet machine; skipped");
            }
        }
        if let Some(next) = scheduler.tick_tasks(&daemon) {
            soonest = soonest.min(next);
        }
        drop(daemon);
        let wait = (soonest - Local::now()).to_std().unwrap_or(Duration::ZERO);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = scheduler.wake.notified() => {}
        }
    }
}

/// Runs a `[[schedules]]` entry's action.
async fn run(
    daemon: &Arc<DaemonState>,
    settings: &ScheduleSettings,
    run_id: &str,
    run_now: bool,
    slot: &SessionSlot,
) -> Outcome {
    let mut delivery = None;
    let (ok, summary, session_id) =
        act(daemon, settings, run_id, run_now, slot, &mut delivery).await;
    let status = if ok { "completed" } else { "failed" };
    Outcome {
        session_id,
        delivery,
        ..Outcome::new(status, summary)
    }
}

/// `(ok, summary, session id)`; `delivery` is where a message to an agent went.
async fn act(
    daemon: &Arc<DaemonState>,
    settings: &ScheduleSettings,
    run_id: &str,
    run_now: bool,
    slot: &SessionSlot,
    delivery: &mut Option<RunOutcome>,
) -> (bool, String, Option<String>) {
    let action = &settings.action;
    let timeout = action
        .timeout_s
        .map_or(DEFAULT_TIMEOUT, Duration::from_secs);
    // An environment-bound schedule works in the environment, found by id or name when it runs,
    // so renaming it or deleting it is noticed.
    let environment = match &action.environment {
        Some(reference) => match daemon.environments().find(reference) {
            Ok(env) => Some(env),
            Err(error) => return (false, error.to_string(), None),
        },
        None => None,
    };
    let project = action.project.display().to_string();
    if let Some(message) = &action.agent {
        let text = format!("Schedule {} fired: {message}", settings.id);
        let sender = format!("{CONFIG_SCHEDULE_SENDER}{}", settings.id);
        if let Some(env) = &environment {
            let told = daemon.tell_environment_agents_from(
                &env.id,
                action.to_agent.as_deref(),
                &text,
                &sender,
            );
            *delivery = Some(told.outcome());
            return if told.taken() > 0 {
                (
                    true,
                    {
                        let note = crate::project_agent::delivery_note(
                            daemon,
                            env,
                            action.to_agent.as_deref(),
                            told.taken(),
                        );
                        if told.held > 0 {
                            note.replacen("delivered to", "held for a stopped agent; reached", 1)
                        } else {
                            note
                        }
                    },
                    None,
                )
            } else if told.refused > 0 {
                (
                    false,
                    format!(
                        "not delivered: the queue of {} agent(s) of {} is full or closed \
                          ({} messages may wait)",
                        told.refused,
                        env.name,
                        crate::state::AGENT_QUEUE_LIMIT
                    ),
                    None,
                )
            } else {
                (
                    false,
                    format!(
                        "{} has no running agent to tell (add one with `imperium env agent add`, \
                         or set agent = true on a [[projects]] entry with this environment)",
                        env.name
                    ),
                    None,
                )
            };
        }
        let agent = daemon.project_agents().get(&action.project);
        let sent = agent
            .as_deref()
            .and_then(|agent| daemon.send_unattended(agent, text, &sender));
        *delivery = Some(sent.unwrap_or(RunOutcome::NotDelivered));
        return match sent {
            Some(RunOutcome::Held) => (true, "held for the stopped project agent".into(), None),
            Some(_) => (true, "delivered to the project agent".into(), None),
            None if agent.is_some() => (
                false,
                format!(
                    "not delivered: the project agent's queue is full or closed ({} messages \
                     may wait)",
                    crate::state::AGENT_QUEUE_LIMIT
                ),
                None,
            ),
            None => (
                false,
                format!(
                    "{project} has no running project agent (set agent = true under [[projects]])"
                ),
                None,
            ),
        };
    }
    if let Some(command) = &action.command {
        let dir = match &environment {
            Some(env) => match env.folders.first() {
                Some(folder) if !env.runtime.is_remote() => PathBuf::from(folder),
                _ => {
                    return (
                        false,
                        format!(
                            "{} has no folder on this machine to run a command in",
                            env.name
                        ),
                        None,
                    );
                }
            },
            None => action.project.clone(),
        };
        let environment = environment.as_ref().map(|env| env.id.clone());
        return match run_command(command, &dir, environment, timeout).await {
            Ok((ok, output)) => (ok, output, None),
            Err(error) => (false, error, None),
        };
    }
    if let Some(workflow) = &action.workflow {
        let Some(env) = &environment else {
            return (false, "a workflow needs an environment".into(), None);
        };
        // The entry's approval does not cover a package's source, so only the user's own and
        // the shipped ones run: a project's copy could change under it.
        let own = daemon.workflow_package_hash(&workflow.name, None);
        if own.is_err() || own != daemon.workflow_package_hash(&workflow.name, Some(&env.id)) {
            let why = "a [[schedules]] entry runs a std package or one of your own";
            return (false, why.into(), None);
        }
        let params = WorkflowsRunParams {
            workflow: workflow.name.clone(),
            args: workflow.args.clone(),
            environment_id: Some(env.id.clone()),
            hosted_strong: workflow.hosted_strong,
            limits: Some(WorkflowLimits {
                limit: None,
                max_agents: workflow.max_agents,
                budget_tokens: None,
                wall_seconds: Some(timeout.as_secs()),
            }),
            ..WorkflowsRunParams::default()
        };
        let options = SessionOptions {
            background: true,
            unattended: true,
            run_now,
            schedule: Some(ScheduleRunRef {
                task_id: settings.id.clone(),
                run_id: run_id.to_string(),
            }),
            ..SessionOptions::default()
        };
        let mut held = None;
        let started = daemon.start_scheduled_workflow(params, options, None, &mut |session| {
            *lock(slot) = Some(Arc::clone(session));
            crate::budgets::check(daemon, session.id(), false).map_err(|stop| stop.message)?;
            held = Some((Arc::clone(session), session.subscribe()));
            Ok(())
        });
        let (session, events) = match (started, held) {
            (Ok(_), Some(held)) => held,
            (Err(error), _) => return (false, truncate(&error.message), None),
            _ => return (false, "the run did not start".into(), None),
        };
        let session_id = Some(session.id().to_string());
        // The entry's time counts from the run's start, not from when it began to wait for a
        // place; the run's own wall limit bounds it from there.
        let status = || {
            daemon
                .workflow_runs
                .run(session.id(), None)
                .map(|run| run.status)
        };
        while status() == Some(WorkflowStatus::Queued) && !session.is_stopped() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let ended = daemon.wait_for_turn(&session, events, timeout).await;
        run_over(daemon, &session, false);
        return match ended {
            Ok(reply) => (true, truncate(&reply), session_id),
            Err(message) => {
                daemon.end_workflow(&session, WorkflowStatus::Stopped);
                (false, truncate(&message), session_id)
            }
        };
    }
    let prompt = action.prompt.clone().unwrap_or_default();
    let options = SessionOptions {
        background: true,
        run_now,
        // Makes the session deferrable work of this schedule at the turn gate.
        schedule: Some(ScheduleRunRef {
            task_id: settings.id.clone(),
            run_id: run_id.to_string(),
        }),
        ..SessionOptions::default()
    };
    let created = match &environment {
        Some(env) => daemon.create_in_environment(&env.id, action.model.as_deref(), options),
        None => daemon.create_session_with(&project, action.model.as_deref(), options),
    };
    let (session, events) = match created {
        Ok(created) => created,
        Err(error) => return (false, truncate(&error.to_string()), None),
    };
    *lock(slot) = Some(Arc::clone(&session));
    // Nothing that holds this turn outlives the daemon.
    session.keep_turns(false);
    let session_id = Some(session.id().to_string());
    if let Err(stop) = crate::budgets::check(daemon, session.id(), false) {
        return (false, truncate(&stop.message), session_id);
    }
    if session.send(prompt).is_err() {
        let summary = "the session closed before it started".into();
        return (false, summary, session_id);
    }
    let mut failed = false;
    let ended = daemon
        .wait_for_turn_watched(&session, events, timeout, true, |root, event| {
            failed |= root && matches!(event, SessionEvent::TurnFailed { .. });
        })
        .await;
    let result = match ended {
        Ok(reply) => (true, truncate(&reply), session_id),
        Err(message) => {
            // A turn that failed is over already. Anything else leaves it going, and nothing of
            // a run that is over goes on, least of all where no stop reaches it.
            if !failed {
                session.stop();
            }
            (false, truncate(&message), session_id)
        }
    };
    run_over(daemon, &session, true);
    result
}

/// The sender prefix of a `[[schedules]]` entry's message to a persistent agent.
const CONFIG_SCHEDULE_SENDER: &str = "schedule:";

/// Notes that a scheduled run is over: its budget and stop ended with it, so what the user does
/// in the session afterwards is kept across restarts like any other turn. `keep` turns keeping
/// back on, which a workflow's session never has.
fn run_over(daemon: &DaemonState, session: &Session, keep: bool) {
    if keep {
        session.keep_turns(true);
    }
    daemon.update_session_marks(session.id(), |marks| marks.schedule_over = Some(true));
}

async fn run_command(
    command: &str,
    project: &Path,
    environment: Option<String>,
    timeout: Duration,
) -> Result<(bool, String), String> {
    imperium_tools::check_host_command(command).map_err(|error| error.to_string())?;
    let mut process = imperium_tools::shell(command);
    process.current_dir(project);
    // A scheduled command runs under the command caps like an agent's, with no session; in an
    // environment, under the environment's own command cap.
    let scope = imperium_tools::CapScope {
        session: None,
        environment,
        server: None,
    };
    let spec =
        imperium_tools::RunSpec::new(imperium_tools::CapClass::Command, command, &scope, None);
    let output = imperium_tools::run_capped(process, spec, None, timeout)
        .await
        .map_err(|error| match error {
            imperium_tools::ToolError::Timeout(secs) => format!("timed out after {secs} s"),
            other => other.to_string(),
        })?;
    // What it left running keeps going in its unit, capped; a scheduled run has no session to
    // end it with, so it is stopped now.
    if let Some(left) = &output.lingering {
        left.stop();
    }
    let success = output.limited.is_none() && output.code == Some(0);
    let text = format!(
        "{}{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        output
            .limited
            .as_deref()
            .map(|limited| format!("\nstopped: {limited}"))
            .unwrap_or_default()
    );
    // Keep the end, where results and errors usually are.
    let tail: String = text
        .trim()
        .chars()
        .rev()
        .take(SUMMARY_CHARS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Ok((success, tail))
}

fn truncate(text: &str) -> String {
    text.chars().take(SUMMARY_CHARS).collect()
}

fn announce(
    daemon: &DaemonState,
    id: &str,
    run_id: &str,
    status: &str,
    session_id: Option<String>,
    summary: String,
) {
    daemon.announce(
        SCHEDULE_EVENT,
        ScheduleEventParams {
            schedule_id: id.to_string(),
            status: status.to_string(),
            session_id,
            summary,
            run_id: Some(run_id.to_string()),
        },
    );
}

/// A system notification; failures (no notification service) are logged, not fatal.
fn notify_os(id: &str, status: &str, summary: &str) {
    let title = format!("Imperium: {id} {status}");
    let body = summary.chars().take(200).collect::<String>();
    tokio::task::spawn_blocking(move || {
        if let Err(error) = notify_rust::Notification::new()
            .summary(&title)
            .body(&body)
            .show()
        {
            tracing::warn!(%error, "could not show a system notification");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ManualLoad;
    use imperium_api::Load;

    /// A daemon whose one schedule only tells a project agent that does not exist, so a run
    /// ends at once without touching a model or a process.
    fn start_daemon(
        schedule: &str,
        load: &Arc<ManualLoad>,
    ) -> (Arc<DaemonState>, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().display().to_string().replace('\\', "/");
        let config = format!(
            r#"
            [models]
            default = "fake:model"
            [endpoints.fake]
            base_url = "http://127.0.0.1:9/v1"
            [memory]
            enabled = false

            [[schedules]]
            id = "report"
            trigger = {{ at = "2099-01-01 00:00" }}
            action = {{ project = "{project}", agent = "ping" }}
            {schedule}
            "#
        );
        let settings = imperium_config::Config::from_layers([
            imperium_config::Layer::defaults(),
            imperium_config::Layer::new(
                imperium_config::Source::User("test".into()),
                config.parse().unwrap(),
            ),
        ])
        .settings()
        .unwrap();
        let daemon = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
        daemon.use_load_view(load.clone());
        (daemon, home)
    }

    fn row(scheduler: &Scheduler) -> ScheduleRow {
        scheduler.list().schedules.remove(0)
    }

    async fn minutes(count: u64) {
        tokio::time::sleep(Duration::from_secs(count * 60)).await;
    }

    #[tokio::test]
    async fn a_stopped_run_is_recorded_stopped_at_once() {
        let load = ManualLoad::new(Load::Busy);
        let (daemon, _home) = start_daemon("conditions = { when_quiet = true }", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        let run_id = scheduler.history(Some("report"), 1)[0].run_id.clone();
        assert!(!scheduler.stop_run("no-such-run"));
        assert!(scheduler.stop_run(&run_id));
        tokio::time::timeout(Duration::from_secs(5), async {
            while scheduler.history(Some("report"), 1)[0].status != "stopped" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("stopped within 5 s");
        assert!(!row(&scheduler).running);
    }

    #[test]
    fn a_completed_run_is_not_announced_to_the_system_under_failure_only() {
        assert!(wants_notification(true, false, "completed"));
        assert!(!wants_notification(true, true, "completed"));
        for status in ["failed", "budget_exceeded"] {
            assert!(wants_notification(true, true, status));
        }
        assert!(!wants_notification(false, false, "failed"));
    }

    #[test]
    fn an_old_client_reads_the_events_of_a_run() {
        #[derive(serde::Deserialize)]
        struct Old {
            schedule_id: String,
            status: String,
        }
        for status in imperium_protocol::methods::SCHEDULE_RUN_STATUSES {
            let event = serde_json::to_value(ScheduleEventParams {
                schedule_id: "report".into(),
                status: status.into(),
                run_id: Some("report-1".into()),
                session_id: None,
                summary: String::new(),
            })
            .unwrap();
            let old: Old = serde_json::from_value(event).unwrap();
            assert_eq!(
                (old.schedule_id.as_str(), old.status.as_str()),
                ("report", status)
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_deferral_waits_while_busy_and_runs_when_quiet() {
        let load = ManualLoad::new(Load::Busy);
        let (daemon, _home) = start_daemon("prefer_quiet = true", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        minutes(20).await;
        let waiting = row(&scheduler);
        assert!(waiting.running && waiting.last_run.is_none());
        assert!(
            waiting
                .deferred
                .as_deref()
                .is_some_and(|reason| reason.contains("quiet") && reason.contains("busy")),
            "{waiting:?}"
        );
        // Saturated is no better than busy.
        load.set(Load::Saturated);
        minutes(20).await;
        assert!(row(&scheduler).deferred.is_some());
        load.set(Load::Quiet);
        minutes(1).await;
        let ran = row(&scheduler);
        assert!(ran.deferred.is_none() && !ran.running);
        assert!(ran.last_run.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_deferral_runs_anyway_after_max_defer() {
        let load = ManualLoad::new(Load::Busy);
        let (daemon, _home) = start_daemon("prefer_quiet = true\nmax_defer = \"30m\"", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        minutes(29).await;
        assert!(row(&scheduler).deferred.is_some(), "still within max_defer");
        minutes(2).await;
        let ran = row(&scheduler);
        assert!(ran.deferred.is_none() && ran.last_run.is_some(), "{ran:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_deferral_for_a_condition_never_gives_up_but_a_person_can_run_it() {
        let load = ManualLoad::new(Load::Busy);
        let (daemon, _home) = start_daemon("conditions = { when_quiet = true }", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        minutes(10 * 60).await;
        assert!(row(&scheduler).deferred.is_some(), "no time limit");
        // "Run now" releases the waiting run instead of starting a second one.
        assert_eq!(scheduler.run_now(&daemon, "report"), Ok(true));
        minutes(1).await;
        let ran = row(&scheduler);
        assert!(ran.deferred.is_none() && ran.last_run.is_some(), "{ran:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_deferral_with_overlap_allowed_joins_ticks_to_the_waiting_run() {
        let load = ManualLoad::new(Load::Busy);
        let (daemon, _home) = start_daemon(
            "prefer_quiet = true
overlap = \"allow\"",
            &load,
        );
        let mut announcements = daemon.announcements();
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        for _ in 0..3 {
            minutes(5).await;
            assert!(
                !scheduler.spawn_run(&daemon, 0, false),
                "joins the waiting run"
            );
        }
        assert!(row(&scheduler).deferred.is_some());
        load.set(Load::Quiet);
        minutes(1).await;
        let ran = row(&scheduler);
        assert!(
            ran.deferred.is_none() && !ran.running && ran.last_run.is_some(),
            "{ran:?}"
        );
        let mut started = 0;
        while let Ok(notification) = announcements.try_recv() {
            if notification.method == SCHEDULE_EVENT && notification.params["status"] == "started" {
                started += 1;
            }
        }
        assert_eq!(started, 1, "one run, not one per tick");
        // Once nothing waits, the next tick starts a run again.
        assert!(scheduler.spawn_run(&daemon, 0, false));
    }

    #[tokio::test(start_paused = true)]
    async fn quiet_deferral_is_off_unless_asked_for_and_skipped_when_already_quiet() {
        let load = ManualLoad::new(Load::Busy);
        let (daemon, _home) = start_daemon("", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        minutes(1).await;
        assert!(row(&scheduler).last_run.is_some(), "no preference: it runs");

        let load = ManualLoad::new(Load::Quiet);
        let (daemon, _home) = start_daemon("prefer_quiet = true", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        minutes(1).await;
        assert!(row(&scheduler).last_run.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn do_not_disturb_defers_a_due_run_then_skips_it() {
        let load = ManualLoad::new(Load::Quiet);
        let (daemon, _home) = start_daemon("max_defer = \"1m\"\n[scheduler]\ndnd = true", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(row(&scheduler).deferred.as_deref(), Some(admit::DND));
        minutes(2).await;
        assert_eq!(row(&scheduler).deferred, None);
        let run = &scheduler.history(Some("report"), 1)[0];
        assert_eq!(run.status, "skipped");
        assert_eq!(run.reason.as_deref(), Some(admit::DND));
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_persons_run_now_overrides_do_not_disturb() {
        let load = ManualLoad::new(Load::Quiet);
        let (daemon, _home) = start_daemon("[scheduler]\ndnd = true", &load);
        let scheduler = Scheduler::start(&daemon);
        assert!(scheduler.spawn_run(&daemon, 0, false));
        minutes(1).await;
        assert!(row(&scheduler).deferred.is_some());
        assert_eq!(scheduler.run_now(&daemon, "report"), Ok(true));
        minutes(1).await;
        assert_eq!(row(&scheduler).deferred, None);
        assert_ne!(scheduler.history(Some("report"), 1)[0].status, "skipped");
    }

    #[tokio::test]
    async fn a_held_run_does_not_hide_another_run_of_its_schedule() {
        let load = ManualLoad::new(Load::Quiet);
        let (daemon, _home) = start_daemon("overlap = \"allow\"", &load);
        let scheduler = Scheduler::start(&daemon);
        for run in ["report-1", "report-2"] {
            let active = Active {
                id: "report".into(),
                stop: Arc::default(),
            };
            lock(&scheduler.active).insert(run.into(), active);
        }
        let held = Deferred {
            id: "report".into(),
            reason: admit::DND.into(),
            run_now: Arc::default(),
        };
        lock(&scheduler.deferred).insert("report-2".into(), held);
        assert!(scheduler.run_going(), "run 1 works while run 2 waits");
        lock(&scheduler.active).remove("report-1");
        assert!(!scheduler.run_going(), "a held run is not going");
        assert_eq!(row(&scheduler).deferred.as_deref(), Some(admit::DND));
    }
}
