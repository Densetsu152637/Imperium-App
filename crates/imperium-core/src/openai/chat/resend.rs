//! A prompt the model's server refuses because it is larger than the KV pool the server has now,
//! though not than the model's window: the client only estimated its size. It is sent once more
//! when the pool grows for the size the server counted, which the same estimate never asks for.

use std::time::Duration;

use imperium_api::{LocalLease, LocalModels};
use imperium_models::ModelError;

use super::{ApiError, Call, Outgoing, begin, failure_detail, take_slot};

/// The model's answer to `outgoing`, begun, with the slot it runs in: `lease`, or one on a server
/// with a larger pool.
pub(super) async fn answer(
    call: &mut Call,
    outgoing: &Outgoing<'_>,
    limit: Duration,
    lease: Option<LocalLease>,
) -> Result<(reqwest::Response, Option<LocalLease>), ApiError> {
    let sending = outgoing.on(lease.as_ref()).send();
    let begun = begin(call, limit, sending).await?;
    let refusal = match accepted(call, begun).await {
        Ok(response) => return Ok((response, lease)),
        Err(refusal) => refusal,
    };
    let Some(prompt) = refusal.larger_prompt(call) else {
        return Err(refusal.error(lease.as_ref()));
    };
    tracing::info!(model = %call.model, prompt, "a prompt of the local API is larger than the model's KV pool; it is sent again with a larger one");
    // The server restarts only once the refused call is off it.
    drop(lease);
    let larger = take_slot(&call.daemon, outgoing.api, outgoing.resolved, prompt).await?;
    call.sent_again(prompt);
    let sending = outgoing.on(Some(&larger)).send();
    let begun = begin(call, limit, sending).await?;
    match accepted(call, begun).await {
        Ok(response) => Ok((response, Some(larger))),
        Err(refusal) => Err(refusal.error(Some(&larger))),
    }
}

/// `response`, unless the server refused the call, which then used nothing.
async fn accepted(call: &Call, response: reqwest::Response) -> Result<reqwest::Response, Refusal> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    call.abandon();
    call.refused(status);
    Err(Refusal {
        status,
        text: response.text().await.unwrap_or_default(),
    })
}

/// A call the model's server did not take.
struct Refusal {
    status: reqwest::StatusCode,
    text: String,
}

impl Refusal {
    /// The size of the prompt, when the server refused it at the size of a pool that can grow
    /// for it.
    fn larger_prompt(&self, call: &Call) -> Option<u32> {
        let local = call.local.as_deref()?;
        let refused = ModelError::Status {
            status: self.status.as_u16(),
            body: self.text.clone(),
            retry_after_s: None,
        };
        let limit = refused.context_limit()?;
        let counted = refused.refused_prompt_tokens();
        if !local.context_refused(&call.model, limit, counted) {
            return None;
        }
        let prompt = counted.unwrap_or(0).max(limit.saturating_add(1));
        Some(u32::try_from(prompt).unwrap_or(u32::MAX))
    }

    /// What the client is told, with what became of the model's server when it says more.
    fn error(&self, lease: Option<&LocalLease>) -> ApiError {
        let recovery = lease
            .and_then(|lease| lease.failure_reporter.as_ref())
            .filter(|_| self.status.is_server_error())
            .and_then(|report| report(&self.text));
        let detail = recovery.unwrap_or_else(|| failure_detail(&self.text));
        ApiError::upstream(self.status.as_u16(), &detail)
    }
}
