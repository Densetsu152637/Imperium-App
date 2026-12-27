//! What a write of memory changed, told to whoever keeps its history (MG/5). The daemon installs
//! the sink; without one a write behaves as if none of this existed.

use std::path::Path;
use std::sync::Arc;

use crate::Scope;

/// One write, edit, forget or restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub scope: Scope,
    /// The environment of an environment's memory.
    pub environment: Option<String>,
    /// The global entry's name, or `Memory.md` for an environment's memory.
    pub entry: String,
    pub tool: String,
    pub session: Option<String>,
    pub agent: Option<String>,
    /// The file before the write; `None` when there was none.
    pub before: Option<String>,
    /// The file after it; `None` when it is gone.
    pub after: Option<String>,
}

/// Keeps the changes. It returns nothing: a history that fails never fails the write.
pub trait ChangeSink: Send + Sync + std::fmt::Debug {
    fn record(&self, change: &Change);
}

/// Who writes.
#[derive(Debug, Clone, Default)]
pub struct By {
    pub tool: String,
    pub session: Option<String>,
    pub agent: Option<String>,
}

/// The sink of a store and who is writing through it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Recorder {
    pub(crate) sink: Option<Arc<dyn ChangeSink>>,
    pub(crate) environment: Option<String>,
    pub(crate) by: By,
}

impl Recorder {
    /// The file's text, read only when somebody keeps history.
    pub(crate) fn before(&self, file: &Path) -> Option<String> {
        self.sink.as_ref()?;
        std::fs::read_to_string(file).ok()
    }

    pub(crate) fn record(&self, scope: Scope, entry: &str, file: &Path, before: Option<String>) {
        let Some(sink) = &self.sink else {
            return;
        };
        let after = std::fs::read_to_string(file).ok();
        if before == after {
            return;
        }
        sink.record(&Change {
            scope,
            environment: self.environment.clone(),
            entry: entry.to_string(),
            tool: if self.by.tool.is_empty() {
                "user".to_string()
            } else {
                self.by.tool.clone()
            },
            session: self.by.session.clone(),
            agent: self.by.agent.clone(),
            before,
            after,
        });
    }
}
