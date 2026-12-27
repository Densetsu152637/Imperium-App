//! A session's explicit status (idle, working, needs attention, paused, watching, merged) and
//! its controls for usage limits: how to wait when a provider says usage has run out, and a
//! way to resume early.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveTime, TimeZone};
use imperium_protocol::methods::SessionHold;
use imperium_protocol::session::{
    AgentEvent, PauseCause, ResumePolicy, SessionEvent, SessionStatus, StopCause, TurnPriority,
};
use tokio::sync::{Notify, oneshot, watch};

use crate::ResolvedModel;
use crate::quiet::RunNow;
use crate::session::lock;

/// What a session is doing, as clients show it.
#[derive(Debug, Default)]
struct Tracker {
    /// From the root's turns: idle, working, or needs attention (a failed turn).
    base: Option<SessionStatus>,
    /// Agents waiting for a permission answer.
    asking: HashMap<String, usize>,
    /// The session's subagents, at any depth, and whether each is working: one may go on after
    /// the root's turn ended.
    subagents: HashMap<String, bool>,
    paused: bool,
    /// The user stopped the session; it stays paused until they resume it.
    stopped: bool,
    /// Background work waiting for a quiet machine: before it started or between steps.
    hold: Option<SessionHold>,
    /// A message waits for the session to be given a model.
    needs_model: bool,
    /// The error of the last failed turn when it says the session's model is unusable.
    unusable: Option<String>,
    /// Messages wait in the root's queue.
    queued: bool,
    /// A resume set a failed session working for its queued message, whose turn has not begun.
    awaiting_turn: bool,
    /// Set by the daemon: the session is watching a pull request, or it merged.
    overlay: Option<(SessionStatus, String)>,
    shown: Option<(SessionStatus, Option<String>)>,
}

impl Tracker {
    /// The root's turn ended, and with it what waited for an answer, except the requests of
    /// subagents that go on working.
    fn clear_asking(&mut self) {
        let subagents = &self.subagents;
        self.asking
            .retain(|agent, _| subagents.get(agent).is_some_and(|working| *working));
    }

    fn current(&self) -> (SessionStatus, Option<String>) {
        if self.asking.values().any(|count| *count > 0) {
            return (SessionStatus::NeedsAttention, None);
        }
        if self.stopped {
            return (SessionStatus::Paused, Some("stopped".into()));
        }
        if self.paused {
            return (SessionStatus::Paused, None);
        }
        if self.needs_model {
            return (SessionStatus::NeedsModel, None);
        }
        let base = self.base.unwrap_or(SessionStatus::Idle);
        // Before the overlay: a session that watches or merged is not done while one works.
        if base == SessionStatus::Idle && self.subagents.values().any(|working| *working) {
            return (SessionStatus::Working, Some("a subagent is working".into()));
        }
        match (&base, &self.overlay) {
            (SessionStatus::Idle, Some((status, detail))) => (*status, Some(detail.clone())),
            (SessionStatus::NeedsAttention, _) => (base, self.unusable.clone()),
            _ => (base, None),
        }
    }
}

