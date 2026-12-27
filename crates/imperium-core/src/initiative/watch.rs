//! Watching an agent's session: ending reviews when their turn ends, and telling the daemon which
//! turns are initiative turns.

use crate::DaemonState;
use imperium_api::time::unix_ms;
use imperium_protocol::initiative::Initiative;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use std::sync::Arc;
use tokio::sync::broadcast;

use super::run::{conclude, conclude_review, set_review_mode};
use super::{Review, prompt};

/// Whether the agent's running turn answers a report the daemon sent about a session it started
/// on its own initiative. Told by the id of the message the turn answers, so it cannot be
/// confused with another message's turn, whatever the message says or when it arrives.
pub(super) fn follow_up_turn(daemon: &DaemonState, agent_id: &str) -> bool {
    daemon
        .project_agents()
        .agent(agent_id)
        .and_then(|session| session.turn_message())
        .is_some_and(|message_id| daemon.initiative().is_report(agent_id, &message_id))
}

/// Whether the agent's current turn is a review, or the follow-up to a session it started on its
/// own initiative: what it does then is held to the review's tools and limits.
pub(crate) fn initiative_turn(daemon: &DaemonState, agent_id: &str) -> bool {
    daemon.initiative().is_reviewing(agent_id) || follow_up_turn(daemon, agent_id)
}

/// Forgets the reports the agent has answered.
fn prune_reports(daemon: &DaemonState, agent_id: &str, session: &imperium_engine::Session) {
    let mut keep: Vec<String> = session
        .queue(None)
        .map(|queued| queued.into_iter().map(|message| message.id).collect())
        .unwrap_or_default();
    keep.extend(session.turn_message());
    daemon.initiative().keep_reports(agent_id, &keep);
}

/// [`prune_reports`] for the agent's running session.
fn prune_agent_reports(daemon: &DaemonState, agent_id: &str) {
    if let Some(session) = daemon.project_agents().agent(agent_id) {
        prune_reports(daemon, agent_id, &session);
    }
}

/// Called when an agent's session starts (after a restart too): a review that was stopped before
/// the daemon went down is restored, so the agent stays in plan mode with the review's tools
/// until its next turn ends. A review that was not stopped was cut off with its turn (the engine
/// fails that turn), and leaves nothing to restore.
pub(crate) fn restore_review(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    session: &Arc<imperium_engine::Session>,
) {
    let book = daemon.initiative();
    // Reports answered before the restart are not waited for.
    prune_reports(daemon, agent_id, session);
    let Some(marked) = book.review_marker(agent_id) else {
        return;
    };
    if marked != session.id() || !session.is_stopped() {
        book.set_review_marker(agent_id, None);
        return;
    }
    let restored = book.begin_review(
        agent_id,
        Review {
            mode: Initiative::Suggest,
            max_suggestions: 0,
            added: 0,
            digest_given: false,
            digest_attempted: false,
            before: session.permission_mode(),
            session_id: session.id().to_string(),
            started: true,
            message: String::new(),
            closing: false,
            reply: String::new(),
            done: None,
        },
    );
    if restored {
        // Restricted in memory alone, as when it began: not kept to go on after another restart
        // as it runs. The copy the stop holds stays, and goes on only when someone resumes it.
        session.keep_turns(false);
        set_review_mode(daemon, session, imperium_api::PermissionMode::Plan);
        tracing::info!(agent = agent_id, "a stopped review is restricted again");
    }
}

/// Watches an agent for as long as its session lives: it ends reviews when their turn ends,
/// answers (through the approval queue) what a review's agents ask, tells the daemon which turns
/// are follow-ups to reports of sessions it started on its own initiative (they follow the same
/// limits) and which are the user talking to the agent (that counts as the user being active).
pub(crate) fn watch_agent(
    daemon: &Arc<DaemonState>,
    agent_id: String,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let weak = Arc::downgrade(daemon);
    tokio::spawn(async move {
        let every = crate::turn_watch::RECONCILE_EVERY;
        let mut look = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            let received = tokio::select! {
                received = events.recv() => received,
                _ = look.tick() => {
                    // Only an open review is looked at without a lag.
                    let Some(daemon) = weak.upgrade() else {
                        return;
                    };
                    if !daemon.initiative().is_reviewing(&agent_id) {
                        continue;
                    }
                    Err(broadcast::error::RecvError::Lagged(0))
                }
            };
            let event = match received {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let Some(daemon) = weak.upgrade() else {
                        return;
                    };
                    if let Some(fresh) = reconcile(&daemon, &agent_id) {
                        events = fresh;
                    }
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    // The session is gone (the agent restarted, or was deleted): a review that
                    // was running on it cannot end any other way.
                    if let Some(daemon) = weak.upgrade() {
                        // The review is not over if the session comes back stopped (a restart).
                        conclude_review(
                            &daemon,
                            &agent_id,
                            Err("the agent's session ended during the review".into()),
                            false,
                        );
                    }
                    return;
                }
            };
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            handle_event(&daemon, &agent_id, event);
        }
    });
}

