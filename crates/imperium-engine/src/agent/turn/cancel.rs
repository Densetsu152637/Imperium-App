//! Cancelling the root's running turn (`Session::cancel_turn`): the turn ends instead of being
//! held, every call it left open gets a result, and the session takes its next message.
//!
//! The turn sees the request where it waits and at each safe point, and ends by itself
//! ([`Agent::cancel_turn`]). A turn that does not (a tool call that runs on) is given up by the
//! session, which drops its future where it waits, and is ended from outside
//! ([`Agent::end_abandoned_turn`]).

use imperium_protocol::session::StopCause;

use super::*;
use crate::status::cancelled_text;

/// What a call reads that the cancelled turn had asked for but not begun.
pub(in crate::agent) const CANCELLED_BEFORE_RUNNING: &str =
    "The turn was cancelled before this call ran; it was not run.";

/// What a call reads that was running when the cancelled turn was given up.
const CANCELLED_WHILE_RUNNING: &str = "Outcome unknown, check before repeating: the turn was \
     cancelled while this call ran, and the call was ended where it stood. It may have finished \
     partly or wholly. It is not run again automatically.";

/// Where the root's last turn stands in the session's record.
#[derive(Debug, PartialEq, Eq)]
enum Recorded {
    /// No event of it was recorded: its message never started a turn.
    NotBegun,
    /// It began and has not ended.
    Open,
    /// It ended by itself.
    Ended,
}

/// What `history` says of the root turn that was to begin after its first `since` events.
fn recorded_turn(history: &[AgentEvent], since: usize) -> Recorded {
    let last = history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, event)| event.agent_id == ROOT_AGENT)
        .find_map(|(index, event)| match event.event {
            SessionEvent::TurnStarted { .. } => Some((index, true)),
            SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. } => {
                Some((index, false))
            }
            _ => None,
        });
    match last {
        Some((_, true)) => Recorded::Open,
        Some((index, false)) if index >= since => Recorded::Ended,
        _ => Recorded::NotBegun,
    }
}

/// The calls of the last round of `messages` that have no result, with how many results the
/// round has. Empty when the conversation does not end in a round with open calls.
fn open_calls(messages: &[ChatMessage]) -> (usize, Vec<ToolCall>) {
    let results = messages
        .iter()
        .rev()
        .take_while(|message| matches!(message, ChatMessage::Tool { .. }))
        .count();
    let Some(ChatMessage::Assistant { tool_calls, .. }) = messages
        .len()
        .checked_sub(results + 1)
        .and_then(|index| messages.get(index))
    else {
        return (results, Vec::new());
    };
    (
        results,
        tool_calls.get(results..).unwrap_or_default().to_vec(),
    )
}

impl Agent {
    /// Who asked for this agent's running turn to be cancelled. Only the root's own turn is
    /// cancelled this way: a subagent, or a question's fork, never sees the request.
    pub(in crate::agent) fn cancel_asked(&self) -> Option<StopCause> {
        if self.fork.is_some() {
            return None;
        }
        if self.id == ROOT_AGENT {
            return self.shared.controls.cancel_asked();
        }
        // A subagent is cancelled only where it was taken over (escalation).
        self.shared
            .escalation
            .is_cancelled(&self.id)
            .then(StopCause::default)
    }

    /// Resolves once this agent's running turn is asked to be cancelled; never for an agent
    /// whose turn is not cancelled this way.
    pub(in crate::agent) async fn cancelled(&self) {
        self.cancel_signalled().await;
    }

    /// [`Agent::cancelled`] as a future that borrows nothing of the agent, for a wait beside
    /// one that borrows it mutably.
    pub(in crate::agent) fn cancel_signalled(
        &self,
    ) -> impl std::future::Future<Output = ()> + Send + use<> {
        // `None`: this turn is never cancelled this way.
        let shared = (self.fork.is_none()
            && (self.id == ROOT_AGENT || self.shared.escalation.bound()))
        .then(|| Arc::clone(&self.shared));
        let id = self.id.clone();
        async move {
            let Some(shared) = shared else {
                return std::future::pending().await;
            };
            if id != ROOT_AGENT {
                return shared.escalation.until_cancelled(&id).await;
            }
            let mut cancel = shared.controls.cancel_signal();
            if cancel.wait_for(|cause| cause.is_some()).await.is_err() {
                // The session is gone: nobody cancels anything any more.
                std::future::pending::<()>().await;
            }
        }
    }

    /// Ends the turn as cancelled, at a point where every call has its result.
    pub(in crate::agent) fn cancel_turn(&self, cause: StopCause, usage: Usage) -> TurnOutcome {
        self.checkpoint();
        self.fail_stopped(cancelled_text(cause).into(), usage, Some(cause))
    }

