//! What a turn does before it starts when it cannot run, and the events a Ratio harness's
//! calls become.

use super::*;

impl Agent {
    /// A turn refused before it starts: the conversation holds labelled data an earlier turn
    /// read, and the model is hosted. Nothing is sent and the message is not kept.
    pub(super) fn refuse_labelled(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
    ) -> TurnOutcome {
        let message = format!(
            "this conversation holds labelled (secret) data an earlier turn read, so it is \
             never sent to the hosted model {}; use a local model for this session",
            self.model.spec
        );
        self.refuse_turn(text, attachments, message)
    }

    /// Fails a turn before it starts, with `message` as the reason. Nothing is sent and the
    /// user's message is not kept.
    pub(super) fn refuse_turn(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        message: String,
    ) -> TurnOutcome {
        let shown = self.shown.take().unwrap_or(text);
        self.emit(SessionEvent::TurnStarted {
            text: shown,
            attachments,
        });
        self.emit(SessionEvent::TurnFailed {
            message: message.clone(),
            stopped: None,
            reason: None,
        });
        self.outcome(message, false, Usage::default())
    }
}

/// The session's events for what a Ratio harness does: its reply text as it streams, its
/// agents' model calls and a conversation becoming labelled.
pub(super) struct RatioEvents {
    shared: Arc<Shared>,
    agent: String,
    /// The text streamed in this turn, so the reply is not shown twice.
    streamed: Arc<Mutex<String>>,
    proposals: Mutex<std::collections::HashMap<String, Option<Proposal>>>,
}

impl RatioEvents {
    /// The events of `agent`'s harness calls.
    pub(super) fn new(shared: Arc<Shared>, agent: String) -> Self {
        Self {
            shared,
            agent,
            streamed: Arc::default(),
            proposals: Mutex::default(),
        }
    }
}

impl RatioEvents {
    /// The handle on what this turn streamed.
    pub(super) fn streamed(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.streamed)
    }
}

/// What of a harness's `reply` the streamed text has not shown: nothing when it ends with the
/// reply, the rest when the reply goes on from it, else the whole reply, set apart.
pub(super) fn unshown(streamed: &str, reply: &str) -> Option<String> {
    let (shown, said) = (streamed.trim(), reply.trim());
    if said.is_empty() || shown.ends_with(said) {
        return None;
    }
    Some(match said.strip_prefix(shown) {
        _ if shown.is_empty() => reply.to_owned(),
        Some(rest) => rest.to_owned(),
        None => format!("\n\n{said}"),
    })
}

impl crate::ratio::TextSink for RatioEvents {
    fn delta(&self, text: &str) {
        lock(&self.streamed).push_str(text);
        self.shared.emitter.emit(
            &self.agent,
            SessionEvent::TextDelta {
                text: text.to_owned(),
            },
        );
    }
}

#[derive(PartialEq)]
struct ProposedEdit {
    name: String,
    arguments: serde_json::Value,
}

impl ProposedEdit {
    fn from_call(call: &ToolCall) -> Option<Self> {
        let effective = effective_call(call);
        if !matches!(
            effective.function.name.as_str(),
            "write_file" | "edit_file" | "run_script"
        ) {
            return None;
        }
        Some(Self {
            name: effective.function.name.clone(),
            arguments: serde_json::from_str(&effective.function.arguments).ok()?,
        })
    }
}

struct Proposal {
    edit: ProposedEdit,
    model: String,
}

impl crate::ratio::Observer for RatioEvents {
    fn proposed_edits(&self, model: &str, calls: &[ToolCall]) {
        let mut proposals = lock(&self.proposals);
        for call in calls {
            if let Some(edit) = ProposedEdit::from_call(call) {
                // Multiple frames can reuse a provider's id. An ambiguous match earns no credit.
                proposals
                    .entry(call.id.clone())
                    .and_modify(|p| *p = None)
                    .or_insert_with(|| {
                        Some(Proposal {
                            edit,
                            model: model.to_owned(),
                        })
                    });
            }
        }
    }

    fn edit_model(&self, id: &str, name: &str, arguments: &str) -> Option<String> {
        let proposal = lock(&self.proposals).remove(id)??;
        let call = ToolCall {
            id: id.to_owned(),
            kind: "function".to_owned(),
            function: imperium_api::FunctionCall {
                name: name.to_owned(),
                arguments: arguments.to_owned(),
            },
        };
        (proposal.edit == ProposedEdit::from_call(&call)?).then_some(proposal.model)
    }

    fn call_started(&self, agent: &str, harness: &str, model: &str) {
        self.shared.emitter.emit(
            &self.agent,
            SessionEvent::HarnessCallStarted {
                agent: agent.to_owned(),
                harness: harness.to_owned(),
                model: model.to_owned(),
            },
        );
    }

    fn call_completed(&self, done: &crate::ratio::CallDone) {
        self.shared.emitter.emit(
            &self.agent,
            SessionEvent::HarnessCallCompleted {
                agent: done.agent.clone(),
                harness: done.harness.clone(),
                model: done.model.clone(),
                usage: TokenUsage {
                    prompt_tokens: done.usage.input_tokens,
                    completion_tokens: done.usage.output_tokens,
                    cached_tokens: 0,
                },
                finish: done.finish.to_owned(),
                duration_ms: done.duration_ms,
            },
        );
    }

    fn conversation_labelled(&self, conv: i64, message: usize, labels: u32) {
        self.shared.emitter.emit(
            &self.agent,
            SessionEvent::ConversationLabelled {
                conversation: u64::try_from(conv).unwrap_or(0),
                message: message as u64,
                labels,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{ProposedEdit, unshown};
    use crate::agent::{test_call, test_proxied};

    #[test]
    fn credit_matches_effective_edits_and_ignores_wrapped_reads() {
        let args = serde_json::json!({"path":"a","content":"new"});
        let direct = test_call("id", "write_file", &args.to_string());
        let wrapped = test_proxied("id", "write_file", args);
        let read = test_proxied("id", "read_file", serde_json::json!({"path":"a"}));
        assert!(ProposedEdit::from_call(&direct).is_some());
        assert!(ProposedEdit::from_call(&direct) == ProposedEdit::from_call(&wrapped));
        assert!(ProposedEdit::from_call(&read).is_none());
    }

    #[test]
    fn only_what_was_not_streamed_is_shown() {
        assert_eq!(unshown("done\n", "done"), None);
        assert_eq!(unshown("anything", "  "), None);
        assert_eq!(unshown("", "count is 3").as_deref(), Some("count is 3"));
        assert_eq!(unshown("done", "done\nOpen").as_deref(), Some("\nOpen"));
        assert_eq!(unshown("draft", "unknown").as_deref(), Some("\n\nunknown"));
    }
}
