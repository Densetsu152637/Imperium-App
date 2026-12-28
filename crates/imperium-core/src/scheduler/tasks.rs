//! Starting stored tasks: their triggers, what was missed, and the session a run is.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local};
use imperium_api::PermissionMode;
use imperium_automation::{
    Catchup, Cron, RunOutcome, Timed, Trigger, catch_up, due_between, next_of, parse_duration, zone,
};
use imperium_engine::Session;
use imperium_engine::scheduled::ScheduledRun;
use imperium_protocol::methods::{
    ScheduleMissed, ScheduleOverlap, SchedulePermission, ScheduleRunRef, ScheduleTask,
    ScheduleTrigger, WorkflowLimits, WorkflowStatus, WorkflowsRunParams,
};
use imperium_protocol::session::{SessionEvent, SessionStatus, StopCause};

use super::auto::{
    AUTO_UNAVAILABLE, Halt, NOBODY_ANSWERED, Pending, RunBudget, TOO_MANY_DENIALS, Waiting,
    watch_run,
};

use super::{
    DEFAULT_MAX_DEFER, Job, Launch, Outcome, Scheduler, SessionSlot, announce, gate, lock, store,
    truncate,
};
use crate::environments::narrowed_folder;
use crate::{DaemonState, SessionOptions};

const NO_LIMIT: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// The triggers of `task` that come due by themselves (not `on_daemon_start`). One that cannot
/// be read never fires.
fn timed(task: &ScheduleTask) -> Vec<Timed> {
    task.triggers
        .iter()
        .filter_map(|trigger| match trigger {
            ScheduleTrigger::Cron {
                expression,
                tz: Some(tz),
            } => Some(Timed::Zoned(Cron::parse(expression).ok()?, zone(tz).ok()?)),
            ScheduleTrigger::Cron { expression, .. } => {
                Trigger::parse(Some(expression), None, None)
                    .ok()
                    .map(Timed::Local)
            }
            ScheduleTrigger::Every { interval } => Trigger::parse(None, Some(interval), None)
                .ok()
                .map(Timed::Local),
            ScheduleTrigger::At { time } => Trigger::parse(None, None, Some(time))
                .ok()
                .map(Timed::Local),
            ScheduleTrigger::OnDaemonStart => None,
        })
        .collect()
}

/// Whether nothing of `task` can fire again: every trigger is an `at` that has passed.
fn spent(task: &ScheduleTask, now: DateTime<Local>) -> bool {
    task.triggers
        .iter()
        .all(|trigger| matches!(trigger, ScheduleTrigger::At { .. }))
        && next_of(&timed(task), now).is_none()
}

/// Up to when a task seen for the first time counts as dealt with: now, or just before an `at`
/// that already passed, so that it follows `missed` once.
fn first_mark(task: &ScheduleTask, now: DateTime<Local>) -> DateTime<Local> {
    task.triggers
        .iter()
        .filter_map(|trigger| match trigger {
            ScheduleTrigger::At { time } => match Trigger::parse(None, None, Some(time)) {
                Ok(Trigger::At(at)) if at <= now => Some(at - chrono::Duration::seconds(1)),
                _ => None,
            },
            _ => None,
        })
        .min()
        .unwrap_or(now)
}

const PACKAGE_CHANGED: &str =
    "the workflow package changed or was never approved; approve the schedule again";

impl Scheduler {
    pub(super) fn reset_mark(&self, task: &ScheduleTask) {
        lock(&self.marks).set_handled(&task.id, first_mark(task, Local::now()));
    }

    /// When an enabled task that may start comes due next.
    pub(super) fn task_next(&self, task: &ScheduleTask) -> Option<DateTime<Local>> {
        if !task.enabled || gate::may_start(task).is_err() || store::refusal(task).is_some() {
            return None;
        }
        let handled = lock(&self.marks).handled(&task.id)?;
        next_of(&timed(task), handled)
    }

    /// Once per daemon start: the tasks that run then, and a first mark for the new ones.
    pub(super) fn start_tasks(self: &Arc<Self>, daemon: &Arc<DaemonState>) {
        let now = Local::now();
        for task in self.tasks.list() {
            if lock(&self.marks).handled(&task.id).is_none() {
                self.reset_mark(&task);
            }
            if task.enabled && task.triggers.contains(&ScheduleTrigger::OnDaemonStart) {
                self.start_task(daemon, task, "on_daemon_start", vec![now], false);
            }
        }
    }

