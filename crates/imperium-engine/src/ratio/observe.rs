//! What the host tells the agent around it: the text of the main conversation's reply as it
//! streams, the model calls harness agents make, a conversation becoming labelled, and what
//! waits at a safe point.

use ::ratio::host::Usage;

/// Where the main conversation's reply text goes as it arrives (the session's `text_delta`).
pub trait TextSink: Send + Sync {
    fn delta(&self, text: &str);
}

/// A finished model call made by a frame other than the main conversation's own chat.
#[derive(Clone, Debug)]
pub struct CallDone {
    /// The frame's path: the harness agent's ephemeral record (never journalled as an agent).
    pub agent: String,
    pub harness: String,
    pub model: String,
    pub usage: Usage,
    /// `done`, `max_tokens`, `cancelled` or `failed`.
    pub finish: &'static str,
    pub duration_ms: u64,
}

/// Told of harness agents' calls and of labels; its events are the session's
/// `harness_call_started`, `harness_call_completed` and `conversation_labelled`.
pub trait Observer: Send + Sync {
    /// Successful replies only. Never infer authors from failed calls or aggregate usage.
    fn proposed_edits(&self, _model: &str, _calls: &[imperium_api::ToolCall]) {}
    /// Consume the matching proposal when the harness actually dispatches it.
    fn edit_model(&self, _id: &str, _name: &str, _arguments: &str) -> Option<String> {
        None
    }
    fn call_started(&self, agent: &str, harness: &str, model: &str);
    fn call_completed(&self, done: &CallDone);
    /// The conversation holds a labelled message for the first time; `message` is its index
    /// and `labels` the label bits it carries (never its text).
    fn conversation_labelled(&self, conv: i64, message: usize, labels: u32);
}

/// What the engine holds back until a model call on the main conversation: the native loop
/// takes it at the same point, before the call.
pub trait SafePoints: Send + Sync {
    /// Steering the user sent while the turn ran, taken in order.
    fn steering(&self) -> Vec<String>;
    /// Background notices (a command that ended), taken in order.
    fn notices(&self) -> Vec<String>;
    /// A model's call to `tool` that the host refused before the agent saw it: nothing ran, but
    /// a model that keeps making it must be noticed.
    fn refused(&self, _tool: &str) {}
    /// The references the turn requires, by the agent's own record and in its order: wherever the
    /// conversation holds them, they are kept before every other text when it is shortened.
    fn required_references(&self) -> Vec<String> {
        Vec::new()
    }
    /// A request is about to go out whose shortened conversation lacks these of the
    /// [`Self::required_references`]. Told before the model answers it, each time.
    fn references_left_out(&self, _references: &[String]) {}
    /// A request is about to be fitted to its model's window, whichever conversation it is on.
    fn before_fit(&self) {}
}
