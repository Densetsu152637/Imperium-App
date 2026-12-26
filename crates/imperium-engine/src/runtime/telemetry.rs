//! What a finished model call reports: its event, its measured speed and the booking of a call
//! that was charged but failed.

use std::time::{Duration, Instant};

use imperium_api::{LocalModels, Usage};
use imperium_protocol::session::{LocalWaitReason, SessionEvent, TokenUsage};

use crate::ResolvedModel;

/// The slots in use a wait for a slot reports: only that wait has a count.
pub(crate) fn slot_wait_in_use(
    reason: Option<imperium_api::LocalWait>,
    in_use: Option<u32>,
) -> Option<u32> {
    in_use.filter(|_| reason == Some(imperium_api::LocalWait::Slot))
}

/// A local runtime's wait reason as the protocol says it.
pub(crate) fn wait_reason(reason: imperium_api::LocalWait) -> LocalWaitReason {
    use imperium_api::LocalWait as Wait;
    match reason {
        Wait::Loading => LocalWaitReason::Loading,
        Wait::GrowingPool => LocalWaitReason::GrowingPool,
        Wait::KvRoom => LocalWaitReason::KvRoom,
        Wait::Slot => LocalWaitReason::Slot,
        Wait::OtherModel => LocalWaitReason::OtherModel,
        Wait::MakingRoom => LocalWaitReason::MakingRoom,
        Wait::SavingContext => LocalWaitReason::SavingContext,
        Wait::RestoringContext => LocalWaitReason::RestoringContext,
    }
}

/// The currency a gateway-charged cost is in (`AUD` or `USD`); `None` for a priced cost.
pub(crate) fn currency_of(usage: &Usage) -> Option<String> {
    usage
        .charged
        .map(|charged| charged.currency.code().to_string())
}

/// The token counts of `usage` as an event carries them.
pub(crate) fn token_usage(usage: &Usage) -> TokenUsage {
    TokenUsage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        cached_tokens: usage.cached_tokens,
    }
}

/// A call's generation speed in tokens/s for its event, and the generation window to record as
/// the model's measured speed. The window runs from the first generated token (reasoning or
/// text) to the end. When it is under 100 ms, or nothing streamed (a tool call alone), the
/// event's speed falls back to the whole call's duration, prompt reading included; that is
/// shown but not recorded, since a short reply after a long prompt would understate the model.
pub(crate) fn generation_speed(
    completion_tokens: u64,
    duration: Duration,
    after_first: Option<Duration>,
) -> (Option<f64>, Option<Duration>) {
    let measured = after_first.filter(|window| window.as_millis() >= 100);
    let generating = measured.unwrap_or(duration);
    let tokens_per_sec = (completion_tokens > 0 && !generating.is_zero())
        .then_some(completion_tokens as f64 / generating.as_secs_f64());
    (
        tokens_per_sec,
        measured.filter(|_| tokens_per_sec.is_some()),
    )
}

/// `duration` in whole milliseconds, saturating.
pub(crate) fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The event for a finished call to `model`. A local model's measured speed also goes to
/// `local`, which keeps it per model for routing and the model listing.
pub(super) fn completed(
    local: Option<&dyn LocalModels>,
    model: &ResolvedModel,
    usage: &Usage,
    started: Instant,
    first_token: Option<Instant>,
    queue_wait: Option<Duration>,
) -> SessionEvent {
    let duration = started.elapsed();
    let (tokens_per_sec, measured) = generation_speed(
        usage.completion_tokens,
        duration,
        first_token.map(|first| first.elapsed()),
    );
    // Only a real generation window goes into the recorded speed.
    if let Some(generating) = measured
        && model.local
        && let Some(local) = local
    {
        local.record_throughput(&model.model, usage.completion_tokens, generating);
    }
    SessionEvent::ModelCallCompleted {
        model: model.spec.clone(),
        usage: token_usage(usage),
        duration_ms: millis(duration),
        queue_wait_ms: queue_wait.map(millis),
        time_to_first_token_ms: first_token.map(|first| first - started).map(millis),
        tokens_per_sec,
        cost_usd: usage.cost(model.pricing.as_ref()),
        cost_currency: currency_of(usage),
    }
}

/// The events that book what the gateway charged for a model call that failed anyway: a
/// `ModelCallCompleted` with no tokens and the charged cost, and a notice when the amount is
/// not known yet. Empty for a failure that carried no charge.
pub(super) fn failed(spec: &str, error: &imperium_models::ModelError) -> Vec<SessionEvent> {
    let charged = error.charged();
    if charged.is_none() && !error.cost_unknown() {
        return Vec::new();
    }
    let usage = Usage {
        charged,
        ..Usage::default()
    };
    let mut events = vec![SessionEvent::ModelCallCompleted {
        model: spec.to_string(),
        usage: token_usage(&usage),
        duration_ms: 0,
        queue_wait_ms: None,
        time_to_first_token_ms: None,
        tokens_per_sec: None,
        cost_usd: usage.cost(None),
        cost_currency: currency_of(&usage),
    }];
    if charged.is_none() {
        events.push(SessionEvent::Notice {
            message: format!(
                "a call to {spec} was charged by an amount that is not known yet; the usage \
                 reconciliation books it"
            ),
        });
    }
    events
}
