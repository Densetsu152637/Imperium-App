//! Helpers shared by the turn loop: stream outcomes, usage and cost sums.

use super::*;

/// How a model request ended.
pub(in crate::agent) enum Streamed<T> {
    Done(T),
    /// The user steered the root: a pausable subagent stops its turn.
    Paused,
    /// The user steered this turn while its model request was running; `text` was streamed
    /// already and is kept as an unfinished assistant message before the steering messages.
    Steered {
        text: String,
    },
    /// The user stopped the session: the request is sent again on resume.
    Stopped,
}

/// [`signalled`] for an agent that may have no pause signal (then never).
pub(in crate::agent) async fn maybe_signalled(signal: Option<&mut watch::Receiver<u64>>) {
    match signal {
        Some(signal) => signalled(signal).await,
        None => std::future::pending().await,
    }
}

/// Resolves when `signal` changes (the user steered the root agent); never when its sender
/// is gone.
pub(in crate::agent) async fn signalled(signal: &mut watch::Receiver<u64>) {
    if signal.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

pub(in crate::agent) fn add_usage(a: &Usage, b: &Usage) -> Usage {
    let mut sum = *a;
    sum.add(b);
    sum
}

pub(in crate::agent) fn add_cost(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

/// What a turn has cost so far: each call's gateway charge and each locally priced call's cost,
/// added separately, so a turn that spans both (a model switched mid-turn) shows their sum
/// instead of whichever [`Usage::cost`] would pick for the pooled tokens.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(in crate::agent) struct TurnCost(Option<f64>);

impl TurnCost {
    /// Adds one call's cost (its gateway charge, else its price), when it has one.
    pub(in crate::agent) fn add_call(
        &mut self,
        usage: &Usage,
        pricing: Option<&imperium_api::Pricing>,
    ) {
        self.0 = add_cost(self.0, usage.cost(pricing));
    }

    /// Adds a gateway charge that came with a failure.
    pub(in crate::agent) fn add_charged(&mut self, charged: Option<imperium_api::Charged>) {
        self.0 = add_cost(self.0, charged.map(|charged| charged.amount()));
    }

    /// The turn's cost: what was added, else `pooled`'s (a turn that added nothing).
    pub(in crate::agent) fn total(self, pooled: Option<f64>) -> Option<f64> {
        self.0.or(pooled)
    }
}

/// The event that ends a run of thinking that began at `since`.
pub(super) fn thinking_finished(since: Instant) -> SessionEvent {
    SessionEvent::ThinkingFinished {
        duration_ms: millis(since.elapsed()),
    }
}

#[cfg(test)]
mod cost_tests {
    use super::*;
    use imperium_api::{BillingCurrency, Charged, Pricing};

    /// A turn that spans a gateway-charged call and a locally priced one shows both costs
    /// added, not whichever `Usage::cost` would pick for the pooled tokens.
    #[test]
    fn a_mixed_turn_sums_the_charge_and_the_price() {
        let priced = Pricing {
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 2.0,
            cached_input_usd_per_mtok: None,
            cache_write_usd_per_mtok: None,
        };
        let local_call = Usage {
            prompt_tokens: 1_000_000,
            completion_tokens: 500_000,
            ..Usage::default()
        };
        let gateway_call = Usage {
            prompt_tokens: 10,
            completion_tokens: 10,
            charged: Some(Charged {
                micro: 1_500,
                currency: BillingCurrency::Usd,
            }),
            ..Usage::default()
        };
        let mut cost = TurnCost::default();
        assert_eq!(cost.total(None), None);
        cost.add_call(&local_call, Some(&priced));
        cost.add_call(&gateway_call, None);
        cost.add_charged(Some(Charged {
            micro: 500,
            currency: BillingCurrency::Usd,
        }));
        // 1.0 + 1.0 for the priced call, 0.0015 and 0.0005 for the gateway's.
        assert!((cost.total(None).unwrap() - 2.002).abs() < 1e-9);
        // The pooled figure would have taken the charge alone.
        let mut pooled = local_call;
        pooled.add(&gateway_call);
        assert!((pooled.cost(Some(&priced)).unwrap() - 0.0015).abs() < 1e-9);
        // A turn that added nothing falls back to the pooled figure.
        assert_eq!(TurnCost::default().total(Some(3.0)), Some(3.0));
    }
}
