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

    /// Both native and Ratio requests inherit this single instruction. Keep it inside
    /// the base span, before provider rules and the swappable tool paragraphs.
    pub(in crate::agent) fn refresh_commit_guidance(&mut self, previous: Option<&str>) {
        let mode = self.shared.harness.commit_coauthors;
        let old = previous.map(|model| crate::coauthors::guidance(mode, model));
        let new = crate::coauthors::guidance(mode, &self.model.model);
        if let (Some(ChatMessage::System { content }), Some(spans)) =
            (self.messages.first_mut(), self.spans.get_mut(&0))
        {
            set_commit_guidance(content, spans, &mut self.fixed_len, old.as_deref(), &new);
        }
    }

    /// Rewrites the loader sentence of the system prompt: present while reactive tool loading
    /// is on for this agent, whatever its attendance or role (an unattended root and a subagent
    /// get it too), and taken out when the mode changes with the model. It is in the tail of
    /// the system message, after the harness paragraph.
    pub(in crate::agent) fn refresh_loader_text(&mut self) {
        let text = self.loader_prompt();
        // The code-mode sentence follows the mode and the model the same way, in the same tail.
        let script = self.script_prompt();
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

/// Only replace our own suffix. A single-call agent or a frozen conversation may
/// have a different base prompt with no Git instructions at all.
pub(super) fn set_commit_guidance(
    content: &mut String,
    spans: &mut [(Category, std::ops::Range<usize>)],
    fixed: &mut usize,
    previous: Option<&str>,
    guidance: &str,
) {
    let Some(((Category::SystemBase, base), rest)) = spans.split_first_mut() else {
        return;
    };
    let old = previous.unwrap_or_default();
    if old == guidance || !content[base.clone()].ends_with(old) {
        return;
    }
    let replacement = if previous.is_none() {
        format!("{}{}", crate::breakdown::PART_SEPARATOR, guidance)
    } else {
        guidance.to_owned()
    };
    content.replace_range(base.end - old.len()..base.end, &replacement);
    let shifted = |at: usize| at - old.len() + replacement.len();
    base.end = shifted(base.end);
    for (_, range) in rest {
        *range = shifted(range.start)..shifted(range.end);
    }
    *fixed = shifted(*fixed);
}
