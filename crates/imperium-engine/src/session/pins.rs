//! What the user pins in a session: a task scope, or one tool result, that stays in the
//! conversation of the agent it belongs to. The pins are kept in the agent's part of the scope
//! store, which is where the agent looks for them before each model call and each compaction, so a
//! pin made while a turn runs holds from the next one on.

use imperium_config::HarnessMode;
use imperium_protocol::session::{ScopePinParams, ScopePinResult};

use super::*;
use crate::scope_store::{AgentKey, PinTarget, ScopeStore};

impl Session {
    /// Pins (or with `pinned` false, unpins) what `params` names; what the agent has pinned
    /// afterwards. Refused with the reason when it names no agent of the session, or not exactly
    /// one thing to pin, and when `harness.task_scope` is off: nothing leaves a conversation then,
    /// and a compaction reads no pins.
    pub fn pin(&self, params: &ScopePinParams, pinned: bool) -> Result<ScopePinResult, String> {
        let target = match (params.scope, &params.call_id) {
            (Some(scope), None) => PinTarget::Scope(scope),
            (None, Some(call)) => PinTarget::Result(call.clone()),
            _ => return Err("name either a scope or a call_id to pin".into()),
        };
        let shared = self
            .shared
            .0
            .get()
            .ok_or("the session is still starting; try again in a moment")?;
        if shared.harness.task_scope == HarnessMode::Off {
            return Err(
                "task scopes are off (harness.task_scope), so there is nothing to pin".into(),
            );
        }
        let agent = params.agent_id.as_deref().unwrap_or(ROOT_AGENT);
        if agent != ROOT_AGENT
            && !self
                .agents
                .list()
                .iter()
                .any(|known| known.agent_id == agent)
        {
            return Err(format!("this session has no agent {agent:?}"));
        }
        let pins = ScopeStore::at(shared.scopes_dir.clone())
            .for_agent(AgentKey::of_agent(agent))
            .set_pin(target, pinned)
            .map_err(|error| format!("could not record the pin: {error}"))?;
        self.controls.retry();
        Ok(ScopePinResult {
            scopes: pins.scopes.into_keys().collect(),
            call_ids: pins.results.into_iter().collect(),
        })
    }
}