    /// Deals with what came due since the last tick. Answers with the next due time.
    pub(super) fn tick_tasks(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
    ) -> Option<DateTime<Local>> {
        let now = Local::now();
        let mut soonest: Option<DateTime<Local>> = None;
        for task in self.tasks.list().into_iter().filter(|task| task.enabled) {
            let Some(handled) = lock(&self.marks).handled(&task.id) else {
                self.reset_mark(&task);
                continue;
            };
            let triggers = timed(&task);
            let dues = due_between(&triggers, handled, now);
            let Some(&newest) = dues.last() else {
                let next = next_of(&triggers, handled);
                soonest = [soonest, next].into_iter().flatten().min();
                continue;
            };
            let policy = match task.missed {
                ScheduleMissed::Skip => Catchup::Skip,
                ScheduleMissed::RunOnceOnWake => Catchup::RunOnce,
                ScheduleMissed::RunAll => Catchup::RunAll(task.catchup_max as usize),
            };
            let (run, skipped) = catch_up(&dues, now, policy);
            // After missed times the triggers count from now; on time, from the due time.
            let mark = if dues.len() > 1 { now } else { newest };
            lock(&self.marks).set_handled(&task.id, mark);
            for due in dues.iter().take(skipped) {
                self.skip(daemon, &task.id, "schedule", *due, "missed");
            }
            // A spent task is switched off once its run begins (`switch_off_spent`), so that
            // a restart while it waits still makes it up; at once when none waits.
            let id = task.id.clone();
            let done = spent(&task, now);
            let started = !run.is_empty() && self.start_task(daemon, task, "schedule", run, false);
            if done && !started {
                self.switch_off(daemon, &id);
            }
        }
        soonest
    }

    fn switch_off(&self, daemon: &DaemonState, id: &str) {
        if let Err(error) = self.tasks.enable(daemon.environments(), id, false) {
            tracing::warn!(schedule = %id, %error, "could not switch off the schedule");
        }
    }

    /// Switches off the stored task of a scheduled launch once it has no time left.
    pub(super) fn switch_off_spent(&self, daemon: &DaemonState, launch: &super::Launch) {
        if launch.trigger == "schedule"
            && matches!(launch.job, super::Job::Task(_))
            && let Some(task) = self.tasks.get(&launch.id)
            && task.enabled
            && spent(&task, Local::now())
        {
            self.switch_off(daemon, &launch.id);
        }
    }

    pub(super) fn run_task_now(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        id: &str,
    ) -> Result<bool, String> {
        let task = self
            .tasks
            .get(id)
            .ok_or_else(|| format!("no schedule named {id:?}"))?;
        // Held runs are keyed by run id, so that two of one schedule can wait at once.
        if let Some(waiting) = lock(&self.deferred).values().find(|run| run.id == id) {
            waiting.run_now.release();
            return Ok(true);
        }
        let why = match gate::may_start(&task) {
            _ if self.paused() => Some("paused".to_string()),
            Err(reason) => Some(reason.to_string()),
            Ok(()) => store::refusal(&task)
                .map(str::to_string)
                .or_else(|| self.stale_package(daemon, &task)),
        };
        if let Some(why) = why {
            self.skip(daemon, id, "run_now", Local::now(), &why);
            return Err(format!("{id} is not started: {why}"));
        }
        Ok(self.start_task(daemon, task, "run_now", vec![Local::now()], true))
    }

    /// Starts `task`, or records why not.
    fn start_task(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        task: ScheduleTask,
        trigger: &'static str,
        dues: Vec<DateTime<Local>>,
        manual: bool,
    ) -> bool {
        let why = match gate::may_start(&task) {
            Err(reason) => Some(reason.to_string()),
            Ok(()) => store::refusal(&task).map(str::to_string),
        };
        if let Some(why) = why {
            for due in dues {
                self.skip(daemon, &task.id, trigger, due, &why);
            }
            return false;
        }
        let length = |text: &Option<String>| text.as_deref().and_then(|t| parse_duration(t).ok());
        let quiet = task
            .prefer_quiet
            .then(|| Some(length(&task.max_defer).unwrap_or(DEFAULT_MAX_DEFER)));
        let jitter = length(&task.jitter).unwrap_or(Duration::ZERO);
        let id = task.id.clone();
        let overlap = task.overlap == ScheduleOverlap::Allow;
        self.launch(
            daemon,
            Launch {
                job: Job::Task(Box::new(task)),
                id,
                trigger,
                dues,
                manual,
                overlap,
                quiet,
                jitter,
            },
        )
    }