/// Shared between a session's handle and its agents.
#[derive(Debug)]
pub(crate) struct Controls {
    /// The places `agents.max_concurrent` gives the session's subagents.
    pub(crate) slots: crate::agent_slots::AgentSlots,
    /// What requests to hosted models are filtered with and recorded in.
    pub(crate) hosted: std::sync::Arc<crate::hosted::Hosted>,
    /// Set while the running turn answers a scheduled task's message.
    pub(crate) agent_schedule: std::sync::atomic::AtomicBool,
    /// Set for good on a session another one is about to replace: no waiting message starts.
    pub(crate) queue_held: std::sync::atomic::AtomicBool,
    /// Set once another session continues from this one's journal.
    replaced: std::sync::atomic::AtomicBool,
    tracker: Mutex<Tracker>,
    default_policy: ResumePolicy,
    policy: Mutex<Option<ResumePolicy>>,
    wake: Notify,
    /// Counts the user's retries (a resume, a pin change) for a queue held by the window.
    retries: watch::Sender<u64>,
    /// Released by "run now" while the session waits for a quiet machine.
    run_now: RunNow,
    /// Whether the user stopped the session: agents halt at their next safe point while set.
    /// Follows `work_stopped` and `work_resumed`, so a replayed journal restores it.
    stop: watch::Sender<bool>,
    /// How many stops were made and who made the last one, so a turn a stop cancelled can
    /// say who, also after a resume. Not journalled: a stop restored by a replay is `other`.
    stops: Mutex<(u64, StopCause)>,
    /// Whether the session's own task has ended: a stop still set then is never lifted.
    over: watch::Sender<bool>,
    /// Set once the session has started (see `Session::ready`).
    ready: watch::Sender<bool>,
    /// Agents that wait for the resume of a stopped session that is over.
    abandoned: watch::Sender<HashSet<String>>,
    /// Who the session's turns are for. Only the daemon sets it; it never changes the
    /// permission mode.
    turn_priority: watch::Sender<TurnPriority>,
    /// Every turn of this session is unattended (a schedule's session).
    always_unattended: std::sync::atomic::AtomicBool,
    unattended_turns: std::sync::OnceLock<std::sync::Arc<dyn crate::UnattendedTurns>>,
    /// Set while the session is in `auto` because that was the default (see `DefaultAuto`).
    default_auto: Mutex<Option<crate::DefaultAuto>>,
    /// The id of the queued message whose turn the root agent is running, while it runs.
    turn_message: Mutex<Option<String>>,
    /// Messages sent but not yet in the root's queue, each with whether it was withdrawn.
    in_transit: Mutex<HashMap<String, bool>>,
    /// Reports from the daemon for the root agent's next turn (see `Session::report`), already
    /// framed, in the order they came.
    reports: Mutex<Vec<String>>,
    /// The model the root agent takes at its next turn boundary, with who waits for it to be
    /// taken (see `Session::set_model_from_next_turn`). The latest choice replaces the others.
    next_model: Mutex<Option<NextModel>>,
    /// Model calls of the session waiting for a slot or a load.
    pub(crate) model_waits: std::sync::atomic::AtomicUsize,
    /// The root's extra instructions waiting for the turn boundary, as (old, new).
    next_instructions: Mutex<Option<(String, String)>>,
    /// Who asked for the root's running turn to be cancelled, from the request until that turn
    /// has ended (see `Session::cancel_turn`).
    cancel: watch::Sender<Option<StopCause>>,
    /// Who waits to hear that the cancelled turn has ended.
    cancel_waiters: Mutex<Vec<oneshot::Sender<bool>>>,
    /// Whether the root's turns are kept on disk to go on after a restart (see
    /// `Session::keep_turns`). Off while the daemon holds a turn to limits it keeps in memory
    /// alone, and for good once the session is given up.
    keeps_turns: std::sync::atomic::AtomicBool,
    /// The caps of a workflow run, set once by the daemon; none for every other session.
    pub(crate) workflow: crate::workflow_run::WorkflowCell,
    /// Messages that may start a workflow run, by id, until their turn takes them.
    pub(crate) workflow_offers:
        Mutex<std::collections::HashMap<String, crate::workflow_run::WorkflowOffer>>,
    /// Whether the session's running turn was given up for good (`Session::abandon_kept_turn`):
    /// not even a stop holds it then.
    turn_abandoned: std::sync::atomic::AtomicBool,
    /// Set for a scheduled `auto` run, before its first message (see `Session::set_scheduled`).
    pub(crate) scheduled: std::sync::OnceLock<std::sync::Arc<crate::scheduled::ScheduledRun>>,
}

/// A model waiting for the turn boundary, and the answer sent once the session has taken it.
pub(crate) type NextModel = (ResolvedModel, oneshot::Sender<()>);

impl Controls {
    pub(crate) fn new(default_policy: ResumePolicy) -> Self {
        Controls {
            slots: Default::default(),
            hosted: Default::default(),
            agent_schedule: Default::default(),
            queue_held: std::sync::atomic::AtomicBool::new(false),
            replaced: Default::default(),
            tracker: Mutex::new(Tracker::default()),
            default_policy,
            policy: Mutex::new(None),
            wake: Notify::new(),
            retries: watch::Sender::default(),
            run_now: RunNow::default(),
            stop: watch::Sender::new(false),
            stops: Mutex::default(),
            over: watch::Sender::new(false),
            ready: watch::Sender::new(false),
            abandoned: watch::Sender::default(),
            turn_priority: Default::default(),
            always_unattended: Default::default(),
            unattended_turns: Default::default(),
            default_auto: Mutex::new(None),
            turn_message: Mutex::new(None),
            in_transit: Mutex::default(),
            reports: Mutex::new(Vec::new()),
            next_model: Mutex::new(None),
            model_waits: Default::default(),
            next_instructions: Mutex::new(None),
            cancel: watch::Sender::new(None),
            cancel_waiters: Mutex::new(Vec::new()),
            keeps_turns: std::sync::atomic::AtomicBool::new(true),
            workflow: crate::workflow_run::WorkflowCell::default(),
            workflow_offers: Default::default(),
            turn_abandoned: std::sync::atomic::AtomicBool::new(false),
            scheduled: Default::default(),
        }
    }

