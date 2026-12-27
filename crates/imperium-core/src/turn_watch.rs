//! Reading a turn back from a session's history, for a subscriber that lagged: what it said,
//! what it still asks, and whether it ended.

use imperium_engine::Session;
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// How often an open review or wait looks at the history, lag or no lag.
pub(crate) const RECONCILE_EVERY: Duration = Duration::from_secs(10);

/// A turn as the history has it.
#[derive(Debug, Default)]
pub(crate) struct Turn {
    /// Everything the root agent wrote in it.
    pub(crate) reply: String,
    /// What it wrote after its last tool call.
    pub(crate) last: String,
    /// Permission requests and questions of any agent, in order.
    pub(crate) asks: Vec<AgentEvent>,
    pub(crate) end: Option<Result<(), String>>,
}

/// The latest turn whose message `is_ours`; `None` while it has not started. The failure a
/// restart left on a cut-off turn does not end it.
pub(crate) fn read_turn(history: &[AgentEvent], is_ours: impl Fn(&str) -> bool) -> Option<Turn> {
    let start = history.iter().rposition(|event| {
        event.agent_id == ROOT_AGENT
            && matches!(&event.event, SessionEvent::TurnStarted { text, .. } if is_ours(text))
    })?;
    let mut turn = Turn::default();
    for event in &history[start + 1..] {
        let root = event.agent_id == ROOT_AGENT;
        match &event.event {
            SessionEvent::PermissionRequested { .. } | SessionEvent::QuestionsAsked { .. } => {
                turn.asks.push(event.clone())
            }
            SessionEvent::TextDelta { text } if root => {
                turn.reply.push_str(text);
                turn.last.push_str(text);
            }
            SessionEvent::ToolStarted { .. } if root => turn.last.clear(),
            SessionEvent::TurnCompleted { .. } if root => {
                turn.end = Some(Ok(()));
                break;
            }
            SessionEvent::TurnFailed { message, .. }
                if root && !imperium_engine::cut_off_by_restart(message) =>
            {
                turn.end = Some(Err(message.clone()));
                break;
            }
            // Another turn began: this one is over.
            SessionEvent::TurnStarted { .. } if root => {
                turn.end = Some(Ok(()));
                break;
            }
            _ => {}
        }
    }
    Some(turn)
}

/// Whether the request has not been put in the approvals list yet, noting that it now is: a
/// request seen both live and in the history gets one card.
pub(crate) fn first_bridge(session: &Arc<Session>, request_id: u64) -> bool {
    static BRIDGED: Mutex<Vec<(Weak<Session>, u64)>> = Mutex::new(Vec::new());
    let mut bridged = BRIDGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut known = false;
    bridged.retain(|(held, id)| {
        let Some(held) = held.upgrade() else {
            return false;
        };
        if Arc::ptr_eq(&held, session) && *id == request_id {
            known = true;
            return true;
        }
        held.request_pending(*id)
    });
    if !known {
        bridged.push((Arc::downgrade(session), request_id));
    }
    !known
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn event(value: Value) -> AgentEvent {
        AgentEvent {
            agent_id: ROOT_AGENT.to_string(),
            event: serde_json::from_value(value).expect("a session event"),
        }
    }

    fn text(text: &str) -> AgentEvent {
        event(json!({"type": "text_delta", "text": text}))
    }

    #[test]
    fn a_missed_turn_is_read_back_from_the_history() {
        let started = |text: &str| event(json!({"type": "turn_started", "text": text}));
        let mut history = vec![started("earlier"), text("old"), started("brief")];
        history.push(text("working"));
        let open = read_turn(&history, |t| t == "brief").unwrap();
        assert_eq!(open.reply, "working");
        assert!(open.end.is_none());
        history.push(event(json!({
            "type": "turn_failed", "message": "boom"
        })));
        let ended = read_turn(&history, |t| t == "brief").unwrap();
        assert_eq!(ended.end, Some(Err("boom".into())));
        assert!(read_turn(&history, |t| t == "not sent yet").is_none());
    }
}
