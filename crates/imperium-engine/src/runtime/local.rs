//! The local backend: a lease on the supervised llama.cpp runtime for one call.

use imperium_api::{LocalLease, LocalModels, LocalRequest};
use imperium_protocol::session::SessionEvent;

use super::telemetry::{slot_wait_in_use, wait_reason};
use super::{CallError, CallSpec};

/// How often a call waiting for a local model looks at why it waits.
pub(super) const WAIT_REASON_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// Takes a slot on the model for one call, loading it first if it is not loaded. Waits when
/// every slot is busy, and says why each time the reason changes (or, for a slot, how many are
/// in use), so clients can show it. Dropping the future withdraws the request.
pub(super) async fn acquire(
    local: &dyn LocalModels,
    spec: &CallSpec<'_>,
    emit: &(dyn Fn(SessionEvent) + Send + Sync),
) -> Result<LocalLease, CallError> {
    let model = &spec.model.model;
    let acquire = local.acquire_with(
        model,
        spec.holder,
        LocalRequest {
            priority: spec.priority,
            prompt_tokens: spec.prompt_tokens,
            uncapped: spec.uncapped,
            extra_reply: spec.extra_reply,
            expected_prompt: spec.expected_prompt,
        },
    );
    tokio::pin!(acquire);
    let mut told: (Option<imperium_api::LocalWait>, Option<u32>) = (None, None);
    loop {
        tokio::select! {
            lease = &mut acquire => {
                return lease.map_err(|error| {
                    CallError(format!("could not load local model {model}: {error}"))
                });
            }
            () = tokio::time::sleep(WAIT_REASON_POLL) => {
                let reason = local.wait_reason(spec.holder);
                let in_use = slot_wait_in_use(reason, local.slots_in_use(model));
                if (reason, in_use) != told {
                    if let Some(reason) = reason {
                        emit(SessionEvent::LocalModelWaiting {
                            agent_id: spec.agent.to_string(),
                            model: model.clone(),
                            reason: wait_reason(reason),
                            slots_in_use: in_use,
                        });
                    }
                    told = (reason, in_use);
                }
            }
        }
    }
}