    /// Why a workflow task's package is not the one approved. The approval ends with it, and
    /// is asked for again.
    fn stale_package(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        task: &ScheduleTask,
    ) -> Option<String> {
        let workflow = task.workflow.as_ref()?;
        let current = super::package_hash(daemon, &workflow.name, &task.environment);
        if current.is_some() && current == workflow.package_hash {
            return None;
        }
        if let Err(error) = self.tasks.pin(&task.id, current) {
            tracing::warn!(schedule = %task.id, %error, "could not end the approval");
        }
        self.ask_approval(daemon, &task.id);
        Some(PACKAGE_CHANGED.into())
    }

    /// The session of one run. The task is read again and asked for again: it may have been
    /// changed while the run waited.
    pub(super) async fn run_task(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        launched: &ScheduleTask,
        run_id: &str,
        run_now: bool,
        slot: &SessionSlot,
    ) -> Outcome {
        let refused = |why: String| Outcome {
            reason: Some(why.clone()),
            ..Outcome::new("skipped", why)
        };
        let Some(task) = self.tasks.get(&launched.id) else {
            return refused("the schedule was deleted".into());
        };
        if self.paused() {
            return refused("paused".into());
        }
        if let Err(reason) = gate::may_start(&task) {
            return refused(reason.to_string());
        }
        if let Some(why) = store::refusal(&task) {
            return refused(why.into());
        }
        if let Some(agent_id) = &task.to_agent {
            return deliver_to_agent(daemon, &task, agent_id).await;
        }
        // It may have changed while the run waited.
        if let Some(why) = self.stale_package(daemon, &task) {
            return refused(why);
        }
        // The approval says worktree; without one the run would edit the user's checkout.
        if task.worktree.enabled && daemon.worktrees_off() {
            return refused(super::WORKTREES_OFF.into());
        }
        let permission = match task.permission {
            SchedulePermission::Default => PermissionMode::Default,
            SchedulePermission::AcceptEdits => PermissionMode::AcceptEdits,
            SchedulePermission::Plan => PermissionMode::Plan,
            SchedulePermission::DontAsk => PermissionMode::DontAsk,
            SchedulePermission::Auto => PermissionMode::Auto,
        };
        let env = match daemon.environments().find(&task.environment) {
            Ok(env) => env,
            Err(error) => return Outcome::new("failed", truncate(&error.to_string())),
        };
        // A run is held to the task's folders: all of the environment's, or one folder.
        let folders: Vec<String> = env
            .folders
            .iter()
            .filter_map(|f| narrowed_folder(&env.runtime, &env.folders, f).ok())
            .collect();
        let whole = folders.len() == env.folders.len()
            && folders.iter().all(|f| task.folders.contains(f))
            && task.folders.iter().all(|f| folders.contains(f));
        let subfolder = match task.folders.as_slice() {
            _ if whole => None,
            [one] if !task.worktree.enabled => Some(one.clone()),
            _ => return refused("a run cannot be held to the task's folders".into()),
        };
        let auto = permission == PermissionMode::Auto;
        let measured = lock(&self.measured).clone();
        // No tool runs, and no other mode is put in its place.
        let unavailable = || Outcome {
            reason: Some(AUTO_UNAVAILABLE.into()),
            ..Outcome::new("needs_you", AUTO_UNAVAILABLE.into())
        };
        if auto && measured.is_empty() {
            announce(
                daemon,
                &task.id,
                run_id,
                "needs_you",
                None,
                AUTO_UNAVAILABLE.into(),
            );
            return unavailable();
        }
        let number = run_id.rsplit('-').next().unwrap_or_default();
        let options = SessionOptions {
            background: true,
            unattended: true,
            run_now,
            mode: task.mode,
            harness: task.profile.clone(),
            permission_mode: Some(permission),
            subfolder,
            worktree: task.worktree.enabled,
            worktree_required: task.worktree.enabled,
            worktree_branch: task
                .worktree
                .name
                .as_ref()
                .filter(|_| task.worktree.enabled)
                .map(|name| name.replace("{run}", number)),
            schedule: Some(ScheduleRunRef {
                task_id: task.id.clone(),
                run_id: run_id.to_string(),
            }),
            ..SessionOptions::default()
        };
        let budget = Arc::new(RunBudget::new(task.budget.tokens, task.budget.cost_usd));
        let spent_by = SpendingEntry {
            spending: &self.spending,
            session: std::sync::Mutex::new(None),
        };
        // An `auto` run's gate, which every call of every agent of the session passes.
        let gate = auto.then(|| {
            Arc::new(ScheduledRun::new(
                task.id.clone(),
                run_id.to_string(),
                measured,
                Arc::clone(&self.calls) as _,
            ))
        });
        // What holds every run's session before its first turn.
        #[allow(
            clippy::result_large_err,
            reason = "the run's outcome is returned once, not propagated in a hot path"
        )]
        let hold = |session: &Arc<Session>| -> Result<(), Outcome> {
            *lock(slot) = Some(Arc::clone(session));
            // Its budget and its stop live in this daemon: a restart cuts the turn off.
            session.keep_turns(false);
            session.restrict_allows(&task.allow);
            if let Some(gate) = &gate {
                session.set_scheduled(Arc::clone(gate));
            }
            let session_id = session.id().to_string();
            lock(&self.log).change(run_id, |run| run.session_id = Some(session_id.clone()));
            lock(&self.spending).insert(session_id.clone(), Arc::clone(&budget));
            *lock(&spent_by.session) = Some(Arc::clone(session));
            crate::budgets::check(daemon, session.id(), false)
                .map_err(|stop| Outcome::new("budget_exceeded", truncate(&stop.message)))
        };
        let (session, events) = match &task.workflow {
            Some(workflow) => {
                let params = WorkflowsRunParams {
                    workflow: workflow.name.clone(),
                    args: workflow.args.clone(),
                    environment_id: Some(env.id.clone()),
                    hosted_strong: workflow.hosted_strong,
                    // The lower of these and the defaults holds.
                    limits: Some(WorkflowLimits {
                        limit: None,
                        max_agents: workflow.max_agents,
                        budget_tokens: task.budget.tokens,
                        wall_seconds: Some(task.budget.seconds.into()),
                    }),
                    ..WorkflowsRunParams::default()
                };
                let mut events = None;
                let mut held = None;
                let started = daemon.start_scheduled_workflow(
                    params,
                    options,
                    task.model.clone(),
                    &mut |s| {
                        events = Some(s.subscribe());
                        held = Some(Arc::clone(s));
                        hold(s).map_err(|outcome| {
                            let why = outcome.summary.clone();
                            held = None;
                            why
                        })
                    },
                );
                match (started, held, events) {
                    (Ok(_), Some(session), Some(events)) => (session, events),
                    (Err(error), ..) => return Outcome::new("failed", truncate(&error.message)),
                    _ => return Outcome::new("failed", "the run did not start".into()),
                }
            }
            None => {
                let (session, events) =
                    match daemon.create_in_environment(&env.id, task.model.as_deref(), options) {
                        Ok(created) => created,
                        Err(error) => return Outcome::new("failed", truncate(&error.to_string())),
                    };
                if let Err(outcome) = hold(&session) {
                    return outcome;
                }
                if session.send(task.prompt.clone()).is_err() {
                    return Outcome::new("failed", "the session closed before it started".into());
                }
                (session, events)
            }
        };
        let session_id = session.id().to_string();
        let (mut tokens, mut cost) = (None, None);
        let pending = Pending::default();
        let limit = Duration::from_secs(task.budget.seconds.into());
        let settings = daemon.environment_settings(Some(&env.id)).settings;
        let pause_limit = parse_duration(&settings.scheduler.pause_limit)
            .unwrap_or(Duration::from_secs(24 * 60 * 60));
        // The wait has no time limit of its own: `watch_run` keeps the run's.
        let turn =
            daemon.wait_for_turn_watched(&session, events, NO_LIMIT, false, |root, event| {
                match event {
                    SessionEvent::PermissionRequested { request_id, .. }
                    | SessionEvent::QuestionsAsked { request_id, .. } => {
                        lock(&pending).insert(*request_id);
                    }
                    SessionEvent::TurnCompleted {
                        usage, cost_usd, ..
                    } if root => {
                        tokens = Some(usage.prompt_tokens + usage.completion_tokens);
                        cost = *cost_usd;
                    }
                    _ => {}
                }
            });
        let queued = || {
            task.workflow.is_some()
                && daemon
                    .workflow_runs
                    .run(&session_id, None)
                    .is_some_and(|run| run.status == WorkflowStatus::Queued)
        };
        let halt = watch_run(
            &session,
            &pending,
            gate.as_deref(),
            limit,
            pause_limit,
            queued,
            |waiting| {
                let status = match waiting {
                    Waiting::NeedsYou => "needs_you",
                    Waiting::Going => "started",
                };
                lock(&self.log).change(run_id, |run| run.status = status.into());
                if waiting == Waiting::NeedsYou {
                    let id = Some(session_id.clone());
                    announce(daemon, &task.id, run_id, "needs_you", id, String::new());
                }
            },
        );
        let ended = tokio::select! {
            biased;
            ended = turn => Ok(ended),
            halt = halt => Err(halt),
        };
        // A turn that ended just as the run was found unable to go on counts as that.
        let ended = match &gate {
            Some(gate) if gate.unavailable() => Err(Halt::AutoUnavailable),
            Some(gate) if gate.tripped() => Err(Halt::TooManyDenials),
            _ => ended,
        };
        if ended.is_err() {
            // The whole run: a workflow's agents end with it.
            if task.workflow.is_some() {
                daemon.end_workflow(&session, WorkflowStatus::Stopped);
            }
            session.stop();
        }
        // What the user does in the session from here on is not the run's.
        super::run_over(daemon, &session, task.workflow.is_none());
        let stopped = |reason: &str| Outcome {
            reason: Some(reason.into()),
            ..Outcome::new("stopped", reason.into())
        };
        let mut outcome = match ended {
            Ok(Ok(reply)) => Outcome::new("completed", truncate(&reply)),
            Ok(Err(message)) => Outcome::new("failed", truncate(&message)),
            Err(Halt::OutOfTime) => Outcome::new("budget_exceeded", "out of time".into()),
            Err(Halt::NobodyAnswered) => stopped(NOBODY_ANSWERED),
            Err(Halt::TooManyDenials) => stopped(TOO_MANY_DENIALS),
            Err(Halt::AutoUnavailable) => unavailable(),
        };
        let over = task.workflow.is_some()
            && daemon
                .workflow_runs
                .run(&session_id, None)
                .is_some_and(|run| run.status == WorkflowStatus::BudgetExceeded);
        if over {
            outcome = Outcome::new("budget_exceeded", outcome.summary);
        }
        if budget.spent() && matches!(outcome.status, "completed" | "failed") {
            outcome = Outcome::new("budget_exceeded", outcome.summary);
        }
        let off = lock(&self.streaks).ended(&task.id, outcome.reason.as_deref());
        if off && let Err(error) = self.tasks.enable(daemon.environments(), &task.id, false) {
            tracing::warn!(schedule = %task.id, %error, "could not switch off the schedule");
        }
        outcome.tokens = tokens;
        outcome.cost = cost;
        outcome
    }
}

