//! Model switches are recorded immediately and fitted to the conversation on the next turn.

use super::*;

impl Agent {
    /// Tells the user of the subagents still running on a hosted model after a switch to a
    /// local one: they were started before it, and nothing new is sent to them.
    fn tell_still_hosted(&self) {
        if self.id != ROOT_AGENT {
            return;
        }
        for running in self.shared.agents.list() {
            if running.agent_id != ROOT_AGENT
                && running.status == AgentStatus::Running
                && self
                    .shared
                    .keeps_agent_off(&running.agent_id, &running.model)
            {
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "{} is still running on the hosted model {}. This session is local now, \
                         so nothing new is sent to it; stopping the turn that awaits it stops it.",
                        running.agent_id, running.model
                    ),
                });
            }
        }
    }

    /// Switches this agent to `target` from its next turn, without loading or calling it: the
    /// switch is journalled now, and the conversation is measured against the target (and
    /// compacted if it does not fit) when the next turn starts ([`Agent::settle_model`]).
    /// Returns an estimate of the conversation against the window the target is expected to
    /// have.
    pub(crate) fn select_model(&mut self, target: ResolvedModel) -> ContextFit {
        let from = std::mem::replace(&mut self.model, target);
        let capped = self.shared.workspace.permissions().is_capped();
        self.shared
            .agents
            .register(&self.id, &self.role, &self.model, capped);
        self.refresh_commit_guidance(Some(&from.model));
        self.refresh_harness_text();
        self.refresh_loader_text();
        // The calibration related the heuristic to the old model's counts, and the exact count
        // the next local reservation starts from was the old model's.
        self.last_reported = None;
        self.last_call = None;
        match self.previous.take() {
            // Switched again before a turn: the model that last read the conversation stays
            // the one that summarises it, and going back to it leaves nothing to fit.
            Some(previous) if self.fit_pending => {
                if previous.spec == self.model.spec {
                    self.fit_pending = false;
                } else {
                    self.previous = Some(previous);
                }
            }
            _ => {
                self.previous = Some(from.clone());
                self.fit_pending = true;
            }
        }
        self.emit(SessionEvent::ModelChanged {
            from: from.spec,
            to: self.model.spec.clone(),
            compacted: false,
        });
        self.tell_still_hosted();
        self.estimate_fit()
    }

    /// Takes up the model a session without one was just given, without loading it: journals
    /// the change from no model; the conversation is fitted when the first turn starts.
    pub(crate) fn adopt_first_model(&mut self) -> ContextFit {
        self.fit_pending = true;
        self.previous = None;
        self.emit(SessionEvent::ModelChanged {
            from: String::new(),
            to: self.model.spec.clone(),
            compacted: false,
        });
        self.estimate_fit()
    }

    /// Marks the conversation as not yet measured against this agent's model, so the next turn
    /// fits it first (a session resumed after a switch that no turn followed).
    pub(crate) fn mark_unfitted(&mut self) {
        self.fit_pending = true;
    }

    /// Whether the conversation still has to be fitted to a model switched to.
    pub(crate) fn fit_pending(&self) -> bool {
        self.fit_pending
    }

    /// Fits the conversation to the model it was switched to, when a fit is pending: measures
    /// it with the model's own tokenizer and window (loading a local model) and compacts it if
    /// it does not fit. Called when a turn starts. On an error the fit stays pending, so the
    /// next turn tries again, or another model can be picked.
    pub(crate) async fn settle_model(&mut self) -> Result<Option<ContextFit>, SwitchError> {
        if !self.fit_pending {
            return Ok(None);
        }
        let model = self.model.clone();
        let fit = match self.fit_to(&model, false).await {
            Ok(fit) => fit,
            // No summary, or none that fits: the steps that need no model fit the conversation
            // to the new window, so the turn is not lost to it. A stop, and a model that cannot
            // be reached, stay errors.
            Err(
                error @ (SwitchError::Summary(_)
                | SwitchError::NoFit { .. }
                | SwitchError::TooLarge { .. }),
            ) if !self.shared.controls.is_stopped() => {
                let (_, tools) = self.offered_tools();
                if self.fit_without_model(&tools).is_err() {
                    return Err(error);
                }
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "the conversation was fitted to {} without a summary: {error}",
                        model.spec
                    ),
                });
                self.estimate_fit()
            }
            Err(error) => return Err(error),
        };
        self.fit_pending = false;
        self.previous = None;
        Ok(Some(fit))
    }
}
