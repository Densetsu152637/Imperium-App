//! A session's reasoning effort, and what its models were really sent for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use imperium_api::Effort;
use imperium_models::SeamCompletion;

use super::{Session, lock};

/// What a model was sent for an effort it was asked to think at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffortSent {
    /// The effort itself, in its endpoint's form.
    AsAsked,
    /// Another level, since the model's chat template does not know the one asked for.
    Instead(String),
    /// No effort, since the model's chat template knows no level it could be moved to.
    Nothing,
}

impl EffortSent {
    /// How the answered request `sent` carried the effort it was asked for.
    fn of(sent: &SeamCompletion) -> Self {
        match (&sent.effort, sent.effort_fitted) {
            (_, false) => EffortSent::AsAsked,
            (Some(level), true) => EffortSent::Instead(level.clone()),
            (None, true) => EffortSent::Nothing,
        }
    }
}

/// A session's reasoning effort, read by every agent at each model call, so a change applies
/// from the next call on.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionEffort {
    chosen: Arc<Mutex<Effort>>,
    /// How the latest call of each model (its spec) at each effort carried it.
    sent: Arc<Mutex<HashMap<(String, Effort), EffortSent>>>,
}

impl SessionEffort {
    pub(super) fn new(effort: Effort) -> Self {
        SessionEffort {
            chosen: Arc::new(Mutex::new(effort)),
            sent: Arc::default(),
        }
    }

    pub(crate) fn get(&self) -> Effort {
        *lock(&self.chosen)
    }

    fn set(&self, effort: Effort) {
        *lock(&self.chosen) = effort;
    }

    /// Keeps how `sent`, a call of `model` at `effort`, carried it.
    pub(crate) fn note_sent(&self, model: &str, effort: Effort, sent: &SeamCompletion) {
        lock(&self.sent).insert((model.to_owned(), effort), EffortSent::of(sent));
    }
}

impl Session {
    /// How hard models that can reason think in this session.
    pub fn effort(&self) -> Effort {
        self.effort.get()
    }

    /// Changes the session's reasoning effort from every agent's next model call on (a
    /// subagent spawned with its own effort keeps it). Allowed while a turn runs; models that
    /// cannot reason are still sent nothing.
    pub fn set_effort(&self, effort: Effort) {
        self.effort.set(effort);
    }

    /// How the session's model was sent the session's effort at its latest call with both;
    /// `None` before one was answered.
    pub fn effort_sent(&self) -> Option<EffortSent> {
        let asked = (self.model()?, self.effort());
        lock(&self.effort.sent).get(&asked).cloned()
    }
}