/// Reads the agent's turn back from its session after events were lost: an open review is
/// closed, and what its turn still asks is answered. Returns the receiver to go on with.
fn reconcile(daemon: &Arc<DaemonState>, agent_id: &str) -> Option<broadcast::Receiver<AgentEvent>> {
    let session = daemon.project_agents().agent(agent_id)?;
    let (history, fresh) = session.subscribe_with_history();
    let book = daemon.initiative();
    if book.is_reviewing(agent_id) {
        let sent = book.review_sent(agent_id)?;
        let turn = crate::turn_watch::read_turn(&history, |t| t == sent);
        // A review still waiting its turn keeps the old receiver, which will see it start.
        let turn = turn?;
        book.mark_review_started(agent_id);
        book.set_review_text(agent_id, turn.reply);
        match turn.end {
            Some(end) => turn_ended(daemon, agent_id, end),
            None => {
                for ask in turn.asks {
                    daemon.answer_missed(&session, ask);
                }
            }
        }
    } else if follow_up_turn(daemon, agent_id)
        && let Some(turn) = crate::turn_watch::read_turn(&history, |_| true)
        && turn.end.is_none()
    {
        for ask in turn.asks {
            daemon.answer_missed(&session, ask);
        }
    }
    Some(fresh)
}

/// What one event of an agent's session means for initiative.
fn handle_event(daemon: &Arc<DaemonState>, agent_id: &str, event: AgentEvent) {
    let book = daemon.initiative();
    let root = event.agent_id == ROOT_AGENT;
    crate::agent_store::inbox::observe(daemon, agent_id, &event);
    crate::agent_store::status::observe(daemon, agent_id, &event);
    match event.event {
        // Nobody watches a review: what its agents ask goes to the approval queue.
        SessionEvent::PermissionRequested {
            request_id,
            tool,
            summary,
            ..
        } if initiative_turn(daemon, agent_id) => {
            if let Some(session) = daemon.project_agents().agent(agent_id) {
                daemon.bridge_permission(&session, &event.agent_id, request_id, &tool, summary);
            }
        }
        SessionEvent::QuestionsAsked {
            request_id,
            questions,
        } if initiative_turn(daemon, agent_id) => {
            if let Some(session) = daemon.project_agents().agent(agent_id) {
                crate::state::answer_with_recommendations(&session, request_id, &questions);
            }
        }
        SessionEvent::TurnStarted { text, .. } if root => {
            if text.starts_with(prompt::MARKER) {
                book.mark_review_started(agent_id);
            } else if !follow_up_turn(daemon, agent_id) {
                // Not the daemon's: the user is talking to the agent.
                book.note_user_chat(agent_id, unix_ms());
            }
        }
        SessionEvent::TextDelta { text } if root => book.push_review_text(agent_id, &text),
        SessionEvent::TurnCompleted { .. } if root => turn_ended(daemon, agent_id, Ok(())),
        // The turn a restart cut off is failed when the session comes back; that does not
        // end a review restored as still stopped.
        SessionEvent::TurnFailed { message, .. }
            if root && imperium_engine::cut_off_by_restart(&message) => {}
        SessionEvent::TurnFailed { message, .. } if root => {
            turn_ended(daemon, agent_id, Err(message))
        }
        _ => {}
    }
}

/// The agent's own turn ended: concludes the review it ran, if it was one, and forgets the
/// reports the agent has answered.
fn turn_ended(daemon: &Arc<DaemonState>, agent_id: &str, result: Result<(), String>) {
    if daemon.initiative().review_started(agent_id) && !daemon.initiative().is_closing(agent_id) {
        conclude(daemon, agent_id, result);
    }
    prune_agent_reports(daemon, agent_id);
}
