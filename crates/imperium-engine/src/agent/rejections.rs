//! Escalation's side of the agent loop: noticing the rejections a subagent task collects, asking
//! the hook at the threshold, and running a takeover (see [`crate::escalation`]).
//!
//! Everything here is inert while the user has bound nothing: no rejection is recorded, no event
//! is emitted and no task is stopped or resumed.

use imperium_protocol::escalation::{
    CriticOutcome, EscalationSkipReason, EscalationSkipped, EscalationTakeover,
};
use imperium_protocol::session::RejectionKind;

use super::*;
use crate::escalation::{Offered, Takeover, TaskState, critic_outcome, narrowed_tools};

/// What a declined approval tells the model. It starts as the knowledge agents' check for a
/// refused call expects (`knowledge::failed_result`).
pub(super) const DENIED: &str = "The user denied this action. Do not repeat this call; ask the user what to do instead, or choose another approach.";

/// What a denial tells the model in a session nobody can answer (a headless evaluation: the host
/// denies every request on purpose).
pub(super) const DENIED_HEADLESS: &str = "denied: headless evaluation has no one to approve this; use an allowed tool or report the step as blocked.";

/// What the model is told when no one answered an approval request (a program's time for
/// approvals ran out, or the session stopped or lost its clients).
pub(super) const UNANSWERED: &str = "No one answered the approval request, so this action was denied and did not run. Do not repeat this call; choose another approach, or report the step as blocked.";

impl Agent {
    /// A tool call of this agent ended. A subagent's call counts as a rejection when the user
    /// declined its approval (it never ran), or when the tool ran and returned an error status;
    /// a call refused by a rule, a profile, a hook or invalid arguments did not run and is the
    /// permission system's or the model's own mistake, not a rejection. A command's exit code
    /// is no error status, so a test run that fails or a `grep` that finds nothing is no
    /// rejection either.
    pub(super) fn note_tool_ended(&self, ok: bool, declined: bool, ran: bool) {
        if ok || self.id == ROOT_AGENT || !self.shared.escalation.bound() {
            return;
        }
        let kind = if ran {
            RejectionKind::ToolFailed
        } else if declined {
            RejectionKind::ApprovalDeclined
        } else {
            return;
        };
        self.reject(&self.id.clone(), kind);
    }

    /// A critic the engine started for another task finished: its structured result, never its
    /// prose, decides. The verdict is an event of its own, so no dispatcher can drop or reword
    /// it, and one that fails a goal (`pass: false`) is a rejection of the task it critiques.
    pub(super) fn note_critic_result(
        &self,
        result: Option<&imperium_protocol::subagent_result::SubagentResult>,
    ) {
        let Some(target) = self.shared.escalation.critic_target(&self.id) else {
            return;
        };
        let outcome = critic_outcome(result);
        self.emit(SessionEvent::CriticVerdict {
            task_id: self.id.clone(),
            critiques: target.clone(),
            lineage: self.shared.escalation.lineage(&target),
            outcome,
        });
        if outcome == CriticOutcome::Rejected {
            self.reject(&target, RejectionKind::CriticRejected);
        }
    }

    /// Records a rejection of `task`, tells the clients and, at the threshold, asks the hook.
    fn reject(&self, task: &str, kind: RejectionKind) {
        let Some(counted) = self.shared.escalation.record(task, kind) else {
            return;
        };
        self.shared.emitter.emit(
            task,
            SessionEvent::AgentRejected {
                task_id: task.to_string(),
                kind,
                count: counted.count,
                threshold: counted.threshold,
                lineage: counted.lineage.clone(),
                turn: counted.turn,
            },
        );
        let Some(rejections) = counted.fire else {
            return;
        };
        let own = self.id == task;
        let state = TaskState {
            task_id: task.to_string(),
            rejections,
            // A running task's tools are known here; a task that finished is narrowed when it
            // resumes.
            tools: if own { self.tool_names() } else { Vec::new() },
            mode: self.workspace.permissions().mode(),
            local: if own {
                self.model.local
            } else {
                self.shared
                    .agents
                    .model(task)
                    .is_some_and(|model| model.local)
            },
        };
        match self.shared.escalation.offer(&state) {
            Offered::Continue => {}
            Offered::Refused(message) => {
                self.shared.emitter.emit(
                    task,
                    SessionEvent::EscalationSkipped(EscalationSkipped {
                        task_id: task.to_string(),
                        lineage: counted.lineage,
                        reason: EscalationSkipReason::Unavailable,
                        cap: None,
                    }),
                );
                self.shared
                    .emitter
                    .emit(task, SessionEvent::Notice { message });
            }
            Offered::Takeover(profile) => {
                let name = profile.name.clone();
                // Before the takeover starts: a session resumed from here on knows that the
                // lineage's one takeover is spent.
                self.shared.emitter.emit(
                    task,
                    SessionEvent::EscalationTakeover(EscalationTakeover {
                        task_id: task.to_string(),
                        lineage: counted.lineage,
                        turn: counted.turn,
                        rejections: state.rejections.clone(),
                        profile,
                    }),
                );
                self.shared.emitter.emit(
                    task,
                    SessionEvent::Notice {
                        message: format!(
                            "escalation: {task} collected {} counted rejections in this turn; \
                             it is taken over as {name} (the same conversation, tools and \
                             permission mode, never more)",
                            state.rejections.len()
                        ),
                    },
                );
                // A running task stops at its next step and the takeover runs as its next turn
                // (`run_subagent`). One that already finished is resumed now.
                if !own && let Err(not_idle) = self.resume_for_takeover(task) {
                    tracing::debug!(
                        task,
                        not_idle,
                        "the takeover waits for the task's next step"
                    );
                }
            }
        }
    }

