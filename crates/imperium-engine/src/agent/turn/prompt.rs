//! The harness state and the swappable tail of the system prompt.

use super::*;

impl Agent {
    /// `update_state`: changes the session state. The result carries the new state, which is
    /// how the conversation records it: appended, so the cached prompt prefix is untouched.
    pub(in crate::agent) fn update_state(&mut self, arguments: &str) -> Result<String, String> {
        let update: StateUpdate = parse(arguments)?;
        let max = self.shared.harness.state_max_chars as usize;
        self.state.apply(update, max);
        Ok(harness::state_result(&self.state))
    }

    /// Rewrites the harness paragraph of the system prompt for the model the agent has now. The
    /// `auto` settings follow the model (local or hosted), and the tools offered do at every
    /// turn; the prompt is rewritten here so it never describes tools that are not offered. The
    /// paragraph is in the tail of the system message, so the text before it is untouched.
    pub(in crate::agent) fn refresh_harness_text(&mut self) {
        if !self.can_delegate || self.single_call {
            return;
        }
        let text = harness_prompt(
            &self.shared.harness,
            self.model.local,
            is_attended(&self.shared),
        );
        if text == self.harness_text {
            return;
        }
        self.harness_text = text;
        self.set_tail();
    }

    /// Rewrites the loader sentence of the system prompt: present while reactive tool loading
    /// is on for this agent, whatever its attendance or role (an unattended root and a subagent
    /// get it too), and taken out when the mode changes with the model. It is in the tail of
    /// the system message, after the harness paragraph.
    pub(in crate::agent) fn refresh_loader_text(&mut self) {
        let mut text = self.loader_prompt();
        // The code-mode sentence follows the mode and the model the same way, in the same tail.
        let mut script = self.script_prompt();
        // Keep the Git sentence in the last tool paragraph, so cached tool guidance
        // remains a single tokenizer request when the script or loader is enabled.
        let guidance =
            crate::coauthors::guidance(self.shared.harness.commit_coauthors, &self.model.model);
        let tail = if script.is_empty() {
            &mut text
        } else {
            &mut script
        };
        if !tail.is_empty() && !guidance.is_empty() {
            tail.push_str(crate::breakdown::PART_SEPARATOR);
        }
        tail.push_str(&guidance);
        if text == self.loader_text && script == self.script_text {
            return;
        }
        self.loader_text = text;
        self.script_text = script;
        self.set_tail();
    }

    /// Takes the swappable tail off the system message: back to its fixed part.
    pub(in crate::agent) fn cut_tail(&mut self) {
        let fixed = self.fixed_len;
        if let (Some(ChatMessage::System { content }), Some(spans)) =
            (self.messages.first_mut(), self.spans.get_mut(&0))
        {
            retail(content, spans, fixed, &[]);
        }
    }

    /// Puts the swappable tail at the end of the system message: the harness paragraph and the
    /// loader sentence, whichever are present. Both depend on the model, so they come last: a
    /// swap changes only the end of the message, and every byte before it (the base prompt, the
    /// indexes, the project's instructions) stays what a provider's prompt cache or a local
    /// runtime's slot already holds.
    pub(in crate::agent) fn set_tail(&mut self) {
        let fixed = self.fixed_len;
        if let (Some(ChatMessage::System { content }), Some(spans)) =
            (self.messages.first_mut(), self.spans.get_mut(&0))
        {
            retail(
                content,
                spans,
                fixed,
                &[&self.harness_text, &self.loader_text, &self.script_text],
            );
        }
    }
}
