//! Starting stored tasks: their triggers, what was missed, and the session a run is.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local};
use imperium_api::PermissionMode;
use imperium_automation::{
    Catchup, Cron, Timed, Trigger, catch_up, due_between, next_of, parse_duration, zone,
};
use imperium_protocol::methods::{
    ScheduleMissed, ScheduleOverlap, SchedulePermission, ScheduleRunRef, ScheduleTask,
    ScheduleTrigger,
};
use imperium_protocol::session::SessionEvent;

use super::{
    DEFAULT_MAX_DEFER, Job, Launch, Outcome, Scheduler, SessionSlot, announce, gate, lock, store,
    truncate,
};
use crate::environments::narrowed_folder;
use crate::{DaemonState, SessionOptions};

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
            if spent(&task, now)
                && let Err(error) = self.tasks.enable(daemon.environments(), &task.id, false)
            {
                tracing::warn!(schedule = %task.id, %error, "could not switch off the schedule");
            }
            if !run.is_empty() {
                self.start_task(daemon, task, "schedule", run, false);
            }
        }
        soonest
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
        if let Some(waiting) = lock(&self.deferred).get(id) {
            waiting.run_now.release();
            return Ok(true);
        }
        let why = match gate::may_start(&task) {
            Err(reason) => Some(reason.to_string()),
            Ok(()) => store::refusal(&task).map(str::to_string),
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

    /// The session of one run. The task is read again and asked for again: it may have been
    /// changed while the run waited.
    pub(super) async fn run_task(
        &self,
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
        if let Err(reason) = gate::may_start(&task) {
            return refused(reason.to_string());
        }
        if let Some(why) = store::refusal(&task) {
            return refused(why.into());
        }
        let permission = match task.permission {
            SchedulePermission::Default => PermissionMode::Default,
            SchedulePermission::AcceptEdits => PermissionMode::AcceptEdits,
            SchedulePermission::Plan => PermissionMode::Plan,
            SchedulePermission::DontAsk => PermissionMode::DontAsk,
            SchedulePermission::Auto => return refused("unattended auto not built".into()),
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
        let (session, events) =
            match daemon.create_in_environment(&env.id, task.model.as_deref(), options) {
                Ok(created) => created,
                Err(error) => return Outcome::new("failed", truncate(&error.to_string())),
            };
        *lock(slot) = Some(Arc::clone(&session));
        let session_id = session.id().to_string();
        lock(&self.log).change(run_id, |run| run.session_id = Some(session_id.clone()));
        if let Err(stop) = crate::budgets::check(daemon, session.id(), false) {
            return Outcome::new("budget_exceeded", truncate(&stop.message));
        }
        if session.send(task.prompt.clone()).is_err() {
            return Outcome::new("failed", "the session closed before it started".into());
        }
        let (mut tokens, mut cost, mut asked) = (None, None, false);
        let limit = Duration::from_secs(task.budget.seconds.into());
        let started = tokio::time::Instant::now();
        let ended = daemon
            .wait_for_turn_watched(&session, events, limit, false, |root, event| match event {
                SessionEvent::PermissionRequested { .. } | SessionEvent::QuestionsAsked { .. }
                    if !asked =>
                {
                    asked = true;
                    lock(&self.log).change(run_id, |run| run.status = "needs_you".into());
                    let id = Some(session_id.clone());
                    announce(daemon, &task.id, run_id, "needs_you", id, String::new());
                }
                SessionEvent::TurnCompleted {
                    usage, cost_usd, ..
                } if root => {
                    tokens = Some(usage.prompt_tokens + usage.completion_tokens);
                    cost = *cost_usd;
                }
                _ => {}
            })
            .await;
        let mut outcome = match ended {
            Ok(reply) => Outcome::new("completed", truncate(&reply)),
            Err(message) if started.elapsed() >= limit => {
                session.stop();
                Outcome::new("budget_exceeded", truncate(&message))
            }
            Err(message) => Outcome::new("failed", truncate(&message)),
        };
        outcome.tokens = tokens;
        outcome.cost = cost;
        outcome
    }
}
