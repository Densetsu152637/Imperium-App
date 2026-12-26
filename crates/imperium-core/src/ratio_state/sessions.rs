//! What was done about each session's older entries since the daemon started, and who is at it: a
//! session that opens waits for its own entries only, not for those of the others.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// How far a session's older entries were seen to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Stage {
    #[default]
    Unseen,
    /// The session opened with its sealed key and never asked: the key stays as it is until the
    /// next start.
    InUse,
    /// Asked for, and moved or left.
    Done,
}

#[derive(Debug, Default)]
struct Entry {
    busy: bool,
    stage: Stage,
}

#[derive(Debug, Default)]
pub(super) struct Sessions {
    entries: Mutex<HashMap<String, Entry>>,
    freed: Condvar,
}

/// A session held by one thread; dropping it records `stage` and lets the next one in.
pub(super) struct Held<'a> {
    sessions: &'a Sessions,
    session: String,
    pub(super) stage: Stage,
}

impl Sessions {
    fn entries(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until nobody else holds `session`.
    pub(super) fn hold(&self, session: &str) -> Held<'_> {
        let mut entries = self
            .freed
            .wait_while(self.entries(), |entries| {
                entries.get(session).is_some_and(|entry| entry.busy)
            })
            .unwrap_or_else(PoisonError::into_inner);
        let entry = entries.entry(session.to_owned()).or_default();
        entry.busy = true;
        Held {
            sessions: self,
            session: session.to_owned(),
            stage: entry.stage,
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let stage = self.stage;
        self.sessions
            .entries()
            .insert(self.session.clone(), Entry { busy: false, stage });
        self.sessions.freed.notify_all();
    }
}
