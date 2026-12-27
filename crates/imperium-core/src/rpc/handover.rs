//! The `handover.*` calls this daemon serves, and the freeze every other call meets when a
//! session runs on another computer. Who may call them is the protocol's gate (`access.rs`).

use imperium_protocol::methods::{
    HandoverBranchHere, HandoverDecide, HandoverDecideParams, HandoverPeerParams, HandoverState,
    HandoverStatus, HandoverStatusResult,
};
use serde_json::Value;

use super::*;
use crate::handover::{Loaded, State};

/// The calls that add to a session, change it or take it away.
const FROZEN: &[&str] = &[
    "session.agent_ask",
    "session.agent_cancel",
    "session.agent_resume",
    "session.answer",
    "session.browser_act",
    "session.browser_control",
    "session.builtin",
    "session.checkpoint",
    "session.control",
    "session.delete",
    "session.erase",
    "session.init",
    "session.merge",
    "session.move",
    "session.plan_review_respond",
    "session.queue",
    "session.respond",
    "session.review_commit",
    "session.review_hunk",
    "session.rewind",
    "session.run_tool",
    "session.send",
    "session.suggestion_respond",
    "session.tool_result",
    "schedules.create",
    "pull_requests.bind",
    "pull_requests.set_auto_merge",
    "pull_requests.set_monitor",
];

impl Connection {
    pub(super) fn handover_gate(
        &self,
        method: &str,
        params: Option<&Value>,
    ) -> Result<(), ErrorObject> {
        if !FROZEN.contains(&method) {
            return Ok(());
        }
        let named = ["session_id", "into"]
            .iter()
            .filter_map(|key| params?.get(key)?.as_str());
        for id in named {
            if let Some(why) = self.state.handover_refusal(id) {
                return Err(ErrorObject::new(codes::SESSION_BUSY, why));
            }
        }
        Ok(())
    }

    pub(super) fn dispatch_handover(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            HandoverStatus::NAME => call::<HandoverStatus>(c.params.take(), |params| {
                Ok(self.handover_status(&params.session_id))
            }),
            HandoverBranchHere::NAME => call::<HandoverBranchHere>(c.params.take(), |params| {
                let HandoverPeerParams { session_id, .. } = params;
                self.keep(&session_id)?;
                Ok(self.handover_status(&session_id))
            }),
            HandoverDecide::NAME => call::<HandoverDecide>(c.params.take(), |params| {
                let HandoverDecideParams { session_id, choice } = params;
                if choice != "keep" {
                    return Err(ErrorObject::new(
                        codes::INVALID_PARAMS,
                        "only `keep` can be chosen until the other computer can be reached",
                    ));
                }
                // `all`: the one decision for every session a restore froze.
                if session_id == "all" {
                    self.state
                        .keep_all_handed_over()
                        .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))?;
                } else {
                    self.keep(&session_id)?;
                }
                Ok(self.handover_status(&session_id))
            }),
            _ => return None,
        })
    }

    fn keep(&self, id: &str) -> Result<(), ErrorObject> {
        self.state
            .keep_handed_over(id)
            .map(drop)
            .map_err(|why| ErrorObject::new(codes::INVALID_PARAMS, why))
    }

    fn handover_status(&self, id: &str) -> HandoverStatusResult {
        let question = self.state.handover_refusal(id);
        let (state, computer) = match self.state.handover_record(id) {
            Loaded::Never => (HandoverState::None, None),
            Loaded::Unreadable => (HandoverState::Frozen, None),
            Loaded::Record(record) => {
                let state = match record.state {
                    State::Home(_) | State::Far(_) if question.is_some() => HandoverState::Frozen,
                    State::Home(_) => HandoverState::None,
                    State::Far(_) => HandoverState::Active,
                };
                (state, Some(record.peer))
            }
        };
        HandoverStatusResult {
            state,
            computer,
            unreturned: Vec::new(),
            question,
        }
    }
}