/// Takes a run's budget off its session when the run is over, also when its future is dropped:
/// what the user does in the session afterwards is not the run's.
struct SpendingEntry<'a> {
    spending: &'a std::sync::Mutex<HashMap<String, Arc<RunBudget>>>,
    session: std::sync::Mutex<Option<Arc<Session>>>,
}

impl Drop for SpendingEntry<'_> {
    fn drop(&mut self) {
        if let Some(session) = lock(&self.session).take() {
            lock(self.spending).remove(session.id());
            // Later turns are the user's own and go on across a restart like any other.
            session.keep_turns(true);
        }
    }
}

/// Cancels, when dropped before the turn ended, the turn a task's message started and takes the
/// message out of the queue.
struct AgentTurn {
    session: Arc<imperium_engine::Session>,
    message_id: String,
    /// Off once the message is to stay: it ran, or it waits for a stopped agent.
    armed: bool,
}

impl AgentTurn {
    fn running(&self) -> bool {
        self.session.turn_message().as_deref() == Some(self.message_id.as_str())
    }

    /// Returns once the message is neither waiting nor running. It must look so twice: between
    /// leaving the queue and being named as the turn's message it is in neither.
    async fn ended(&self) {
        let mut absent = 0;
        while absent < 2 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            absent = if self.session.message_pending(&self.message_id) {
                0
            } else {
                absent + 1
            };
        }
    }
}

