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
}

impl RatioEvents {
    /// The events of `agent`'s harness calls.
    pub(super) fn new(shared: Arc<Shared>, agent: String) -> Self {
        Self { shared, agent }
    }
}

impl crate::ratio::TextSink for RatioEvents {
    fn delta(&self, text: &str) {
        self.shared.emitter.emit(
            &self.agent,
            SessionEvent::TextDelta {
                text: text.to_owned(),
            },
        );
    }
}

impl crate::ratio::Observer for RatioEvents {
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