    /// The names of the tools this agent has now.
    fn tool_names(&self) -> Vec<String> {
        let all: Vec<String> = self
            .universe_before_edits(!self.reactive())
            .0
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        match self.named.as_ref().and_then(|named| named.tools.as_deref()) {
            Some(allowed) => all
                .into_iter()
                .filter(|name| allowed.contains(name))
                .collect(),
            None => all,
        }
    }

    /// Resumes the finished task `task` for its waiting takeover, detached: its events and its
    /// report reach the clients as for any task, and nothing waits on it. `Err` when the task is
    /// still working (the takeover then starts at its next step) or cannot be resumed.
    fn resume_for_takeover(&self, task: &str) -> Result<(), String> {
        // A task that is working takes the takeover at its next step; it is left queued.
        if self
            .shared
            .agents
            .summary(task)
            .is_some_and(|summary| summary.status == AgentStatus::Running)
        {
            return Err(format!("{task} is still working"));
        }
        let Some((takeover, profile)) = self.shared.escalation.take_pending(task) else {
            return Ok(());
        };
        let text = takeover_text(&takeover, &profile);
        match resume_subagent_as(&self.shared, task, text, None, None, Some(&profile)) {
            Ok(_) => Ok(()),
            Err(error) => {
                // Put it back so the task's next step (or the next resume) runs it.
                self.shared.escalation.requeue(task, takeover);
                Err(error)
            }
        }
    }

    /// Makes this agent run as the takeover's profile: its tools are narrowed to the profile's
    /// list (never widened), and that is what a later resume keeps. The conversation, model,
    /// permission mode, budget and location are the agent's own and stay as they are.
    pub(super) fn apply_takeover(&mut self, profile: &imperium_extensions::AgentDef) {
        let current = self.tool_names();
        let Some(tools) = narrowed_tools(&current, profile.tools.as_deref()) else {
            return;
        };
        let named = match self.named.take() {
            Some(mut named) => {
                named.tools = Some(tools);
                named
            }
            None => NamedAgent {
                name: profile.name.clone(),
                prompt: String::new(),
                tools: Some(tools),
            },
        };
        self.shared.agents.set_named(&self.id, named.clone());
        self.named = Some(named);
    }

    /// Ends the turn at a step boundary so that the takeover waiting for this task runs next.
    pub(super) fn stop_for_takeover(&self, usage: Usage, calls: u32) -> TurnOutcome {
        self.checkpoint();
        TurnOutcome {
            text: format!(
                "Stopped after {calls} model calls so that a takeover could continue the task."
            ),
            ok: true,
            paused: false,
            unfinished: false,
            cost_usd: self.turn_cost.total(self.cost(&usage)),
            usage,
        }
    }

    /// Whether a takeover of this task waits to start.
    pub(super) fn takeover_due(&self) -> bool {
        self.id != ROOT_AGENT && self.shared.escalation.due(&self.id)
    }
}

/// The takeover's first message: the hook's brief, then the profile's own instructions (an agent
/// file of the user's, or a built-in profile) as a labelled block.
pub(super) fn takeover_text(
    takeover: &Takeover,
    profile: &imperium_extensions::AgentDef,
) -> String {
    if profile.prompt.trim().is_empty() {
        return takeover.brief.clone();
    }
    format!(
        "{}\n\n<profile-instructions name=\"{}\">\n{}\n</profile-instructions>",
        takeover.brief,
        profile.name,
        profile.prompt.trim()
    )
}
