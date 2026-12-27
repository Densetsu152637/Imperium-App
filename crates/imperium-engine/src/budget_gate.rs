//! A hook before each model call and subagent spawn, so a used-up budget stops spend in a
//! turn that is already running. The engine knows nothing about budgets: it asks the daemon
//! whether a call to a model may go ahead and acts on the answer.

/// What the daemon says about the next call to a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetVerdict {
    /// The call may go ahead.
    Go,
    /// A budget that blocks is used up: the call (or spawn) must not happen.
    Blocked(String),
    /// A budget that asks is used up: the call waits for the person's approval, then
    /// [`BudgetGate::confirm`] is told with `key`.
    Ask { message: String, key: String },
}

/// What [`BudgetGate::reserve`] set aside for one call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reservation {
    /// The hold to [`BudgetGate::release`] when the call's charge is known; `None` when nothing
    /// was held.
    pub hold: Option<u64>,
    /// The `max_tokens` the request must be sent with; `None` leaves the request as it is.
    pub max_tokens: Option<u32>,
}

/// Asked before every model call an agent makes and before a subagent is spawned.
pub trait BudgetGate: std::fmt::Debug + Send + Sync {
    /// Whether a call to the model `spec` may go ahead now. Cheap and synchronous.
    fn check(&self, spec: &str) -> BudgetVerdict;
    /// The person approved a [`BudgetVerdict::Ask`]: later calls under `key` go ahead.
    fn confirm(&self, key: &str);
    /// Holds the worst case a call to `spec` may cost before it is sent, or says why it must not
    /// be (a budget stop). A gate with no hard caps holds nothing.
    fn reserve(
        &self,
        _spec: &str,
        _prompt_tokens: u64,
        _max_tokens: Option<u32>,
    ) -> Result<Reservation, String> {
        Ok(Reservation::default())
    }
    /// Settles a hold at what the gateway charged, in micro units of the account currency.
    /// `None` (no usage came back) keeps the worst case booked.
    fn release(&self, _hold: u64, _charged_micro: Option<i64>) {}
    /// What a completed call used, told before the agent goes on, so that a limit it reached is
    /// there for the very next [`BudgetGate::check`].
    fn used(&self, _tokens: u64, _cost_usd: f64) {}
    /// The most a call to the model `spec` can still cost before a budget that blocks is used
    /// up, in US dollars: the smallest room left in the blocking cost limits that apply. A
    /// budget that asks is not counted (the person may approve going past it). `None` when no
    /// such limit applies or the gate does not know.
    fn remaining_usd(&self, _spec: &str) -> Option<f64> {
        None
    }
    /// Books a charge the Imperium Cloud gateway made that no completed call reports (a charged
    /// conflict): `cost` in `currency` (`AUD` or `USD`), or `None` for a charge of unknown amount,
    /// against `spec`. It counts at once, so the very next [`BudgetGate::check`] sees it, and the
    /// caller then emits no `model_call_completed` for it. Returns whether the gate booked it; a
    /// gate that keeps no accounts leaves this as it is (`false`), and the caller books the
    /// charge through the event stream instead.
    fn record_charge(&self, _spec: &str, _cost: Option<f64>, _currency: Option<&str>) -> bool {
        false
    }
}
