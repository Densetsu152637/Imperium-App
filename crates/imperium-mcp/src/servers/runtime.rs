//! Runtime snapshots. A reader observes the ending of the exact process generation it sees.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use imperium_tools::{EndWatch, Ended, Supervised};

use super::ServerSpec;
use crate::{Client, TokenSource};

/// OAuth token sources and runtime observations for one session's connectors.
#[derive(Debug)]
pub struct McpConnections {
    pub(crate) tokens: HashMap<String, Arc<dyn TokenSource>>,
    pub(crate) slots: Slots,
}

impl From<HashMap<String, Arc<dyn TokenSource>>> for McpConnections {
    fn from(tokens: HashMap<String, Arc<dyn TokenSource>>) -> Self {
        Self {
            tokens,
            slots: Slots::new(),
        }
    }
}

pub(crate) type Slots = HashMap<String, Arc<Slot>>;

/// Per-daemon index of runtime slots. A session's tools own its slots; reading never starts a
/// connector and dropping a session makes only its own observations disappear.
#[derive(Debug, Default)]
pub struct McpRuntime(Mutex<HashMap<String, Vec<Weak<Slot>>>>);

impl McpRuntime {
    /// Prepares this session's connection inputs and records its own observations.
    pub fn connections(
        &self,
        specs: &[ServerSpec],
        tokens: HashMap<String, Arc<dyn TokenSource>>,
    ) -> McpConnections {
        let slots: Slots = specs
            .iter()
            .map(|spec| (spec.name.clone(), Arc::new(Slot::default())))
            .collect();
        let mut index = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        index.retain(|_, entries| {
            entries.retain(|entry| entry.strong_count() != 0);
            !entries.is_empty()
        });
        for (name, slot) in &slots {
            index
                .entry(name.clone())
                .or_default()
                .push(Arc::downgrade(slot));
        }
        McpConnections { tokens, slots }
    }

    /// Discards observations of the connector's configuration before a save or removal.
    pub fn forget(&self, name: &str) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
    }

    /// Summarizes only the connection state, without process, project or session details.
    /// A cap failure wins across live sessions, then a working connection, then other failures.
    #[must_use]
    pub fn status(&self, name: &str) -> Option<RuntimeStatus> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)?
            .iter()
            .filter_map(Weak::upgrade)
            .filter_map(|slot| slot.status())
            .max()
    }
}

/// Sanitized status of a connector currently used by one or more sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuntimeStatus {
    /// A new process is starting and has not answered initialization.
    Starting,
    /// The response pipe closed before the process exit was classified.
    Closed,
    /// Startup or an established connection failed for another reason.
    Failed,
    /// An OAuth server asked for a sign-in.
    NeedsSignIn,
    /// The process left on its own.
    Exited,
    /// The server answered initialization and is still connected.
    Connected,
    /// The process was stopped at a resource cap.
    Limited(&'static str),
}

