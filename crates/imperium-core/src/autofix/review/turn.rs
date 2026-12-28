//! The woken turn of the session that owns the pull request: capped from before the message is
//! sent until the turn and its subagents are over.

use imperium_protocol::session::StopCause;
use std::sync::Arc;
use std::time::{Duration, Instant};

use imperium_engine::Session;
use imperium_protocol::methods::SESSION_UPDATED;
use imperium_protocol::session::{AgentEvent, AgentStatus, ROOT_AGENT, SessionEvent};
use tokio::sync::broadcast;

use super::owner::ready_after_cap;
#[cfg(feature = "testing")]
use super::testing;
use crate::DaemonState;
use crate::budgets::SOURCE_AUTOFIX;

/// How long a wake turn may take.
pub(super) const WAKE_TIMEOUT: Duration = Duration::from_secs(1800);

/// How the owner's turn ended.
pub(super) enum Owned {
    /// The woken turn ended, with the model's final text.
    Done(String),
    /// Something else had the session (a turn of the user's started first): nothing was sent, or
    /// the wake message was taken back out of the queue, and the work goes back.
    Raced,
    Failed(String),
    /// It stopped before the turn started (a budget stop, a session that closed): nothing
    /// ran, so the merge the daemon started can be put back.
    NotStarted(String),
}

/// Waits for the turn the wake message starts. Permission requests become approvals (once the
/// wake's own turn runs), and a question the model asks the user is left for the user to
/// answer. Turn events before the turn of `id` started (a turn of the user's own) are not the
/// wake's: if one starts first, the wake message is taken back out of the queue and `Ok(true)`
/// says so; `Ok(false)` is the wake's own turn ending. Archiving or deleting the session stops
/// its turn for good, so callers also end the wait then ([`DaemonState::until_gone`]).
#[allow(clippy::too_many_arguments)]
pub(super) async fn follow(
    state: Option<&Arc<DaemonState>>,
    session: &Arc<Session>,
    events: &mut broadcast::Receiver<AgentEvent>,
    prompt: &str,
    id: &str,
    started: &mut bool,
    reply: &mut String,
    on_start: &(dyn Fn() + Sync),
) -> Result<bool, String> {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return Err("the session ended".into()),
        };
        let root = event.agent_id == ROOT_AGENT;
        match event.event {
            SessionEvent::PermissionRequested {
                request_id,
                tool,
                summary,
                ..
            } if *started => {
                if let Some(state) = state {
                    state.bridge_permission(session, &event.agent_id, request_id, &tool, summary);
                }
            }
            SessionEvent::TurnStarted { text, .. } if root && !*started => {
                if text == prompt || session.turn_message().as_deref() == Some(id) {
                    *started = true;
                    on_start();
                } else if session.remove_queued(None, id).is_ok() {
                    return Ok(true);
                }
            }
            SessionEvent::TextDelta { text } if root && *started => reply.push_str(&text),
            SessionEvent::TurnCompleted { .. } if root && *started => return Ok(false),
            SessionEvent::TurnFailed { message, .. } if root && *started => return Err(message),
            _ => {}
        }
    }
}

/// How the wait for a session's subagents ended.
pub(super) enum Settled {
    /// None of them is working.
    Done,
    /// The time ran out first.
    TimedOut,
    /// The session was archived or deleted: they are stopped for good, and nothing resumes them.
    Gone(String),
}

/// Waits until no subagent of the session is working, or the session is gone. A paused one is
/// cancelled: it would run on the session's permissions again when resumed. They share the
/// session's permissions, so the cap stays on until they are done. `None` waits without limit. A
/// session is woken only when none of its subagents is working or paused ([`ready`]), so the
/// paused ones cancelled here are the wake's own.
pub(super) async fn settle_agents(
    state: &DaemonState,
    session: &Arc<Session>,
    within: Option<Duration>,
) -> Settled {
    tokio::select! {
        biased;
        settled = settled_within(session, within) => {
            if settled { Settled::Done } else { Settled::TimedOut }
        }
        why = state.until_gone(session) => Settled::Gone(why),
    }
}

