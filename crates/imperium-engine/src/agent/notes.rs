//! The root agent's side of providers that keep state across turns (a persistent agent's
//! notes): the framed text added to each request, the labels it brings and whether outside text
//! is in the conversation.

use super::*;
use crate::scope_eject::label_of;
use crate::scope_store::Label;

/// The provider's own tool, whose results are its own words.
const NOTES_TOOL: &str = "agent_notes";

/// Whether a result of `tool` may carry text written by someone other than the user. A command's
/// output and a subagent's report may; so does anything unknown.
fn brings_outside_text(tool: &str, provided: bool) -> bool {
    if tool == NOTES_TOOL {
        return false;
    }
    SHELL_TOOLS.contains(&tool)
        || matches!(
            tool,
            "spawn_agent" | "await_tasks" | "ask_agent" | "run_script"
        )
        || !matches!(
            label_of(tool, false, provided),
            Label::Trusted | Label::User | Label::WorkspaceFile
        )
}

impl Agent {
    /// The providers' text for the next request, and the labels that come with it.
    fn framed_blocks(&self) -> (Vec<String>, u32) {
        let mut blocks = Vec::new();
        let mut labels = 0;
        if self.id == ROOT_AGENT {
            for provider in &self.shared.tools {
                if let Some((text, bits)) = provider.framed_context() {
                    blocks.push(text);
                    labels |= bits;
                }
            }
        }
        (blocks, labels)
    }

    /// Labels the conversation with what the framed text holds; journalled, so it stays
    /// labelled after the text is cleared.
    pub(super) fn label_from_context(&mut self) {
        let (_, bits) = self.framed_blocks();
        if bits & !self.labelled != 0 {
            self.labelled |= bits;
            self.emit(SessionEvent::ConversationLabelled {
                conversation: crate::ratio::MAIN_CONVERSATION as u64,
                message: self.messages.len().saturating_sub(1) as u64,
                labels: self.labelled,
            });
        }
    }

    /// The text to add to this request.
    pub(super) fn framed_context(&self) -> Option<String> {
        let (blocks, _) = self.framed_blocks();
        (!blocks.is_empty()).then(|| blocks.join("\n\n"))
    }

    /// Tells the providers where the conversation stands, before the calls of `round` run. A
    /// program in the round could read outside text before it calls, so it counts too.
    pub(super) fn report_turn_state(&self, round: &[ToolCall]) {
        if self.id != ROOT_AGENT {
            return;
        }
        let tainted = round
            .iter()
            .any(|call| effective_call(call).function.name == "run_script")
            || self.shared.emitter.with_history(|history| {
                history.iter().any(|event| {
                    matches!(&event.event, SessionEvent::ToolStarted { tool, .. }
                        if event.agent_id == ROOT_AGENT
                            && brings_outside_text(tool, self.provider_for(tool).is_some()))
                })
            });
        for provider in &self.shared.tools {
            provider.turn_state(tainted, self.labelled);
        }
    }
}

/// `messages` with `block` before the text of the latest user message.
pub(super) fn with_context(messages: &[ChatMessage], block: &str) -> Vec<ChatMessage> {
    let mut messages = messages.to_vec();
    if let Some(ChatMessage::User { content, .. }) = messages
        .iter_mut()
        .rev()
        .find(|message| matches!(message, ChatMessage::User { .. }))
    {
        *content = format!("{block}\n\n{content}");
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_commands_and_reports_bring_outside_text_and_file_reads_do_not() {
        assert!(brings_outside_text("web_fetch", true));
        assert!(brings_outside_text("run_command", false));
        assert!(brings_outside_text("await_tasks", false));
        assert!(brings_outside_text("something_unknown", false));
        assert!(!brings_outside_text("read_file", false));
        assert!(!brings_outside_text(NOTES_TOOL, true));
    }

    #[test]
    fn the_block_goes_with_the_latest_message_whole_after_older_rounds_are_dropped() {
        let messages = [
            ChatMessage::System {
                content: "s".into(),
            },
            ChatMessage::user("a summary of older rounds"),
            ChatMessage::user("now"),
        ];
        let shown = with_context(&messages, "NOTES");
        assert_eq!(shown[0], messages[0]);
        assert_eq!(shown[1], messages[1]);
        assert_eq!(shown[2], ChatMessage::user("NOTES\n\nnow"));
    }
}