    /// Whether the root's turns are kept to go on after a restart.
    pub(crate) fn keeps_turns(&self) -> bool {
        self.keeps_turns.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the running turn was given up for good.
    pub(crate) fn turn_abandoned(&self) -> bool {
        self.turn_abandoned
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn abandon_turn(&self) {
        self.turn_abandoned
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn set_keeps_turns(&self, keeps: bool) {
        self.keeps_turns
            .store(keeps, std::sync::atomic::Ordering::SeqCst);
    }

    /// Asks for the root's running turn to be cancelled; `reply` hears when it has ended. The
    /// first cause stays when the turn is asked to end twice.
    pub(crate) fn ask_cancel(&self, cause: StopCause, reply: oneshot::Sender<bool>) {
        lock(&self.cancel_waiters).push(reply);
        self.cancel.send_if_modified(|asked| {
            if asked.is_some() {
                return false;
            }
            *asked = Some(cause);
            true
        });
    }

    /// Who asked for the root's running turn to be cancelled, while it has not ended.
    pub(crate) fn cancel_asked(&self) -> Option<StopCause> {
        *self.cancel.borrow()
    }

    /// Follows [`Controls::cancel_asked`].
    pub(crate) fn cancel_signal(&self) -> watch::Receiver<Option<StopCause>> {
        self.cancel.subscribe()
    }

    /// The turn a cancel was asked for has ended (`cancelled`), or there was none to end: the
    /// request is forgotten and everyone who waited for it is told.
    pub(crate) fn end_cancel(&self, cancelled: bool) {
        self.cancel.send_replace(None);
        for waiter in lock(&self.cancel_waiters).drain(..) {
            let _ = waiter.send(cancelled);
        }
    }

    pub(crate) fn set_replaced(&self) {
        self.replaced
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn is_replaced(&self) -> bool {
        self.replaced.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Ends the timed waits of a turn (a usage limit's), so a cancelled turn sees its cancel.
    pub(crate) fn wake_waits(&self) {
        self.wake.notify_waiters();
    }

    pub(crate) fn set_next_model(&self, next: NextModel) {
        *lock(&self.next_model) = Some(next);
    }

    pub(crate) fn take_next_model(&self) -> Option<NextModel> {
        lock(&self.next_model).take()
    }

    pub(crate) fn set_next_instructions(&self, old: String, new: String) {
        let mut next = lock(&self.next_instructions);
        // The system message still holds what the first waiting change was replacing.
        let old = next.take().map_or(old, |(first, _)| first);
        *next = Some((old, new));
    }

    pub(crate) fn take_next_instructions(&self) -> Option<(String, String)> {
        lock(&self.next_instructions).take()
    }

    pub(crate) fn push_report(&self, framed: String) {
        lock(&self.reports).push(framed);
    }

    pub(crate) fn take_reports(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.reports))
    }

    /// The id of the message (as `send_message` returned it) whose turn the root agent is
    /// running now; `None` between turns. Read by whoever must know which message a running
    /// turn answers, such as the daemon holding a turn to extra restrictions.
    pub(crate) fn turn_message(&self) -> Option<String> {
        lock(&self.turn_message).clone()
    }

    pub(crate) fn in_transit(&self) -> std::sync::MutexGuard<'_, HashMap<String, bool>> {
        lock(&self.in_transit)
    }

    pub(crate) fn set_turn_message(&self, id: Option<String>) {
        *lock(&self.turn_message) = id;
    }

    /// Whether the user stopped the session.
    pub(crate) fn is_stopped(&self) -> bool {
        *self.stop.borrow()
    }

    /// The agent is claimed for a resume: it no longer counts as left behind.
    pub(crate) fn reclaim(&self, agent: &str) {
        self.abandoned.send_modify(|set| {
            set.remove(agent);
        });
    }

    /// Records who makes a stop, before it is set.
    pub(crate) fn note_stop(&self, cause: StopCause) {
        let mut stops = lock(&self.stops);
        *stops = (stops.0 + 1, cause);
    }

    /// A mark of the stops so far, for [`Controls::stopped_since`].
    pub(crate) fn stop_mark(&self) -> u64 {
        lock(&self.stops).0
    }

    /// Who stopped the session, if it is stopped or was stopped after `mark`.
    pub(crate) fn stopped_since(&self, mark: u64) -> Option<StopCause> {
        let (made, cause) = *lock(&self.stops);
        (self.is_stopped() || made > mark).then_some(cause)
    }

    /// Follows the stop: `true` while the session is stopped.
    /// The user asks to try a blocked queue again.
    pub(crate) fn retry(&self) {
        self.retries.send_modify(|count| *count += 1);
    }

    pub(crate) fn retries(&self) -> u64 {
        *self.retries.borrow()
    }

    pub(crate) fn retry_signal(&self) -> watch::Receiver<u64> {
        self.retries.subscribe()
    }

    pub(crate) fn stop_signal(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    pub(crate) fn set_ready(&self) {
        self.ready.send_replace(true);
    }

    pub(crate) fn ready_signal(&self) -> watch::Receiver<bool> {
        self.ready.subscribe()
    }

    /// The session's own task has ended: nobody can resume the session any more.
    pub(crate) fn set_over(&self) {
        self.over.send_replace(true);
    }

    /// Follows the end of the session: `true` once its own task has ended.
    pub(crate) fn over_signal(&self) -> watch::Receiver<bool> {
        self.over.subscribe()
    }

    /// `agent` waits until the stopped session is resumed. When the session is over nobody can
    /// resume it: the agent is then marked as abandoned, for its task to end
    /// ([`Controls::abandoned`]), and this never returns.
    pub(crate) async fn until_resumed(&self, agent: &str) {
        let (mut stop, mut over) = (self.stop.subscribe(), self.over.subscribe());
        let resumed = tokio::select! {
            _ = stop.wait_for(|stopped| !*stopped) => true,
            _ = over.wait_for(|over| *over) => false,
        };
        if resumed {
            return;
        }
        self.abandoned
            .send_if_modified(|agents| agents.insert(agent.to_string()));
        std::future::pending::<()>().await;
    }

    /// Ends `agent`'s task where it stands: its future is dropped, and with it whatever it
    /// held or waited for.
    pub(crate) fn abandon(&self, agent: &str) {
        self.abandoned
            .send_if_modified(|agents| agents.insert(agent.to_string()));
    }

    /// Resolves once `agent` waits for a resume that cannot come any more.
    pub(crate) async fn abandoned(&self, agent: &str) {
        let mut agents = self.abandoned.subscribe();
        let _ = agents.wait_for(|agents| agents.contains(agent)).await;
    }

    /// Why background work is waiting for a quiet machine, if it is.
    pub(crate) fn hold(&self) -> Option<SessionHold> {
        lock(&self.tracker).hold.clone()
    }

    pub(crate) fn turn_priority(&self) -> TurnPriority {
        *self.turn_priority.borrow()
    }

    pub(crate) fn set_turn_priority(&self, priority: TurnPriority) {
        self.turn_priority.send_replace(priority);
    }

    /// Returns once the running turn is the user's.
    pub(crate) async fn raised(&self) {
        let mut priority = self.turn_priority.subscribe();
        // The sender lives as long as `self`, so the wait cannot fail.
        let _ = priority.wait_for(TurnPriority::is_user).await;
    }

    pub(crate) fn always_unattended(&self) -> bool {
        self.always_unattended
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn set_always_unattended(&self) {
        self.always_unattended
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn unattended_turns(&self) -> Option<&std::sync::Arc<dyn crate::UnattendedTurns>> {
        self.unattended_turns.get()
    }

    pub(crate) fn set_unattended_turns(&self, host: std::sync::Arc<dyn crate::UnattendedTurns>) {
        let _ = self.unattended_turns.set(host);
    }

    pub(crate) fn default_auto(&self) -> Option<crate::DefaultAuto> {
        lock(&self.default_auto).clone()
    }

    pub(crate) fn set_default_auto(&self, chosen: crate::DefaultAuto) {
        *lock(&self.default_auto) = Some(chosen);
    }

    /// Clears the mark, once: the caller that gets it records the change.
    pub(crate) fn take_default_auto(&self) -> Option<crate::DefaultAuto> {
        lock(&self.default_auto).take()
    }

    pub(crate) fn run_now(&self) -> &RunNow {
        &self.run_now
    }

    /// Forgets a wait for a quiet machine that a restart ended.
    pub(crate) fn clear_hold(&self) {
        let mut tracker = lock(&self.tracker);
        tracker.hold = None;
        tracker.paused = false;
    }

    pub(crate) fn status(&self) -> (SessionStatus, Option<String>) {
        lock(&self.tracker).current()
    }

    /// Whether any agent waits on a permission or a question.
    pub(crate) fn is_asking(&self) -> bool {
        lock(&self.tracker).asking.values().any(|count| *count > 0)
    }

    /// Updates the status from an event; returns a `status_changed` event when it changed.
    pub(crate) fn observe(&self, event: &AgentEvent) -> Option<SessionEvent> {
        let mut tracker = lock(&self.tracker);
        let root = event.agent_id == imperium_protocol::session::ROOT_AGENT;
        match &event.event {
            SessionEvent::TurnStarted { .. } if root => {
                tracker.base = Some(SessionStatus::Working);
                tracker.unusable = None;
                tracker.awaiting_turn = false;
            }
            SessionEvent::MessageQueued { .. } if root => tracker.queued = true,
            SessionEvent::QueueChanged { messages } if root => {
                tracker.queued = !messages.is_empty();
            }
            SessionEvent::TurnCompleted { .. } if root => {
                tracker.base = Some(SessionStatus::Idle);
                tracker.awaiting_turn = false;
                tracker.clear_asking();
                tracker.unusable = None;
            }
            SessionEvent::TurnFailed {
                message, stopped, ..
            } if root => {
                // A turn the user stopped needs no attention once resumed.
                tracker.base = Some(if *stopped == Some(StopCause::User) {
                    SessionStatus::Idle
                } else {
                    SessionStatus::NeedsAttention
                });
                tracker.unusable = message
                    .contains(imperium_api::UNUSABLE_MODEL_MARKER)
                    .then(|| message.clone());
                tracker.awaiting_turn = false;
                tracker.clear_asking();
                tracker.paused = false;
                tracker.hold = None;
            }
            SessionEvent::PermissionRequested { .. }
            | SessionEvent::QuestionsAsked { .. }
            | SessionEvent::PlanReviewRequested { .. } => {
                *tracker.asking.entry(event.agent_id.clone()).or_default() += 1;
            }
            // A withdrawn request ends one wait without the agent moving on. Counting it here, not
            // at the call site, keeps a history replayed on resume from leaving it asking.
            SessionEvent::PermissionWithdrawn { .. } | SessionEvent::PlanReviewResolved { .. } => {
                if let Some(count) = tracker.asking.get_mut(&event.agent_id) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        tracker.asking.remove(&event.agent_id);
                    }
                }
            }
            // An agent moving on means its question was answered.
            SessionEvent::ToolStarted { .. } | SessionEvent::ToolFinished { .. } => {
                tracker.asking.remove(&event.agent_id);
            }
            SessionEvent::Paused { reason, cause, .. } => {
                tracker.paused = true;
                if *cause != PauseCause::UsageLimit {
                    tracker.hold = Some(SessionHold {
                        cause: *cause,
                        reason: reason.clone(),
                    });
                }
            }
            SessionEvent::Resumed {} => {
                tracker.paused = false;
                tracker.hold = None;
            }
            SessionEvent::TaskSpawned { task_id, .. }
            | SessionEvent::TaskResumed { task_id, .. } => {
                tracker.subagents.insert(task_id.clone(), true);
            }
            SessionEvent::TaskFinished { task_id, .. }
            | SessionEvent::TaskPaused { task_id, .. } => {
                tracker.asking.remove(task_id);
                tracker.subagents.insert(task_id.clone(), false);
            }
            // A task that is tried again on another model reports first, then starts a turn.
            SessionEvent::TurnStarted { .. } => {
                if let Some(working) = tracker.subagents.get_mut(&event.agent_id) {
                    *working = true;
                }
            }
            SessionEvent::WorkStopped {} if root => {
                tracker.stopped = true;
                self.stop.send_replace(true);
            }
            SessionEvent::WorkResumed {} if root => {
                tracker.stopped = false;
                // An earlier failure is not news while a waiting message is about to run.
                if tracker.queued && tracker.base == Some(SessionStatus::NeedsAttention) {
                    tracker.base = Some(SessionStatus::Working);
                    tracker.awaiting_turn = true;
                }
                self.stop.send_replace(false);
            }
            _ => {}
        }
        Self::changed(&mut tracker)
    }

    /// The message a resume was working towards is gone with no turn (a hook refused it).
    pub(crate) fn turn_dropped(&self) -> Option<SessionEvent> {
        let mut tracker = lock(&self.tracker);
        if tracker.awaiting_turn && !tracker.queued {
            tracker.awaiting_turn = false;
            tracker.base = Some(SessionStatus::Idle);
        }
        Self::changed(&mut tracker)
    }

    /// Marks whether a message waits for the session to be given a model.
    pub(crate) fn set_needs_model(&self, needs: bool) -> Option<SessionEvent> {
        let mut tracker = lock(&self.tracker);
        tracker.needs_model = needs;
        Self::changed(&mut tracker)
    }

    /// Sets or clears the daemon's overlay (watching a pull request, or merged).
    pub(crate) fn set_overlay(
        &self,
        overlay: Option<(SessionStatus, String)>,
    ) -> Option<SessionEvent> {
        let mut tracker = lock(&self.tracker);
        tracker.overlay = overlay;
        Self::changed(&mut tracker)
    }

    fn changed(tracker: &mut Tracker) -> Option<SessionEvent> {
        let current = tracker.current();
        if tracker.shown.as_ref() == Some(&current) {
            return None;
        }
        tracker.shown = Some(current.clone());
        Some(SessionEvent::StatusChanged {
            status: current.0,
            detail: current.1,
        })
    }

    pub(crate) fn policy(&self) -> ResumePolicy {
        lock(&self.policy)
            .clone()
            .unwrap_or_else(|| self.default_policy.clone())
    }

    /// Overrides the session's policy; `None` returns to the configured default.
    pub(crate) fn set_policy(&self, policy: Option<ResumePolicy>) {
        *lock(&self.policy) = policy;
    }

    /// Ends a usage-limit wait now, or a background session's wait for a quiet machine, which
    /// then stops giving way to the load.
    pub(crate) fn resume_now(&self) {
        if lock(&self.tracker).hold.is_some() {
            self.run_now.release();
        }
        self.wake.notify_waiters();
    }

    /// Waits until `until`, or until resumed early.
    pub(crate) async fn pause_until(&self, until: DateTime<Local>) {
        let wait = (until - Local::now()).to_std().unwrap_or(Duration::ZERO);
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = self.wake.notified() => {}
        }
    }
}

/// What a turn that was cancelled says of itself, by who cancelled it.
pub(crate) fn cancelled_text(cause: StopCause) -> &'static str {
    match cause {
        StopCause::User => "Cancelled by the user.",
        StopCause::Timeout => "Cancelled at a time limit.",
        StopCause::Disabled => "Cancelled because it was switched off.",
        StopCause::Other => "Cancelled by Imperium.",
    }
}

/// When to try again after a usage limit, or `None` to stop. `attempt` counts the waits so
/// far in this turn (0 for the first); `waited` is how long they took.
pub fn next_attempt(
    policy: &ResumePolicy,
    retry_after_s: Option<u64>,
    attempt: u32,
    waited: Duration,
    now: DateTime<Local>,
) -> Option<DateTime<Local>> {
    let every = chrono::Duration::minutes(i64::from(policy.retry_every_minutes.max(1)));
    let until = match policy.mode.as_str() {
        "stop" => return None,
        "retry_every" => now + every,
        // The set time first; if usage has still not reset then, keep retrying.
        "at_time" if attempt == 0 => policy
            .at_time
            .as_deref()
            .and_then(|text| NaiveTime::parse_from_str(text, "%H:%M").ok())
            .and_then(|time| next_local(now, time))
            .unwrap_or(now + every),
        "at_time" => now + every,
        // wait_for_reset: the provider's hint, else the retry interval.
        _ => retry_after_s.map_or(now + every, |seconds| {
            now + chrono::Duration::seconds(i64::try_from(seconds).unwrap_or(i64::MAX / 2) + 1)
        }),
    };
    let limit = Duration::from_secs(u64::from(policy.max_wait_hours) * 3600);
    let next = (until - now).to_std().unwrap_or(Duration::ZERO);
    (waited + next <= limit).then_some(until)
}

/// The next time the clock reads `time`, today or tomorrow.
fn next_local(now: DateTime<Local>, time: NaiveTime) -> Option<DateTime<Local>> {
    let today = now.date_naive().and_time(time);
    let candidate = Local.from_local_datetime(&today).earliest()?;
    if candidate > now {
        Some(candidate)
    } else {
        Local
            .from_local_datetime(&(today + chrono::Duration::days(1)))
            .earliest()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancel_is_asked_once_and_everyone_waiting_hears_its_end() {
        let controls = Controls::new(policy("stop"));
        assert_eq!(controls.cancel_asked(), None);
        let (first, mut heard_first) = oneshot::channel();
        let (second, mut heard_second) = oneshot::channel();
        controls.ask_cancel(StopCause::Timeout, first);
        controls.ask_cancel(StopCause::User, second);
        // The first cause stays.
        assert_eq!(controls.cancel_asked(), Some(StopCause::Timeout));
        assert!(heard_first.try_recv().is_err());
        controls.end_cancel(true);
        assert_eq!(controls.cancel_asked(), None);
        assert_eq!(heard_first.try_recv(), Ok(true));
        assert_eq!(heard_second.try_recv(), Ok(true));
    }

    fn policy(mode: &str) -> ResumePolicy {
        ResumePolicy {
            mode: mode.into(),
            at_time: Some("03:00".into()),
            retry_every_minutes: 5,
            max_wait_hours: 12,
        }
    }

    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        Local
            .from_local_datetime(
                &chrono::NaiveDate::from_ymd_opt(2026, 11, 7)
                    .unwrap()
                    .and_hms_opt(hour, minute, 0)
                    .unwrap(),
            )
            .earliest()
            .unwrap()
    }

    #[test]
    fn a_stops_cause_is_kept_past_the_resume() {
        let controls = Controls::new(policy("stop"));
        let mark = controls.stop_mark();
        assert_eq!(controls.stopped_since(mark), None);
        controls.note_stop(StopCause::Timeout);
        controls.stop.send_replace(true);
        controls.stop.send_replace(false);
        assert_eq!(controls.stopped_since(mark), Some(StopCause::Timeout));
        assert_eq!(controls.stopped_since(controls.stop_mark()), None);
    }

    #[tokio::test]
    async fn a_wait_for_the_resume_ends_with_the_resume_or_gives_the_agent_up() {
        let controls = Controls::new(policy("stop"));
        controls.stop.send_replace(true);
        let short = Duration::from_millis(50);
        // Stopped, and the session still there: it waits.
        let waits = tokio::time::timeout(short, controls.until_resumed("t1")).await;
        assert!(waits.is_err());
        controls.stop.send_replace(false);
        controls.until_resumed("t1").await;

        // Stopped, and over: only the agent that waits is given up.
        controls.stop.send_replace(true);
        controls.set_over();
        tokio::select! {
            () = controls.until_resumed("t1") => panic!("nobody resumed it"),
            () = controls.abandoned("t1") => {}
        }
        let other = tokio::time::timeout(short, controls.abandoned("t2")).await;
        assert!(other.is_err());
    }

    #[test]
    fn policies_choose_when_to_retry() {
        let now = at(22, 41);
        assert_eq!(
            next_attempt(&policy("stop"), Some(30), 0, Duration::ZERO, now),
            None
        );
        assert_eq!(
            next_attempt(&policy("wait_for_reset"), Some(120), 0, Duration::ZERO, now),
            Some(now + chrono::Duration::seconds(121))
        );
        assert_eq!(
            next_attempt(&policy("wait_for_reset"), None, 0, Duration::ZERO, now),
            Some(now + chrono::Duration::minutes(5))
        );
        // 03:00 tomorrow first, then every five minutes.
        let first = next_attempt(&policy("at_time"), None, 0, Duration::ZERO, now).unwrap();
        assert_eq!(first.format("%d %H:%M").to_string(), "08 03:00");
        assert_eq!(
            next_attempt(&policy("at_time"), None, 1, Duration::ZERO, first),
            Some(first + chrono::Duration::minutes(5))
        );
        // Past the longest wait, give up.
        let long = Duration::from_secs(12 * 3600);
        assert_eq!(
            next_attempt(&policy("retry_every"), None, 9, long, now),
            None
        );
    }

    #[test]
    fn status_follows_turns_questions_pauses_and_watches() {
        let controls = Controls::new(policy("wait_for_reset"));
        let root = |event| AgentEvent {
            agent_id: "root".into(),
            event,
        };
        assert!(
            controls
                .observe(&root(SessionEvent::TurnStarted {
                    text: "x".into(),
                    attachments: Vec::new()
                }))
                .is_some()
        );
        assert_eq!(controls.status().0, SessionStatus::Working);
        controls.observe(&AgentEvent {
            agent_id: "t1".into(),
            event: SessionEvent::PermissionRequested {
                request_id: 1,
                tool: "w".into(),
                summary: "s".into(),
                suggested_rule: None,
                options: Vec::new(),
                suggested_rules: Vec::new(),
                user_only: None,
                worker: None,
                site: None,
            },
        });
        assert_eq!(controls.status().0, SessionStatus::NeedsAttention);
        controls.observe(&AgentEvent {
            agent_id: "t1".into(),
            event: SessionEvent::ToolStarted {
                call_id: "c".into(),
                tool: "w".into(),
                summary: "s".into(),
                arguments: None,
                parent_call_id: None,
            },
        });
        assert_eq!(controls.status().0, SessionStatus::Working);
        controls.observe(&root(SessionEvent::Paused {
            until_unix_ms: 0,
            reason: "limit".into(),
            cause: PauseCause::UsageLimit,
        }));
        assert_eq!(controls.status().0, SessionStatus::Paused);
        controls.observe(&root(SessionEvent::Resumed {}));
        controls.observe(&root(SessionEvent::TurnCompleted {
            usage: Default::default(),
            cost_usd: None,
            steps: 1,
            no_file_changed: false,
        }));
        assert_eq!(controls.status().0, SessionStatus::Idle);
        let watching = controls.set_overlay(Some((SessionStatus::Watching, "o/r#7".into())));
        assert!(matches!(
            watching,
            Some(SessionEvent::StatusChanged {
                status: SessionStatus::Watching,
                ..
            })
        ));
        // Working again hides the overlay; idle shows it.
        controls.observe(&root(SessionEvent::TurnStarted {
            text: "y".into(),
            attachments: Vec::new(),
        }));
        assert_eq!(controls.status().0, SessionStatus::Working);
        controls.observe(&root(SessionEvent::TurnFailed {
            message: "x".into(),
            stopped: None,
            reason: None,
        }));
        assert_eq!(controls.status().0, SessionStatus::NeedsAttention);
        controls.observe(&root(SessionEvent::TurnFailed {
            message: "stopped".into(),
            stopped: Some(StopCause::User),
            reason: None,
        }));
        assert_eq!(controls.status().0, SessionStatus::Watching);
    }

    #[test]
    fn a_turn_failed_on_an_unusable_model_says_so_in_the_status_detail() {
        let controls = Controls::new(policy("stop"));
        let root = |event| AgentEvent {
            agent_id: "root".into(),
            event,
        };
        let message = format!("`m` {}", imperium_api::UNUSABLE_MODEL_MARKER);
        controls.observe(&root(SessionEvent::TurnFailed {
            message: message.clone(),
            stopped: None,
            reason: None,
        }));
        assert_eq!(
            controls.status(),
            (SessionStatus::NeedsAttention, Some(message))
        );
        controls.observe(&root(SessionEvent::TurnStarted {
            text: "again".into(),
            attachments: Vec::new(),
        }));
        assert_eq!(controls.status(), (SessionStatus::Working, None));
    }

    #[test]
    fn a_subagent_that_outlives_the_roots_turn_keeps_the_session_working() {
        let controls = Controls::new(policy("stop"));
        let by = |agent: &str, event| {
            controls.observe(&AgentEvent {
                agent_id: agent.into(),
                event,
            });
            controls.status().0
        };
        let completed = || SessionEvent::TurnCompleted {
            usage: Default::default(),
            cost_usd: None,
            steps: 1,
            no_file_changed: false,
        };
        let started = || SessionEvent::TurnStarted {
            text: "x".into(),
            attachments: Vec::new(),
        };
        let spawned = |id: &str| SessionEvent::TaskSpawned {
            task_id: id.into(),
            brief: "b".into(),
            model: "m".into(),
            title: String::new(),
            at_ms: None,
            profile: None,
            effort: None,
            parent_id: None,
        };
        let finished = |id: &str| SessionEvent::TaskFinished {
            task_id: id.into(),
            ok: false,
            report: String::new(),
            usage: Default::default(),
            cost_usd: None,
            result: None,
            at_ms: None,
        };
        by("root", started());
        by("root", spawned("t1"));
        // A subagent of the subagent, which outlives it too.
        by("t1", spawned("t2"));
        assert_eq!(by("root", completed()), SessionStatus::Working);
        // Its question outlives the root's turn as well.
        let asked = SessionEvent::PermissionRequested {
            request_id: 1,
            tool: "write_file".into(),
            summary: String::new(),
            suggested_rule: None,
            options: Vec::new(),
            suggested_rules: Vec::new(),
            user_only: None,
            worker: None,
            site: None,
        };
        assert_eq!(by("t2", asked), SessionStatus::NeedsAttention);
        assert_eq!(by("root", completed()), SessionStatus::NeedsAttention);
        assert_eq!(by("t1", finished("t1")), SessionStatus::NeedsAttention);
        assert_eq!(by("t2", finished("t2")), SessionStatus::Idle);
        // Tried again on another model: the task's agent starts a turn with no new spawn.
        assert_eq!(by("t2", started()), SessionStatus::Working);
        // Stopped is shown before the subagent that halted.
        assert_eq!(
            by("root", SessionEvent::WorkStopped {}),
            SessionStatus::Paused
        );
    }

    #[test]
    fn a_withdrawn_request_ends_its_wait_with_no_turn_completing() {
        let controls = Controls::new(policy("stop"));
        let event = |event| AgentEvent {
            agent_id: "root".into(),
            event,
        };
        controls.observe(&event(SessionEvent::PermissionRequested {
            request_id: 1,
            tool: "memory_lesson".into(),
            summary: String::new(),
            suggested_rule: None,
            options: Vec::new(),
            suggested_rules: Vec::new(),
            user_only: Some(true),
            worker: None,
            site: None,
        }));
        assert!(controls.is_asking());
        controls.observe(&event(SessionEvent::PermissionWithdrawn {
            request_id: 1,
            reason: "answered".into(),
        }));
        assert!(!controls.is_asking());
    }
}
