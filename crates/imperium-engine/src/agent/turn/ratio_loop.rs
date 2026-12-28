//! Loop detection for a Ratio harness's turn (`agents.loop_detection`): the native loop's guard,
//! fed by the calls the harness sends back through [`Agent::serve_dispatch`] and told of a round
//! at each safe point before a model call on the main conversation.

use ::ratio::CancelToken;

use super::growing_pool::window_change;
use super::*;
use crate::loop_guard::{Detection, LoopGuard, LoopGuardConfig, nudge_body, stop_message};

/// One harness turn's loop watch. A first detection reaches the model as a background notice at
/// the next safe point; a second cancels the turn, which then ends with [`Self::stopped`].
pub(crate) struct RatioLoopWatch {
    state: Mutex<State>,
    cancel: CancelToken,
    /// What the turn's manifest requires, as the agent's gate has it.
    required: Vec<String>,
    /// Run before each request is fitted ([`Self::before_each_fit`]).
    before_fit: Option<Box<dyn Fn() + Send + Sync>>,
}

struct State {
    guard: LoopGuard,
    /// A call was recorded since the last round ended.
    pending: bool,
    stopped: Option<String>,
    /// Required references a request went out without, for the agent's gate.
    left_out: Vec<String>,
}

/// The token a harness turn runs under: cancelled when `outer` is (a cancelled subagent), and
/// by the loop watch, which ends only this turn and so must not cancel `outer`, whose lifetime
/// is the subagent's whole run. The returned task does the forwarding; abort it with the turn.
pub(crate) fn turn_token(outer: &CancelToken) -> (CancelToken, tokio::task::JoinHandle<()>) {
    let turn = CancelToken::new();
    let (from, to) = (outer.clone(), turn.clone());
    let forward = tokio::spawn(async move {
        from.cancelled().await;
        to.cancel();
    });
    (turn, forward)
}

impl Agent {
    /// The watch over a harness's turn on `model`, which `cancel` ends. A window that changes while
    /// the turn runs is told before a request is fitted to it.
    pub(super) fn ratio_watch(&self, model: &ResolvedModel, cancel: CancelToken) -> RatioLoopWatch {
        // The gate was armed as the turn's parts were built.
        let required = lock(&self.required).clone();
        let (shared, agent) = (Arc::clone(&self.shared), self.id.clone());
        let model = model.clone();
        RatioLoopWatch::new(self.shared.loop_guard, cancel, required).before_each_fit(move || {
            if let Some(notice) = window_change(&shared, &agent, &model) {
                shared.emitter.emit(&agent, notice);
            }
        })
    }
}

impl RatioLoopWatch {
    pub(crate) fn new(config: LoopGuardConfig, cancel: CancelToken, required: Vec<String>) -> Self {
        Self {
            state: Mutex::new(State {
                guard: LoopGuard::new(config),
                pending: false,
                stopped: None,
                left_out: Vec::new(),
            }),
            cancel,
            required,
            before_fit: None,
        }
    }

    /// Runs `then` before each request of the turn is fitted to its model's window.
    pub(crate) fn before_each_fit(mut self, then: impl Fn() + Send + Sync + 'static) -> Self {
        self.before_fit = Some(Box::new(then));
        self
    }

    /// Notes a finished tool call.
    pub(crate) fn record(&self, name: &str, arguments: &str, result: &str) {
        let mut state = lock(&self.state);
        state.guard.record_call(name, arguments, result);
        state.pending = true;
    }

    /// Notes a call the permission system refused.
    pub(crate) fn record_refused(&self, name: &str, arguments: &str) {
        let mut state = lock(&self.state);
        state.guard.record_refused(name, arguments);
        state.pending = true;
    }

    /// Why the watch ended the turn, as the turn's failure message.
    pub(crate) fn stopped(&self) -> Option<String> {
        lock(&self.state).stopped.clone()
    }

    /// The required references requests went out without since this was last asked.
    pub(crate) fn take_left_out(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.state).left_out)
    }

    /// Ends the turn, as the user's bare No does: `why` is the turn's failure message.
    pub(crate) fn stop(&self, why: &str) {
        lock(&self.state)
            .stopped
            .get_or_insert_with(|| why.to_owned());
        self.cancel.cancel();
    }

    /// Ends the round the calls recorded since the last one made, and returns the notice for
    /// the model when it was a first detection.
    fn end_round(&self) -> Option<String> {
        let mut state = lock(&self.state);
        if state.stopped.is_some() || !std::mem::take(&mut state.pending) {
            return None;
        }
        match state.guard.end_round("")? {
            Detection::Nudge(what) => Some(nudge_body(&what)),
            Detection::Stop(what) => {
                state.stopped = Some(stop_message(&what));
                self.cancel.cancel();
                None
            }
        }
    }
}

impl crate::ratio::SafePoints for RatioLoopWatch {
    fn steering(&self) -> Vec<String> {
        Vec::new()
    }

    fn notices(&self) -> Vec<String> {
        self.end_round().into_iter().collect()
    }

    fn refused(&self, tool: &str) {
        let mut state = lock(&self.state);
        state.guard.record_unlisted(tool);
        state.pending = true;
    }

    fn required_references(&self) -> Vec<String> {
        self.required.clone()
    }

    fn references_left_out(&self, references: &[String]) {
        lock(&self.state)
            .left_out
            .extend(references.iter().cloned());
    }

    fn before_fit(&self) {
        if let Some(then) = &self.before_fit {
            then();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_loop_stop_ends_the_turn_token_and_not_the_runs() {
        let outer = CancelToken::new();
        let (turn, forward) = turn_token(&outer);
        let watch = RatioLoopWatch::new(LoopGuardConfig::default(), turn.clone(), Vec::new());
        for _ in 0..2 {
            for _ in 0..3 {
                watch.record("read_file", "{}", "x");
            }
            watch.end_round();
        }
        assert!(watch.stopped().is_some());
        assert!(turn.is_cancelled());
        assert!(!outer.is_cancelled(), "the run's token stays live");
        forward.abort();
    }

    #[tokio::test]
    async fn the_runs_cancellation_reaches_the_turn_token() {
        let outer = CancelToken::new();
        let (turn, forward) = turn_token(&outer);
        outer.cancel();
        forward.await.unwrap();
        assert!(turn.is_cancelled());
    }
}
