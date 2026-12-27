//! How a turn reaches its model: clients, local slots, budgets and the call's accounting.

use super::*;
use crate::runtime::{CallSpec, CallTicket};

impl Agent {
    /// Tokens the next call's prompt is expected to take, for a local model's reservation: the
    /// last call's exact count plus the messages added since, or on the first call every
    /// message and the tool specs; estimates carry a 1.25 margin, each message 8 tokens of chat
    /// template and the whole prompt 64.
    pub(in crate::agent) fn prompt_estimate(&self, tools: &[(Category, String)]) -> u32 {
        let total = match self.last_call {
            Some((exact, covered)) if covered <= self.messages.len() => {
                exact as f64
                    + self.messages[covered..]
                        .iter()
                        .map(crate::runtime::message_tokens)
                        .sum::<f64>()
            }
            _ => crate::runtime::prompt_tokens(
                &self.messages,
                tools.iter().map(|(_, text)| text.as_str()),
            ),
        };
        crate::runtime::whole(total)
    }

    /// The client for one model call, with the slot held on a local model until the call ends.
    /// `extra_reply` is what the call may generate beyond the model's reply cap.
    pub(in crate::agent) async fn client(
        &self,
        holder: &str,
        prompt_tokens: u32,
        uncapped: bool,
        extra_reply: u32,
    ) -> Result<CallTicket, String> {
        self.open_call(CallSpec {
            uncapped,
            extra_reply,
            ..self.call_spec(&self.model, holder, Some(prompt_tokens))
        })
        .await
    }

    /// A client for one call to `model`, with the slot held on a local model until the lease
    /// is dropped. `prompt_tokens` is the call's estimated prompt; `None` reserves the whole
    /// context. Waits for a slot when every
    /// one is busy, and loads the model first if it is not loaded.
    pub(in crate::agent) async fn client_for(
        &self,
        model: &ResolvedModel,
        holder: &str,
        prompt_tokens: Option<u32>,
        uncapped: bool,
    ) -> Result<CallTicket, String> {
        self.open_call(CallSpec {
            uncapped,
            ..self.call_spec(model, holder, prompt_tokens)
        })
        .await
    }

    /// A client for a call that reserves the whole context (a summary, a measurement, a sampling
    /// reply), whose prompt is expected to take `expected` tokens: a model that keeps its pool
    /// below its window reserves that much instead, and grows the pool when it does not fit.
    pub(in crate::agent) async fn client_expecting(
        &self,
        model: &ResolvedModel,
        holder: &str,
        expected: u32,
    ) -> Result<CallTicket, String> {
        self.open_call(CallSpec {
            expected_prompt: Some(expected),
            ..self.call_spec(model, holder, None)
        })
        .await
    }

    /// A call of this agent to `model`, with nothing beyond the model's reply cap.
    fn call_spec<'a>(
        &'a self,
        model: &'a ResolvedModel,
        holder: &'a str,
        prompt_tokens: Option<u32>,
    ) -> CallSpec<'a> {
        CallSpec {
            model,
            holder,
            prompt_tokens,
            uncapped: false,
            extra_reply: 0,
            expected_prompt: None,
            priority: self.call_priority(),
            agent: &self.id,
        }
    }

    async fn open_call(&self, spec: CallSpec<'_>) -> Result<CallTicket, String> {
        /// Counts the call as waiting until it has its slot, or is given up.
        struct Waiting<'a>(&'a std::sync::atomic::AtomicUsize);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let waits = &self.shared.controls.model_waits;
        waits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _waiting = Waiting(waits);
        self.shared
            .runtime
            .open(spec, &|event| self.emit(event))
            .await
            .map_err(String::from)
    }

    /// Where this agent's calls rank in a local model's queue. A session a person ran now, or
    /// that waited out its deferral, ranks as the user's.
    pub(in crate::agent) fn call_priority(&self) -> Priority {
        let gives_way =
            self.shared.background.is_some() || !self.shared.controls.turn_priority().is_user();
        if gives_way && !self.shared.controls.run_now().released() {
            Priority::Background
        } else {
            Priority::Interactive
        }
    }

    /// This agent's model and its slot count, when it is a local one.
    pub(crate) fn local_slots(&self) -> Option<(String, u32)> {
        let local = self.local_models()?;
        let model = self.model.model.clone();
        let slots = local.slots(&model).unwrap_or(1);
        Some((model, slots))
    }

    /// Why the next call to this agent's model must not happen.
    pub(in crate::agent) async fn budget_stop(&self) -> Option<String> {
        self.budget_stop_for(&self.model.spec).await
    }

    /// Why a call to the model `spec` must not happen: a used-up budget that blocks, or one
    /// that asks and the person declined. A budget that asks waits here for approval, once for
    /// the rest of the session's window; agents running in parallel raise one prompt, not one
    /// each (the check is repeated once the prompt lock is held).
    pub(in crate::agent) async fn budget_stop_for(&self, spec: &str) -> Option<String> {
        // A stopped workflow run makes no further call, on any budget.
        if self
            .shared
            .controls
            .workflow
            .get()
            .is_some_and(|run| run.halted())
        {
            return Some("the workflow run was stopped".into());
        }
        let gate = self.shared.budget_gate.as_ref()?;
        let mut turn = None;
        loop {
            match gate.check(spec) {
                crate::BudgetVerdict::Go => return None,
                crate::BudgetVerdict::Blocked(message) => return Some(message),
                crate::BudgetVerdict::Ask { message, key } => {
                    if turn.is_none() {
                        turn = Some(self.shared.budget_ask.lock().await);
                        continue;
                    }
                    if !self
                        .approve_with("budget", &message, None, false, true)
                        .await
                    {
                        return Some(format!("{message} The call was not approved."));
                    }
                    gate.confirm(&key);
                }
            }
        }
    }

    pub(in crate::agent) fn outcome(&self, text: String, ok: bool, usage: Usage) -> TurnOutcome {
        TurnOutcome {
            text,
            ok,
            paused: false,
            unfinished: false,
            cost_usd: self.cost(&usage),
            usage,
        }
    }

    /// Books what the gateway charged for a model call that failed anyway (a charged conflict, a
    /// stream that failed after it began): a `ModelCallCompleted` with no tokens and the charged
    /// cost, which budgets and the usage record count like any other call. A charge of unknown
    /// amount is booked as a call of unknown cost, with a notice. Does nothing for a failure that
    /// carried no charge.
    pub(in crate::agent) fn book_failed_call(
        &self,
        error: &imperium_models::ModelError,
        spec: &str,
    ) {
        for event in self.shared.runtime.failed(spec, error) {
            self.emit(event);
        }
    }

    pub(in crate::agent) fn cost(&self, usage: &Usage) -> Option<f64> {
        usage.cost(self.model.pricing.as_ref())
    }

    /// The event for this agent's finished model call; see [`ModelRuntime::completed`].
    pub(in crate::agent) fn call_telemetry(
        &self,
        usage: &Usage,
        started: Instant,
        first_token: Option<Instant>,
        queue_wait: Option<std::time::Duration>,
    ) -> SessionEvent {
        self.shared
            .runtime
            .completed(&self.model, usage, started, first_token, queue_wait)
    }
}