impl Drop for AgentTurn {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.session.withdraw_message(&self.message_id);
        if self.running()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // `cancel_agent` cannot reach the root: its turn is cancelled as a turn.
            let session = Arc::clone(&self.session);
            runtime.spawn(async move {
                let _ = session.cancel_turn(StopCause::Other).await;
            });
        }
    }
}

/// Puts the task's prompt in the agent's queue, and waits for the turn on it to end so that
/// stopping the run stops the turn. No session is started. The turn is held to asking: see
/// [`imperium_engine::AGENT_SCHEDULE_SENDER`].
async fn deliver_to_agent(
    daemon: &Arc<DaemonState>,
    task: &ScheduleTask,
    agent_id: &str,
) -> Outcome {
    let not_delivered = |why: &str| Outcome {
        reason: Some(why.to_string()),
        delivery: Some(RunOutcome::NotDelivered),
        ..Outcome::new("failed", format!("not delivered: {why}"))
    };
    let Some((env, _)) = daemon
        .environments()
        .find_agent_anywhere(agent_id)
        .filter(|(env, _)| env.id == task.environment)
    else {
        return not_delivered("the agent was deleted");
    };
    let Some(session) = daemon.project_agents().agent(agent_id) else {
        return not_delivered("the agent is not running");
    };
    let sender = format!("{}{}", imperium_engine::AGENT_SCHEDULE_SENDER, task.id);
    let text = format!(
        "Schedule {} of {} fired: {}",
        task.name, env.name, task.prompt
    );
    let message_id = imperium_engine::daemon_turn_id(&session.reserve_message_id());
    let held = session.is_stopped() || session.status().0 == SessionStatus::Paused;
    let mut turn = AgentTurn {
        session: Arc::clone(&session),
        message_id: message_id.clone(),
        armed: true,
    };
    daemon
        .approvals()
        .mark_unattended(session.id(), &message_id);
    if session.send_from(message_id, text, sender).is_err() {
        return not_delivered("the agent's queue is full or closed");
    }
    if held {
        // It runs when the agent is resumed, under the same hold.
        turn.armed = false;
        return Outcome {
            delivery: Some(RunOutcome::Held),
            ..Outcome::new("completed", "held for the stopped agent".into())
        };
    }
    turn.ended().await;
    turn.armed = false;
    Outcome {
        delivery: Some(RunOutcome::Delivered),
        session_id: Some(session.id().to_string()),
        ..Outcome::new("completed", "delivered to the agent".into())
    }
}

