//! What servers refused of a request's effort: a few models that reason take no effort, or not
//! every level, and one may take a lower reply limit than the one sent with a thinking budget.
//! Such a request is sent again without the effort, or with a lower limit, and the next ones to
//! the same model go that way at once.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use imperium_api::Effort;

use super::ModelError;

/// The refusals since the program started, by base URL and model.
#[derive(Default)]
struct Refusals {
    efforts: HashSet<(String, String, Effort)>,
    limits: HashSet<(String, String)>,
}

static REFUSALS: Mutex<Option<Refusals>> = Mutex::new(None);

fn refusals() -> MutexGuard<'static, Option<Refusals>> {
    REFUSALS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the server at `base_url` is known to refuse `effort` for `model`.
pub(crate) fn knows_effort(base_url: &str, model: &str, effort: Effort) -> bool {
    let key = (base_url.to_owned(), model.to_owned(), effort);
    refusals()
        .as_ref()
        .is_some_and(|known| known.efforts.contains(&key))
}

/// Keeps that the server at `base_url` refused `effort` for `model`.
pub(crate) fn remember_effort(base_url: &str, model: &str, effort: Effort) {
    let key = (base_url.to_owned(), model.to_owned(), effort);
    refusals().get_or_insert_default().efforts.insert(key);
}

/// Whether the server at `base_url` is known to refuse a high reply limit for `model`.
pub(crate) fn knows_limit(base_url: &str, model: &str) -> bool {
    let key = (base_url.to_owned(), model.to_owned());
    refusals()
        .as_ref()
        .is_some_and(|known| known.limits.contains(&key))
}

/// Keeps that the server at `base_url` refused a high reply limit for `model`.
pub(crate) fn remember_limit(base_url: &str, model: &str) {
    let key = (base_url.to_owned(), model.to_owned());
    refusals().get_or_insert_default().limits.insert(key);
}

/// The text, in lower case, of an error by which the server rejected the request as it stands:
/// such a request generated nothing.
fn rejection(error: &ModelError) -> Option<(u16, String)> {
    match error {
        ModelError::Status { status, body, .. } if matches!(status, 400 | 404 | 422) => {
            Some((*status, body.to_ascii_lowercase()))
        }
        _ => None,
    }
}

/// Whether `error` may be a refusal of the request's effort: it speaks of reasoning or thinking
/// (`reasoning_effort`, `reasoningEffort`, `thinking.budget_tokens`).
pub(crate) fn is_of_effort(error: &ModelError) -> bool {
    !error.is_context_overflow()
        && rejection(error)
            .is_some_and(|(_, said)| said.contains("reasoning") || said.contains("thinking"))
}

/// [`is_of_effort`] for the Messages API, which speaks of `output_config.effort` or thinking.
pub(crate) fn is_of_messages_effort(error: &ModelError) -> bool {
    !error.is_context_overflow()
        && rejection(error).is_some_and(|(status, said)| {
            status == 400 && (said.contains("effort") || said.contains("thinking"))
        })
}

/// Whether `error` may be a refusal of the request's reply limit: it names `max_tokens`.
pub(crate) fn is_of_limit(error: &ModelError) -> bool {
    rejection(error).is_some_and(|(status, said)| status == 400 && said.contains("max_tokens"))
}

/// Whether `error` is about what the prompt leaves of the context, as older Claude models have it
/// (`input length and max_tokens exceed context limit`).
pub(crate) fn is_of_context(error: &ModelError) -> bool {
    rejection(error).is_some_and(|(_, said)| said.contains("context"))
}
