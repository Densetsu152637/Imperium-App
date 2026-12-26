//! Efforts a server refused: a few models that reason take no effort, or not every level, and
//! answer a request that names one with an error. The request is then sent without it, and the
//! next ones to the same model go without that effort at once.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use imperium_api::Effort;

use super::ModelError;

/// The base URL, model and effort of each refusal since the program started.
type Refusals = HashSet<(String, String, Effort)>;

static REFUSED: Mutex<Option<Refusals>> = Mutex::new(None);

fn key(base_url: &str, model: &str, effort: Effort) -> (String, String, Effort) {
    (base_url.to_owned(), model.to_owned(), effort)
}

/// Whether the server at `base_url` is known to refuse `effort` for `model`.
pub(super) fn known(base_url: &str, model: &str, effort: Effort) -> bool {
    let refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
    refused
        .as_ref()
        .is_some_and(|refused| refused.contains(&key(base_url, model, effort)))
}

/// Keeps that the server at `base_url` refused `effort` for `model`.
pub(super) fn remember(base_url: &str, model: &str, effort: Effort) {
    let mut refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
    refused
        .get_or_insert_default()
        .insert(key(base_url, model, effort));
}

/// Whether `error` may be a refusal of the request's effort: the server rejected the request as
/// it stands and speaks of reasoning or thinking (`reasoning_effort`, `reasoningEffort`,
/// `thinking.budget_tokens`). Such a request generated nothing.
pub(super) fn is_refusal(error: &ModelError) -> bool {
    let ModelError::Status { status, body, .. } = error else {
        return false;
    };
    let said = body.to_ascii_lowercase();
    matches!(status, 400 | 404 | 422)
        && !error.is_context_overflow()
        && (said.contains("reasoning") || said.contains("thinking"))
}
