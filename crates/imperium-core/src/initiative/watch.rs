//! Watching an agent's session: ending reviews when their turn ends, and telling the daemon which
//! turns are initiative turns.

use crate::DaemonState;
use imperium_api::time::unix_ms;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use std::sync::Arc;
use tokio::sync::broadcast;

use super::prompt;
use super::run::{conclude, conclude_review, discard};

/// Whether the agent's running turn answers a report the daemon sent about a session it started
/// on its own initiative. Told by the id of the message the turn answers, so it cannot be
/// confused with another message's turn, whatever the message says or when it arrives.
pub(crate) fn follow_up_turn(daemon: &DaemonState, agent_id: &str) -> bool {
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

/// Called when an agent's session starts (after a restart too). A review cut off by the restart
/// never runs again: its session is archived. A review open in the old form, in the agent's own
/// conversation, is closed the same way: its held turn is given up.
pub(crate) fn restore_review(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    session: &Arc<imperium_engine::Session>,
) {
    let book = daemon.initiative();
    // Reports answered before the restart are not waited for.
    prune_reports(daemon, agent_id, session);
    // The agent's session restarting does not end a review that is running beside it.
    if book.is_reviewing(agent_id) {
        return;
    }
    let Some(marked) = book.review_marker(agent_id) else {
        return;
    };
    if marked == session.id() {
        session.abandon_kept_turn();
    } else {
        book.note_review_session(&marked);
        discard(daemon, &marked);
    }
    book.set_review_marker(agent_id, None);
    book.finish_review(
        agent_id,
        unix_ms(),
        false,
        Some("the review was cut off by a restart".to_string()),
    );
}

/// Watches a review's own session: what its agents ask goes to the approval queue, and the end
/// of its turn concludes the review.
pub(super) fn watch_review(
    daemon: &Arc<DaemonState>,
    agent_id: String,
    session_id: String,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let weak = Arc::downgrade(daemon);
    tokio::spawn(async move {
        let every = crate::turn_watch::RECONCILE_EVERY;
        let mut look = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            let received = tokio::select! {
                received = events.recv() => received,
                _ = look.tick() => Err(broadcast::error::RecvError::Lagged(0)),
            };
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            let book = daemon.initiative();
            let current = book.review_marker(&agent_id).as_deref() == Some(session_id.as_str());
            if !current || !book.is_reviewing(&agent_id) {
                return;
            }
            match received {
                Ok(event) => handle_review_event(&daemon, &agent_id, &session_id, event),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(fresh) = reconcile(&daemon, &agent_id, &session_id) {
                        events = fresh;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    conclude_review(
                        &daemon,
                        &agent_id,
                        Err("the review's session ended".into()),
                        false,
                    );
                    return;
                }
            }
        }
    });
}

/// Reads the review's turn back from its session after events were lost.
fn reconcile(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    session_id: &str,
) -> Option<broadcast::Receiver<AgentEvent>> {
    let session = daemon.session(session_id)?;
    let (history, fresh) = session.subscribe_with_history();
    let book = daemon.initiative();
    let sent = book.review_sent(agent_id)?;
    // A review whose turn has not begun keeps the old receiver, which will see it start.
    let turn = crate::turn_watch::read_turn(&history, |t| t == sent)?;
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
    Some(fresh)
}

/// What one event of a review's session means.
fn handle_review_event(
    daemon: &Arc<DaemonState>,
    agent_id: &str,
    session_id: &str,
    event: AgentEvent,
) {
    let book = daemon.initiative();
    let root = event.agent_id == ROOT_AGENT;
    match event.event {
        // Whoever started the turn, what its agents ask also goes to the approval queue: nobody
        // may be watching the session.
        SessionEvent::PermissionRequested {
            request_id,
            tool,
            summary,
            ..
        } => {
            if let Some(session) = daemon.session(session_id) {
                daemon.bridge_permission(&session, &event.agent_id, request_id, &tool, summary);
            }
        }
        SessionEvent::QuestionsAsked {
            request_id,
            questions,
        } => {
            if let Some(session) = daemon.session(session_id) {
                daemon.bridge_questions(&session, &event.agent_id, request_id, questions);
            }
        }
        SessionEvent::TurnStarted { text, .. } if root && text.starts_with(prompt::MARKER) => {
            book.mark_review_started(agent_id)
        }
        SessionEvent::TextDelta { text } if root => book.push_review_text(agent_id, &text),
        SessionEvent::TurnCompleted { .. } if root => turn_ended(daemon, agent_id, Ok(())),
        SessionEvent::TurnFailed { message, .. } if root => {
            turn_ended(daemon, agent_id, Err(message))
        }
        _ => {}
    }
}

/// The review's turn ended.
fn turn_ended(daemon: &Arc<DaemonState>, agent_id: &str, result: Result<(), String>) {
    if daemon.initiative().review_started(agent_id) && !daemon.initiative().is_closing(agent_id) {
        conclude(daemon, agent_id, result);
    }
}

/// Watches an agent's own session for as long as it lives: it answers (through the approval
/// queue) what a follow-up turn asks, forgets answered reports, and notes the user talking to the
/// agent (that counts as the user being active).
pub(crate) fn watch_agent(
    daemon: &Arc<DaemonState>,
    agent_id: String,
    mut events: broadcast::Receiver<AgentEvent>,
) {
    let weak = Arc::downgrade(daemon);
    tokio::spawn(async move {
        loop {
            let received = events.recv().await;
            let Some(daemon) = weak.upgrade() else {
                return;
            };
            match received {
                Ok(event) => handle_event(&daemon, &agent_id, event),
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(session) = daemon.project_agents().agent(&agent_id) {
                        let (history, fresh) = session.subscribe_with_history();
                        if follow_up_turn(&daemon, &agent_id)
                            && let Some(turn) = crate::turn_watch::read_turn(&history, |_| true)
                            && turn.end.is_none()
                        {
                            for ask in turn.asks {
                                daemon.answer_missed(&session, ask);
                            }
                        }
                        events = fresh;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}

/// What one event of an agent's own session means for initiative.
fn handle_event(daemon: &Arc<DaemonState>, agent_id: &str, event: AgentEvent) {
    let book = daemon.initiative();
    let root = event.agent_id == ROOT_AGENT;
    crate::agent_store::status::observe(daemon, agent_id, &event);
    match event.event {
        SessionEvent::PermissionRequested {
            request_id,
            tool,
            summary,
            ..
        } if follow_up_turn(daemon, agent_id) => {
            if let Some(session) = daemon.project_agents().agent(agent_id) {
                daemon.bridge_permission(&session, &event.agent_id, request_id, &tool, summary);
            }
        }
        SessionEvent::QuestionsAsked {
            request_id,
            questions,
        } if follow_up_turn(daemon, agent_id) => {
            if let Some(session) = daemon.project_agents().agent(agent_id) {
                crate::state::answer_with_recommendations(&session, request_id, &questions);
            }
        }
        SessionEvent::TurnStarted { .. } if root && !follow_up_turn(daemon, agent_id) => {
            // Not the daemon's: the user is talking to the agent.
            book.note_user_chat(agent_id, unix_ms());
        }
        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } if root => {
            prune_agent_reports(daemon, agent_id)
        }
        _ => {}
    }
}
