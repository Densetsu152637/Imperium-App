//! A local model whose KV pool is smaller than the window its agents plan with
//! ([`imperium_api::LocalModels::pool_grows`]): the server's size is not the window, a refusal
//! at that size is answered with a larger pool, and a window that really changes is told.

use imperium_models::ModelError;

use super::*;

impl Agent {
    /// The window to plan `model` with when its KV pool grows, in place of the size its server
    /// reports; `None` for every other model.
    pub(in crate::agent) fn growing_window(&self, model: &ResolvedModel) -> Option<u64> {
        let local = self.shared.local.as_deref().filter(|_| model.local)?;
        if !local.pool_grows(&model.model) {
            return None;
        }
        crate::runtime::local_first_window(model.context_window, self.planned_for(model))
    }

    /// `breakdown` with this agent's window beside the pool the server holds now.
    pub(super) fn with_growing_window(&self, mut breakdown: SessionEvent) -> SessionEvent {
        if let SessionEvent::ContextBreakdown { context_window, .. } = &mut breakdown
            && let Some(window) = self.growing_window(&self.model)
        {
            *context_window = Some(window);
        }
        breakdown
    }

    /// Says once when the window of a model whose KV pool grows is no longer the one this agent
    /// last planned with: other programs took or gave back the memory it needs.
    pub(super) fn tell_window_change(&self) {
        let Some(window) = self.growing_window(&self.model) else {
            return;
        };
        if let Some(was) = self
            .shared
            .runtime
            .window_was(&self.id, &self.model, window)
        {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "The context window of {} is now {window} tokens (was {was}), because of the \
                     memory free now.",
                    self.model.model
                ),
            });
        }
    }

    /// Whether a context-overflow refusal is answered by a larger KV pool, not a compaction: true
    /// when it was at the size of a KV pool that can grow: the conversation is then sized by what
    /// the server counted, so the same call sent again asks for a pool that holds it. Nothing is
    /// compacted and the window stands.
    pub(super) fn grows_for_refusal(&mut self, error: &ModelError) -> bool {
        if !error.is_context_overflow() {
            return false;
        }
        let (Some(limit), Some(local)) = (error.context_limit(), self.shared.local.as_deref())
        else {
            return false;
        };
        let counted = error.refused_prompt_tokens();
        if !local.context_refused(&self.model.model, limit, counted) {
            return false;
        }
        let prompt = counted.unwrap_or(0).max(limit.saturating_add(1));
        self.last_call = Some((prompt, self.messages.len()));
        self.last_reported = Some((self.messages.len(), prompt));
        self.emit(SessionEvent::Notice {
            message: format!(
                "the conversation is larger than the {limit} tokens {} reserves now; the model \
                 restarts with more and the call starts again, with nothing left out",
                self.model.model
            ),
        });
        true
    }
}
