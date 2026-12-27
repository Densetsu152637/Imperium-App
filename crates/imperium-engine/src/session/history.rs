//! The session's events in memory, bounded. The journal keeps every one of them; what is left
//! out of memory is read from it when the whole history is asked for.
//!
//! Past [`HISTORY_LIMIT`] events the older half is dropped, except what running state is still
//! rebuilt from while the session runs: labels, loaded tools, scope fingerprints and the first
//! message. Request and message ids are counted from the whole history when the session starts,
//! so trimming does not restart them.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};

use super::emitter::lock;

/// The most events a session keeps in memory once it has started.
pub(super) const HISTORY_LIMIT: usize = 20_000;

/// The events held: first those carried over from trimmed history, then every event from
/// `removed + carried` on.
#[derive(Debug, Default)]
pub(super) struct EventLog {
    events: Vec<AgentEvent>,
    /// How many of the recorded events are not held.
    removed: usize,
    /// How many of the held events stand for trimmed history.
    carried: usize,
    /// The most to hold; none while the session starts, which reads all of it.
    limit: Option<usize>,
    journal: PathBuf,
}

impl Deref for EventLog {
    type Target = Vec<AgentEvent>;

    fn deref(&self) -> &Self::Target {
        &self.events
    }
}

impl DerefMut for EventLog {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.events
    }
}

impl EventLog {
    /// How many events the session has recorded.
    pub(super) fn recorded(&self) -> usize {
        self.removed + self.events.len()
    }

    /// Where the event recorded `count`th (from 0) is held, or the first held one after it.
    pub(super) fn position(&self, count: usize) -> usize {
        count.saturating_sub(self.removed).min(self.events.len())
    }

    /// Adds a recorded event, trimming when there are too many.
    pub(super) fn add(&mut self, event: AgentEvent) {
        self.events.push(event);
        if let Some(limit) = self.limit
            && self.events.len() > limit
        {
            self.trim(limit / 2);
        }
    }

    fn trim(&mut self, recent: usize) {
        let split = self.events.len().saturating_sub(recent);
        let tail = self.events.split_off(split);
        let carried = carry(&self.events);
        self.removed += split - carried.len().min(split);
        self.carried = carried.len();
        self.events = carried;
        self.events.extend(tail);
    }

    /// Every event recorded: the trimmed ones from the journal, then those held.
    pub(super) fn whole(&self) -> Vec<AgentEvent> {
        if self.removed == 0 && self.carried == 0 {
            return self.events.clone();
        }
        let mut whole = crate::journal::read_events(&self.journal);
        whole.truncate(self.removed + self.carried);
        whole.extend_from_slice(&self.events[self.carried..]);
        whole
    }
}

/// What of `trimmed` running state is rebuilt from, each thing once.
fn carry(trimmed: &[AgentEvent]) -> Vec<AgentEvent> {
    let mut carried: Vec<AgentEvent> = Vec::new();
    let mut labels: HashMap<(&str, u64), usize> = HashMap::new();
    let mut tools: HashMap<&str, usize> = HashMap::new();
    let mut scopes: HashMap<(&str, &str), usize> = HashMap::new();
    let mut titled = false;
    for event in trimmed {
        let agent = event.agent_id.as_str();
        match &event.event {
            SessionEvent::ConversationLabelled {
                conversation,
                labels: held,
                ..
            } => match labels.get(&(agent, *conversation)) {
                Some(&at) => {
                    if let SessionEvent::ConversationLabelled { labels, .. } =
                        &mut carried[at].event
                    {
                        *labels |= held;
                    }
                }
                None => {
                    labels.insert((agent, *conversation), carried.len());
                    carried.push(event.clone());
                }
            },
            SessionEvent::ToolsLoaded { names: loaded, .. } => match tools.get(agent) {
                Some(&at) => {
                    if let SessionEvent::ToolsLoaded { names, .. } = &mut carried[at].event {
                        for name in loaded {
                            names.retain(|known| known != name);
                            names.push(name.clone());
                        }
                    }
                }
                None => {
                    tools.insert(agent, carried.len());
                    carried.push(event.clone());
                }
            },
            SessionEvent::ScopeEjected { scope, .. } => {
                match scopes.get(&(agent, scope.as_str())) {
                    Some(&at) => carried[at] = event.clone(),
                    None => {
                        scopes.insert((agent, scope), carried.len());
                        carried.push(event.clone());
                    }
                }
            }
            SessionEvent::ExtensionLoaded { .. } => {
                if !carried.contains(event) {
                    carried.push(event.clone());
                }
            }
            SessionEvent::TurnStarted { .. } if agent == ROOT_AGENT && !titled => {
                titled = true;
                carried.push(event.clone());
            }
            _ => {}
        }
    }
    carried
}

/// The session's events so far, shared between its agents and its handles.
#[derive(Debug, Clone, Default)]
pub(super) struct History(Arc<Mutex<EventLog>>);

impl History {
    /// The history of the session whose journal is `journal`, holding `events` from it.
    pub(super) fn new(journal: PathBuf, events: Vec<AgentEvent>) -> Self {
        History(Arc::new(Mutex::new(EventLog {
            events,
            journal,
            ..EventLog::default()
        })))
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, EventLog> {
        lock(&self.0)
    }

    /// Holds at most `limit` events from the next one on.
    pub(super) fn bound(&self, limit: usize) {
        self.lock().limit = Some(limit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(agent: &str, event: SessionEvent) -> AgentEvent {
        AgentEvent {
            agent_id: agent.to_owned(),
            event,
        }
    }

    fn said(n: usize) -> AgentEvent {
        event(
            ROOT_AGENT,
            SessionEvent::TextDelta {
                text: n.to_string(),
            },
        )
    }

    fn labelled(labels: u32) -> AgentEvent {
        event(
            ROOT_AGENT,
            SessionEvent::ConversationLabelled {
                conversation: 1,
                message: 0,
                labels,
            },
        )
    }

    fn fingerprint(scope: &str) -> AgentEvent {
        event(
            ROOT_AGENT,
            SessionEvent::ScopeEjected {
                scope: scope.to_owned(),
                fingerprint: "f".to_owned(),
            },
        )
    }

    #[test]
    fn the_history_stays_within_its_limit_and_keeps_the_state() {
        let history = History::new(PathBuf::from("none.jsonl"), Vec::new());
        history.bound(100);
        history.lock().add(labelled(1));
        history.lock().add(fingerprint("s1"));
        history.lock().add(labelled(4));
        for n in 0..1000 {
            history.lock().add(said(n));
            assert!(history.lock().len() <= 100);
        }
        let kept = history.lock();
        assert_eq!(kept.recorded(), 1003);
        assert_eq!(crate::agent::journalled_labels(&kept, &[ROOT_AGENT]), 5);
        assert!(kept.contains(&fingerprint("s1")));
        assert_eq!(kept[kept.position(1002)], said(999));
    }

    #[test]
    fn trimmed_events_are_still_read_from_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut journal = crate::journal::Journal::open(&path).unwrap();
        let history = History::new(path, Vec::new());
        history.bound(10);
        for n in 0..55 {
            journal.record(&said(n)).unwrap();
            history.lock().add(said(n));
        }
        let whole = history.lock().whole();
        assert_eq!(whole, (0..55).map(said).collect::<Vec<_>>());
    }
}