/// [`settle_agents`] for a session that stays: whether they were done in time.
async fn settled_within(session: &Session, within: Option<Duration>) -> bool {
    let deadline = within.map(|within| Instant::now() + within);
    loop {
        let mut working = false;
        for agent in session.agents() {
            if agent.agent_id == ROOT_AGENT {
                continue;
            }
            match agent.status {
                AgentStatus::Running => working = true,
                AgentStatus::Paused => {
                    let _ = session.cancel_agent(&agent.agent_id);
                }
                _ => {}
            }
        }
        if !working {
            return true;
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Denies what the session still waits for, and the approval cards that stand for it (found by
/// the session id stored with each card, never by their text). The cards of a session that is
/// gone went with it: any under its id now are another run's.
pub(super) fn deny_waiting(state: &DaemonState, session: &Arc<Session>) {
    session.deny_pending_requests();
    if state.is_live(session) {
        state.approvals().deny_session(session.id(), "tool");
    }
}

/// Runs `work` for at most `timeout`; `None` when the time ran out first.
pub(crate) async fn in_time<T>(
    _session: &str,
    timeout: Duration,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    #[cfg(feature = "testing")]
    let work = async {
        let expiry = testing::turn_expiry(_session);
        tokio::select! {
            biased;
            output = work => Some(output),
            () = expiry.notified() => None,
        }
    };
    #[cfg(not(feature = "testing"))]
    let work = async { Some(work.await) };
    tokio::time::timeout(timeout, work).await.ok().flatten()
}

/// Tells clients the session's mode may have changed (the cap shows as `ask`). Not for an
/// archived or deleted session: its summary here would list it as running again.
pub(super) fn announce_session(state: &DaemonState, session: &Arc<Session>) {
    if !state.is_live(session) {
        return;
    }
    state.announce(SESSION_UPDATED, state.summary(session));
}

/// What a wake holds on the owning session while its turn runs: the cap, and the tag that
/// counts the session's model calls toward the auto-fix budget. Both go when this is dropped.
pub(super) struct Hold {
    _cap: crate::permissions::TurnCap,
    state: Arc<DaemonState>,
    session_id: String,
}

impl Hold {
    /// Takes the cap and tags the session's model calls as auto-fix's.
    pub(super) fn new(
        state: &Arc<DaemonState>,
        session: &Session,
        cap: crate::permissions::TurnCap,
    ) -> Self {
        state.budgets().tag_session(session.id(), SOURCE_AUTOFIX);
        Hold {
            _cap: cap,
            state: Arc::clone(state),
            session_id: session.id().to_string(),
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        // The session's model calls are recorded from its events by another task, a moment
        // after they happen: the tag stays a little longer so the turn's last calls count.
        let (state, id) = (Arc::downgrade(&self.state), self.session_id.clone());
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    tokio::time::sleep(UNTAG_AFTER).await;
                    if let Some(state) = state.upgrade() {
                        state.budgets().untag_session(&id);
                    }
                });
            }
            Err(_) => self.state.budgets().untag_session(&id),
        }
    }
}

/// Stops counting `session_id`'s model calls toward the auto-fix budget after
/// [`UNTAG_AFTER`], once the calls of the turn that just ended are recorded.
pub(crate) fn untag_later(state: &Arc<DaemonState>, session_id: &str) {
    let (state, id) = (Arc::downgrade(state), session_id.to_string());
    tokio::spawn(async move {
        tokio::time::sleep(UNTAG_AFTER).await;
        if let Some(state) = state.upgrade() {
            state.budgets().untag_session(&id);
        }
    });
}

/// How long a woken turn's calls keep counting toward the auto-fix budget after it ends.
pub(super) const UNTAG_AFTER: Duration = Duration::from_secs(5);

/// Runs the wake as a turn of the owning session, capped from before the message is sent until
/// the turn and its subagents are over. The cap is applied first, then the session is checked
/// again (a turn of the user's may have started since the first check), then the message is
/// sent under an id that tells its turn from any other. If the turn does not end in time the
/// session is stopped and the cap stays on until the turn really ends, so resuming it later
/// does not run it uncapped.
pub(super) async fn owner_turn(
    state: &Arc<DaemonState>,
    session: &Arc<Session>,
    prompt: &str,
    on_start: &(dyn Fn() + Sync),
) -> Owned {
    let Some(cap) = crate::permissions::TurnCap::apply(session) else {
        return Owned::Raced;
    };
    let hold = Hold::new(state, session, cap);
    announce_session(state, session);
    let mut events = session.subscribe();
    #[cfg(feature = "testing")]
    testing::paused(session.id()).await;
    if !ready_after_cap(session) {
        drop(hold);
        announce_session(state, session);
        return Owned::Raced;
    }
    if let Err(stop) = crate::budgets::check(state, session.id(), false) {
        drop(hold);
        announce_session(state, session);
        return Owned::NotStarted(stop.message);
    }
    // A pull request wake-up adds to the session like any message.
    if let Some(why) = state.handover_refusal(session.id()) {
        drop(hold);
        announce_session(state, session);
        return Owned::NotStarted(why);
    }
    // The id marks the message as one that needs the cap: should it still wait in the queue when
    // the daemon stops, the session does not restore it.
    let id = imperium_engine::turn_capped_id(&session.reserve_message_id());
    if session.send_as(id.clone(), prompt.to_string()).is_err() {
        drop(hold);
        announce_session(state, session);
        return Owned::NotStarted("the session closed before it started".to_string());
    }
    let (mut started, mut reply) = (false, String::new());
    let timeout = WAKE_TIMEOUT;
    let ended = async {
        let turn = follow(
            Some(state),
            session,
            &mut events,
            prompt,
            &id,
            &mut started,
            &mut reply,
            on_start,
        );
        tokio::select! {
            biased;
            ended = turn => ended,
            why = state.until_gone(session) => Err(why),
        }
    };
    let outcome = in_time(session.id(), timeout, ended).await;
    match outcome {
        Some(Ok(true)) => {
            drop(hold);
            announce_session(state, session);
            Owned::Raced
        }
        Some(result) => {
            // The root's turn ended; its subagents may still work under the same permissions.
            match settle_agents(state, session, Some(timeout)).await {
                Settled::Done => {}
                Settled::TimedOut => {
                    stop_and_keep(state, session, hold, events, (&id, prompt), started);
                    return Owned::Failed(
                        "subagents were still working when the wake ended; the session was stopped and stays capped until they end"
                            .to_string(),
                    );
                }
                // They never run again, so nothing is left to cap: the hold goes now.
                Settled::Gone(why) => return Owned::Failed(why),
            }
            drop(hold);
            announce_session(state, session);
            match result {
                Ok(_) => Owned::Done(reply.trim().to_string()),
                Err(message) => Owned::Failed(message),
            }
        }
        None => {
            // Stopping pauses the turn; it would go on uncapped if the cap were lifted now.
            stop_and_keep(state, session, hold, events, (&id, prompt), started);
            Owned::Failed(format!(
                "timed out after {} s; the session was stopped and stays capped until its turn ends",
                timeout.as_secs()
            ))
        }
    }
}

/// Stops the session and denies what it waits for, then keeps `hold` (the cap) until the woken
/// turn has really ended, so resuming it later does not run it uncapped.
fn stop_and_keep(
    state: &Arc<DaemonState>,
    session: &Arc<Session>,
    hold: Hold,
    events: broadcast::Receiver<AgentEvent>,
    turn: (&str, &str),
    started: bool,
) {
    session.stop_for(StopCause::Timeout);
    deny_waiting(state, session);
    keep_until_done(
        Arc::clone(state),
        Arc::clone(session),
        hold,
        events,
        (turn.0.to_string(), turn.1.to_string()),
        started,
    );
}

/// Keeps `hold` until the woken turn has really ended (it may be paused, and runs capped when
/// resumed) and the subagents are done, or the session is gone, then lets go of it.
pub(super) fn keep_until_done(
    state: Arc<DaemonState>,
    session: Arc<Session>,
    hold: Hold,
    mut events: broadcast::Receiver<AgentEvent>,
    (id, prompt): (String, String),
    mut started: bool,
) {
    tokio::spawn(async move {
        // A message that never started is taken out of the queue; if it has just started, its
        // turn is followed to its end like one that had.
        if started || session.remove_queued(None, &id).is_err() {
            let mut reply = String::new();
            let turn = follow(
                None,
                &session,
                &mut events,
                &prompt,
                &id,
                &mut started,
                &mut reply,
                &|| {},
            );
            tokio::select! {
                _ = turn => {}
                _ = state.until_gone(&session) => {}
            }
        }
        settle_agents(&state, &session, None).await;
        drop(hold);
        announce_session(&state, &session);
    });
}