    /// Ends a cancelled turn whose run the session gave up where it waited (its future was
    /// dropped): what the dropped call left behind is cleared, every call without a result gets
    /// one that says its outcome is unknown, and the turn is told as cancelled, once. `since` is
    /// how many events the session had recorded before the turn ran; `text` is its message, for a
    /// turn that was given up before it was told as started (`None` for a turn that goes on from
    /// an earlier run).
    pub(crate) fn end_abandoned_turn(&mut self, since: usize, text: Option<String>) {
        let cause = self.shared.controls.cancel_asked().unwrap_or_default();
        // A program the dropped call ran, and reads run ahead for calls that never came.
        self.end_program();
        self.clear_prefetched();
        let recorded = self.shared.emitter.with_history_since(since, recorded_turn);
        // Open calls are in the conversation only once the turn began.
        let closed = self.close_open_calls();
        if recorded == Recorded::NotBegun
            && let Some(text) = text
        {
            self.emit(SessionEvent::TurnStarted {
                text,
                attachments: Vec::new(),
            });
        }
        if recorded != Recorded::Ended {
            self.emit(SessionEvent::TurnFailed {
                message: cancelled_text(cause).into(),
                stopped: Some(cause),
                reason: None,
            });
        }
        if closed > 0 {
            tracing::debug!(agent = %self.id, closed, "closed the calls a cancelled turn left open");
        }
    }

    /// Gives every call of the conversation's last round that has no result one: the first was
    /// running (or waiting to), the others never began. Each is told as finished, so no client
    /// shows it as still running. Returns how many were closed.
    fn close_open_calls(&mut self) -> usize {
        let (_, open) = open_calls(&self.messages);
        let first = self.messages.len();
        for (index, call) in open.iter().enumerate() {
            let text = if index == 0 {
                CANCELLED_WHILE_RUNNING
            } else {
                CANCELLED_BEFORE_RUNNING
            };
            self.emit(SessionEvent::ToolFinished {
                call_id: call.id.clone(),
                ok: false,
                output: text.to_owned(),
                tool: Some(effective_call(call).function.name.clone()),
                duration_ms: None,
            });
            self.messages.push(ChatMessage::Tool {
                tool_call_id: call.id.clone(),
                content: text.to_owned(),
            });
        }
        self.scope_messages_from(first);
        open.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str) -> ToolCall {
        serde_json::from_value(json!({
            "id": id,
            "type": "function",
            "function": {"name": "read_file", "arguments": "{}"},
        }))
        .unwrap()
    }

    fn assistant(ids: &[&str]) -> ChatMessage {
        ChatMessage::Assistant {
            content: None,
            tool_calls: ids.iter().map(|id| call(id)).collect(),
        }
    }

    fn result(id: &str) -> ChatMessage {
        ChatMessage::Tool {
            tool_call_id: id.into(),
            content: "ok".into(),
        }
    }

    fn by(agent: &str, event: SessionEvent) -> AgentEvent {
        AgentEvent {
            agent_id: agent.into(),
            event,
        }
    }

    fn started() -> SessionEvent {
        SessionEvent::TurnStarted {
            text: "go".into(),
            attachments: Vec::new(),
        }
    }

    fn failed() -> SessionEvent {
        SessionEvent::TurnFailed {
            message: "no".into(),
            stopped: None,
            reason: None,
        }
    }

    #[test]
    fn the_open_calls_are_those_of_the_last_round_without_a_result() {
        let user = ChatMessage::user("go");
        // No round at all, and a round that is complete.
        assert!(open_calls(std::slice::from_ref(&user)).1.is_empty());
        let done = [user.clone(), assistant(&["a"]), result("a")];
        assert!(open_calls(&done).1.is_empty());
        // A round with one result of three: the other two are open, in call order.
        let part = [user.clone(), assistant(&["a", "b", "c"]), result("a")];
        let (results, open) = open_calls(&part);
        assert_eq!(results, 1);
        let ids: Vec<&str> = open.iter().map(|call| call.id.as_str()).collect();
        assert_eq!(ids, ["b", "c"]);
        // An earlier round's calls are never open.
        let later = [user, assistant(&["a"]), result("a"), assistant(&["d"])];
        let ids: Vec<String> = open_calls(&later).1.into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["d"]);
    }

    #[test]
    fn a_turn_is_told_as_cancelled_once_whatever_was_recorded_of_it() {
        let earlier = [by("root", started()), by("root", failed())];
        // Nothing of the new turn was recorded: an earlier turn's end is not this one's.
        assert_eq!(recorded_turn(&earlier, 2), Recorded::NotBegun);
        assert_eq!(recorded_turn(&[], 0), Recorded::NotBegun);
        // It began, and a subagent's turn events are not the root's.
        let open = [
            by("root", started()),
            by("root", failed()),
            by("root", started()),
            by("t1", failed()),
        ];
        assert_eq!(recorded_turn(&open, 2), Recorded::Open);
        // It ended by itself as the session gave it up.
        let ended = [by("root", started()), by("root", failed())];
        assert_eq!(recorded_turn(&ended, 0), Recorded::Ended);
    }
}