#[cfg(test)]
mod agent_turn_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn giving_up_a_run_cancels_the_turn_its_message_started() {
        // Connections wait in the backlog unanswered, so the turn goes on until cancelled.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            format!(
                "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\n\
                 base_url = \"http://{}/v1\"\n[memory]\nenabled = false\n",
                silent.local_addr().unwrap()
            ),
        )
        .unwrap();
        let settings = imperium_config::load(&paths, None, Vec::new())
            .unwrap()
            .settings()
            .unwrap();
        let secrets = Arc::new(imperium_config::MemorySecrets::new());
        let daemon = DaemonState::with_secrets(paths, settings, None, secrets);
        let (session, _events) = daemon
            .create_session(&project.path().to_string_lossy(), None)
            .unwrap();
        session
            .send_from("m".into(), "tick".into(), "schedule".into())
            .unwrap();
        let turn = AgentTurn {
            session: Arc::clone(&session),
            message_id: "m".into(),
            armed: true,
        };
        let wait = |running: bool| {
            let session = Arc::clone(&session);
            async move {
                let done = async {
                    while (session.turn_message().as_deref() == Some("m")) != running {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                };
                tokio::time::timeout(Duration::from_secs(20), done)
                    .await
                    .expect("within 20 s");
            }
        };
        wait(true).await;
        drop(turn);
        wait(false).await;
        assert!(!session.message_pending("m"));
    }
}
