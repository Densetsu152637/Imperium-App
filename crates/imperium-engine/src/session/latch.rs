//! A conversation the model's window cannot take stops the queue: nothing more is popped until
//! the model, its window or the conversation changes, a pin changes, or the user resumes. The
//! latch is kept beside the session's conversations, so it holds across a restart.

use super::*;
use imperium_protocol::session::TurnFailReason;

/// Why the queue is held, and what would let it go.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Latch {
    /// The turn is in the conversation and is continued when the latch clears.
    #[serde(default)]
    pub(super) held: bool,
    model: String,
    window: Option<u64>,
    /// Messages of the conversation, system messages aside: a restart may rewrite those.
    messages: usize,
    /// The retry count when it latched; zero after a restart, as the count itself is then.
    #[serde(skip)]
    retries: u64,
}

impl Latch {
    /// The latch of the conversation as it is now.
    pub(super) fn of(shared: &Shared, root: &Agent, held: bool) -> Self {
        let (model, window, messages) = root.latch_basis();
        Self {
            held,
            model,
            window,
            messages,
            retries: shared.controls.retries(),
        }
    }

    /// Whether nothing that could unblock the conversation has changed.
    pub(super) fn holds(&self, shared: &Shared, root: &Agent) -> bool {
        let now = Self::of(shared, root, self.held);
        *self == now
    }

    /// The latch a session was saved with; `None` for one saved without.
    pub(super) fn load(shared: &Shared) -> Option<Self> {
        let bytes = std::fs::read(path(shared)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Keeps `latch` for a restart, or removes the file when there is none.
    pub(super) fn store(shared: &Shared, latch: Option<&Self>) {
        let path = path(shared);
        let written = match latch {
            Some(latch) => {
                let bytes = serde_json::to_vec(latch).unwrap_or_default();
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| crate::durable::replace(&path, &bytes, false))
            }
            None => match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            },
        };
        if let Err(error) = written {
            tracing::warn!(path = %path.display(), %error, "could not keep the queue's latch");
        }
    }
}

/// Beside the kept turns, so it is deleted with the session. Not `.json`, which is read as a
/// subagent's record.
fn path(shared: &Shared) -> std::path::PathBuf {
    agents_dir(&shared.scopes_dir).join("root.latch")
}

/// Whether the root's turn since event `began` ended because the window cannot take it.
pub(super) fn blocked_since(shared: &Shared, began: usize) -> bool {
    // `began` counts every event ever recorded; the history in memory drops old ones.
    shared.emitter.with_history_since(began, |history, at| {
        history.get(at..).unwrap_or_default().iter().any(|event| {
            event.agent_id == ROOT_AGENT
                && matches!(
                    event.event,
                    SessionEvent::TurnFailed {
                        reason: Some(TurnFailReason::ContextBlocked),
                        ..
                    }
                )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::Latch;

    #[test]
    fn a_latch_saved_without_a_held_turn_loads_as_not_held() {
        let latch: Latch =
            serde_json::from_str(r#"{"model":"a:m","window":1,"messages":0}"#).unwrap();
        assert!(!latch.held);
    }
}
