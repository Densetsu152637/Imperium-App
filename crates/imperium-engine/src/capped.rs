//! The client of a call to Imperium Cloud, wrapped so that its worst case is held by the
//! [`BudgetGate`] before anything is sent and settled at the gateway's charge. It sits where a
//! call gets its client, so no kind of call can be sent without the hold.

use std::sync::Arc;

use imperium_models::{
    ChatClient, ChatFuture, ChatRequest, CloudFailure, CloudFailureKind, Completion, ModelError,
    RequestSeam, SeamFuture, SeamSupport, StreamDelta, Tokenizer,
};

use crate::BudgetGate;

/// `client` under the hard caps of `gate`, when `spec` is an Imperium Cloud model.
pub(crate) fn capped(
    client: Arc<dyn ChatClient>,
    gate: Option<&Arc<dyn BudgetGate>>,
    spec: &str,
) -> Arc<dyn ChatClient> {
    match gate {
        Some(gate) if spec.starts_with("imperium:") => Arc::new(Capped {
            inner: client,
            gate: Arc::clone(gate),
            spec: spec.to_string(),
        }),
        _ => client,
    }
}

#[derive(Debug)]
struct Capped {
    inner: Arc<dyn ChatClient>,
    gate: Arc<dyn BudgetGate>,
    spec: String,
}

impl Capped {
    /// Holds the worst case, and puts the reply cap on the request.
    fn hold(&self, request: &mut ChatRequest<'_>) -> Result<Option<u64>, ModelError> {
        // Two bytes to a token errs on the large side; the gate bounds it by the context window.
        let bytes = serde_json::to_vec(request.messages).map_or(0, |body| body.len())
            + format!("{:?}", request.tools).len();
        let held = self
            .gate
            .reserve(&self.spec, (bytes / 2) as u64, request.max_tokens)
            .map_err(|message| {
                ModelError::Cloud(CloudFailure {
                    kind: CloudFailureKind::BudgetStop,
                    message,
                    charged: None,
                    cost_unknown: false,
                })
            })?;
        request.max_tokens = held.max_tokens.or(request.max_tokens);
        Ok(held.hold)
    }

    /// Releases at the charge. A call whose charge is not known keeps its hold; dropping the
    /// call's future never gets here, so it keeps it too.
    fn settle(&self, hold: Option<u64>, result: Result<&Completion, &ModelError>) {
        let Some(hold) = hold else {
            return;
        };
        let charged = match result {
            Ok(done) => done
                .usage
                .and_then(|usage| usage.charged)
                .map(|charged| charged.micro),
            Err(error) => error.charged().map(|charged| charged.micro).or_else(|| {
                // The gateway refused the call and says nothing was charged.
                (matches!(error, ModelError::Cloud(_)) && !error.cost_unknown()).then_some(0)
            }),
        };
        self.gate.release(hold, charged);
    }
}

impl ChatClient for Capped {
    fn stream<'a>(
        &'a self,
        mut request: ChatRequest<'a>,
        on_text: &'a mut (dyn FnMut(&str) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let hold = self.hold(&mut request)?;
            let result = self.inner.stream(request, on_text).await;
            self.settle(hold, result.as_ref());
            result
        })
    }

    fn stream_deltas<'a>(
        &'a self,
        mut request: ChatRequest<'a>,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> ChatFuture<'a> {
        Box::pin(async move {
            let hold = self.hold(&mut request)?;
            let result = self.inner.stream_deltas(request, on_delta).await;
            self.settle(hold, result.as_ref());
            result
        })
    }

    fn tokenizer(&self) -> Option<&dyn Tokenizer> {
        self.inner.tokenizer()
    }

    fn seam_support(&self) -> SeamSupport {
        self.inner.seam_support()
    }

    fn stream_seam<'a>(
        &'a self,
        mut request: ChatRequest<'a>,
        seam: &'a RequestSeam,
        on_delta: &'a mut (dyn FnMut(StreamDelta<'_>) + Send),
    ) -> SeamFuture<'a> {
        Box::pin(async move {
            let hold = self.hold(&mut request)?;
            let result = self.inner.stream_seam(request, seam, on_delta).await;
            self.settle(hold, result.as_ref().map(|sent| &sent.completion));
            result
        })
    }
}
