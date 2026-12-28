//! The plan review of `plan.approval = "review"`: the root agent hands its plan to the user
//! with `submit_plan` and writes stay refused until the user approves it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use imperium_api::ToolSpec;
use imperium_policy::permissions::SharedMode;
use serde_json::json;
use tokio::sync::oneshot;

pub(crate) const SUBMIT_PLAN: &str = "submit_plan";

/// The longest plan shown for review.
pub(crate) const PLAN_CHARS: usize = 100_000;

/// The user's answer to a plan.
#[derive(Debug, Default)]
pub(crate) struct PlanAnswer {
    pub approved: bool,
    pub plan: Option<String>,
    pub comment: Option<String>,
}

impl PlanAnswer {
    /// What the model is told: the user's own words, or that nothing was approved.
    pub(crate) fn reply(&self) -> String {
        let edited = self.plan.as_deref().filter(|plan| !plan.trim().is_empty());
        let comment = self
            .comment
            .as_deref()
            .map(str::trim)
            .filter(|comment| !comment.is_empty());
        let mut reply = if self.approved {
            match edited {
                Some(plan) => format!(
                    "The user approved the plan with edits. Carry out this plan, which replaces \
                     yours:\n{plan}"
                ),
                None => "The user approved the plan. Carry it out.".to_string(),
            }
        } else {
            "The user did not approve the plan. Nothing may be changed.".to_string()
        };
        if let Some(comment) = comment {
            reply.push_str("\nThe user's comment: ");
            reply.push_str(comment);
        }
        reply
    }
}

/// Plan reviews that wait for the user. They have no timeout.
#[derive(Debug, Default)]
pub(crate) struct PlanBroker {
    pending: Mutex<HashMap<u64, oneshot::Sender<PlanAnswer>>>,
}

impl PlanBroker {
    pub(crate) fn register(&self, id: u64) -> oneshot::Receiver<PlanAnswer> {
        let (answer, receiver) = oneshot::channel();
        self.lock().insert(id, answer);
        receiver
    }

    /// False when no review with the id waits (answered, withdrawn or never made).
    pub(crate) fn resolve(&self, id: u64, answer: PlanAnswer) -> bool {
        self.lock()
            .remove(&id)
            .is_some_and(|sender| sender.send(answer).is_ok())
    }

    pub(crate) fn cancel(&self, id: u64) {
        self.lock().remove(&id);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<PlanAnswer>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Holds the gate when made and again when dropped.
pub(crate) struct PlanHold(SharedMode);

impl PlanHold {
    pub(crate) fn new(gate: SharedMode) -> Self {
        gate.hold_plan();
        Self(gate)
    }
}

impl Drop for PlanHold {
    fn drop(&mut self) {
        self.0.hold_plan();
    }
}

pub(crate) fn submit_plan_spec() -> ToolSpec {
    ToolSpec {
        name: SUBMIT_PLAN.into(),
        description: "Show your plan to the user, who approves, edits or refuses it. Until they \
                      approve it nothing can be changed. Waits for the answer."
            .into(),
        parameters: json!({"type": "object", "properties": {
            "plan": {"type": "string", "description": "What you will change and how, in Markdown"}
        }, "required": ["plan"]}),
    }
}

#[cfg(test)]
mod tests {
    use imperium_api::PermissionMode;

    use super::*;

    fn answer(approved: bool, plan: Option<&str>) -> PlanAnswer {
        PlanAnswer {
            approved,
            plan: plan.map(str::to_string),
            comment: None,
        }
    }

    #[test]
    fn an_unapproved_review_holds_the_mode_without_overwriting_it() {
        let gate = SharedMode::new(PermissionMode::Full);
        assert_eq!(gate.get(), PermissionMode::Full);
        gate.approve_plan();
        assert!(!gate.plan_review(), "approving does nothing without review");

        gate.require_plan_review();
        assert_eq!(gate.get(), PermissionMode::Plan);
        assert_eq!(gate.stored(), PermissionMode::Full);
        gate.set(PermissionMode::Full);
        assert_eq!(gate.get(), PermissionMode::Plan, "full mode does not pass");

        gate.approve_plan();
        assert_eq!(gate.get(), PermissionMode::Full);
        drop(PlanHold::new(gate.clone()));
        assert_eq!(gate.get(), PermissionMode::Plan);
    }

    #[test]
    fn a_review_is_answered_once_and_a_withdrawn_one_never() {
        let broker = PlanBroker::default();
        let mut waiting = broker.register(1);
        assert!(!broker.resolve(2, answer(true, None)));
        assert!(broker.resolve(1, answer(true, None)));
        assert!(!broker.resolve(1, answer(true, None)));
        assert!(waiting.try_recv().is_ok_and(|answer| answer.approved));

        let _waiting = broker.register(3);
        broker.cancel(3);
        assert!(!broker.resolve(3, answer(true, None)));
    }

    #[test]
    fn the_model_is_told_the_edited_plan_or_that_nothing_may_change() {
        assert!(answer(true, Some("my plan")).reply().ends_with("my plan"));
        assert!(answer(false, Some("x")).reply().contains("did not approve"));
    }
}