impl RuntimeStatus {
    /// A stable public failure message without the process's diagnostic text.
    pub fn error(self) -> Option<&'static str> {
        match self {
            Self::Connected | Self::Starting => None,
            Self::Closed => Some("failed: connection closed"),
            Self::Failed => Some("failed: connection unavailable"),
            Self::NeedsSignIn => Some(super::NEEDS_SIGN_IN),
            Self::Exited => Some("failed: process exited"),
            Self::Limited(reason) => Some(reason),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Slot(Mutex<Observation>);

#[derive(Debug, Default)]
enum Observation {
    #[default]
    Pending,
    Starting(Connection),
    Connected(Connection),
    Failed(RuntimeStatus, Option<EndWatch>),
}

#[derive(Debug, Default)]
struct Connection {
    ended: Option<EndWatch>,
    closed: Option<Arc<AtomicBool>>,
}

impl Connection {
    fn new(client: &Client, process: Option<&Supervised>) -> Self {
        Self {
            ended: process.map(Supervised::watch),
            closed: client.stream_close_watch(),
        }
    }

    fn status(&self, otherwise: RuntimeStatus) -> RuntimeStatus {
        if let Some(ending) = ending_status(self.ended.as_ref()) {
            return ending;
        }
        if self
            .closed
            .as_ref()
            .is_some_and(|closed| closed.load(Ordering::SeqCst))
        {
            return RuntimeStatus::Closed;
        }
        otherwise
    }
}

impl Slot {
    pub(crate) fn begin(&self) {
        self.set(Observation::Starting(Connection::default()));
    }

    pub(crate) fn starting(&self, client: &Client, process: Option<&Supervised>) {
        self.set(Observation::Starting(Connection::new(client, process)));
    }

    pub(crate) fn connected(&self, client: &Client, process: Option<&Supervised>) {
        self.set(Observation::Connected(Connection::new(client, process)));
    }

    pub(crate) fn needs_sign_in(&self) {
        self.set(Observation::Failed(RuntimeStatus::NeedsSignIn, None));
    }

    pub(crate) fn failed(&self, ending: Option<Ended>, process: Option<&Supervised>) {
        self.set(Observation::Failed(
            ending.map_or(RuntimeStatus::Failed, ended_status),
            process.map(Supervised::watch),
        ));
    }

    pub(crate) fn status(&self) -> Option<RuntimeStatus> {
        let observation = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match &*observation {
            Observation::Pending => None,
            Observation::Starting(connection) => Some(connection.status(RuntimeStatus::Starting)),
            Observation::Connected(connection) => Some(connection.status(RuntimeStatus::Connected)),
            Observation::Failed(status, watch) => match ending_status(watch.as_ref()) {
                Some(limited @ RuntimeStatus::Limited(_)) => Some(limited),
                _ => Some(*status),
            },
        }
    }

    fn set(&self, observation: Observation) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = observation;
    }
}

fn ending_status(watch: Option<&EndWatch>) -> Option<RuntimeStatus> {
    watch?.ended().map(ended_status)
}

fn ended_status(ending: Ended) -> RuntimeStatus {
    let reason = match ending {
        Ended::Exited(_) | Ended::Stopped => return RuntimeStatus::Exited,
        Ended::Limited(text) if text.starts_with("memory limit") => "failed: memory limit",
        Ended::Limited(text) if text.starts_with("session memory limit") => {
            "failed: session memory limit"
        }
        Ended::Limited(text) if text.starts_with("total memory limit") => {
            "failed: total memory limit"
        }
        Ended::Limited(_) => "failed: resource limit",
    };
    RuntimeStatus::Limited(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_eof_never_reports_an_active_connection_while_the_process_ending_is_pending() {
        let closed = Arc::new(AtomicBool::new(false));
        let slot = Slot::default();
        slot.set(Observation::Connected(Connection {
            ended: None,
            closed: Some(Arc::clone(&closed)),
        }));
        assert_eq!(slot.status(), Some(RuntimeStatus::Connected));
        closed.store(true, Ordering::SeqCst);
        assert_eq!(slot.status(), Some(RuntimeStatus::Closed));
    }

    #[test]
    fn a_failed_replacement_reports_its_own_ending() {
        let slot = Slot::default();
        slot.failed(
            Some(Ended::Limited(
                "memory limit in the first generation".into(),
            )),
            None,
        );
        assert_eq!(
            slot.status().and_then(RuntimeStatus::error),
            Some("failed: memory limit")
        );
        slot.begin();
        assert_eq!(slot.status(), Some(RuntimeStatus::Starting));
        slot.failed(Some(Ended::Exited(Some(1))), None);
        assert_eq!(slot.status(), Some(RuntimeStatus::Exited));
    }

    #[test]
    fn cap_failure_is_sanitized_and_another_slot_cannot_overwrite_it() {
        let first = Arc::new(Slot::default());
        let second = Arc::new(Slot::default());
        let runtime = McpRuntime::default();
        runtime.0.lock().unwrap().insert(
            "docs".into(),
            vec![Arc::downgrade(&first), Arc::downgrade(&second)],
        );
        first.failed(
            Some(Ended::Limited("memory limit at a private path".into())),
            None,
        );
        second.set(Observation::Connected(Connection::default()));
        assert_eq!(
            runtime.status("docs").and_then(RuntimeStatus::error),
            Some("failed: memory limit")
        );
        first.set(Observation::Connected(Connection::default()));
        assert_eq!(runtime.status("docs"), Some(RuntimeStatus::Connected));
        first.failed(Some(Ended::Exited(Some(1))), None);
        assert_eq!(runtime.status("docs"), Some(RuntimeStatus::Connected));
        drop(second);
        assert_eq!(runtime.status("docs"), Some(RuntimeStatus::Exited));
        drop(first);
        assert_eq!(runtime.status("docs"), None);
    }
}
