//! The durable inbox of a persistent agent: the work items waiting for it, in `inbox.json` with
//! the previous copy beside it. The session's queue delivers them; this is what a restart
//! restores them from.

use super::AgentStore;
use crate::state::DaemonState;
use imperium_protocol::session::{AgentEvent, QueuedMessage, ROOT_AGENT, SessionEvent};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};

const VERSION: u32 = 1;
const INBOX: &str = "inbox.json";
const PREVIOUS: &str = "inbox.json.bak";
/// How `imperium_engine::turn_capped_id` begins: the limit such a message ran under ended with
/// the daemon that held it.
const CAPPED: &str = "capped-";
/// The most items that left the queue and whose turn has not been told yet.
const TAKEN: usize = 8;

/// Where a work item came from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
// `Review` and `Schedule` are read from files; nothing here tells them apart yet.
#[allow(dead_code)]
pub(crate) enum Origin {
    User,
    /// The report of a session the agent started on its own initiative.
    Report,
    Review,
    Schedule,
    /// Also an origin a later version names.
    #[default]
    #[serde(other)]
    Unknown,
}

/// The restriction an item's turn runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
// `Lost` is only ever read from a file.
#[allow(dead_code)]
pub(crate) enum Limit {
    Nothing,
    /// The review's tools and limits.
    Initiative,
    /// A limit that cannot be restored: the item waits for the user.
    #[serde(other)]
    Lost,
}

/// What may be done with an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Run(Limit),
    Held,
}

/// One waiting work item; the message's id is also the id of the turn it starts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Item {
    pub(crate) message: QueuedMessage,
    #[serde(default)]
    pub(crate) origin: Origin,
    /// Absent is a limit that cannot be restored.
    #[serde(default)]
    pub(crate) limit: Option<Limit>,
    /// The labels of the conversation the text came from, to apply before it is delivered.
    #[serde(default)]
    pub(crate) label_mask: u64,
    #[serde(default)]
    pub(crate) attempts: u32,
    #[serde(default)]
    pub(crate) merge_key: Option<String>,
}

impl Item {
    fn new(
        message: &QueuedMessage,
        describe: impl Fn(&QueuedMessage) -> (Origin, Option<Limit>),
    ) -> Self {
        let (origin, limit) = describe(message);
        Self {
            message: message.clone(),
            origin,
            limit,
            label_mask: 0,
            attempts: 0,
            merge_key: None,
        }
    }

    /// An unknown origin is held to the strictest limit; a lost limit holds the item.
    pub(crate) fn admission(&self) -> Admission {
        match self.limit {
            None | Some(Limit::Lost) => Admission::Held,
            Some(_) if self.origin == Origin::Unknown => Admission::Run(Limit::Initiative),
            Some(limit) => Admission::Run(limit),
        }
    }
}

/// An item whose turn restarts cut off more often than it is taken up again: it waits for the
/// user, who continues or discards it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Waiting {
    pub(crate) item: Item,
    /// The calls the interrupted attempts completed.
    #[serde(default)]
    pub(crate) completed_calls: Vec<String>,
}

/// The inbox's file.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct Kept {
    version: u32,
    #[serde(default)]
    items: Vec<Item>,
    /// Ids taken from a session's queue: never taken twice.
    #[serde(default)]
    imported: BTreeSet<String>,
    /// Items that left the queue and whose turn has not started yet.
    #[serde(default)]
    taken: Vec<Item>,
    /// The item whose turn is running. It is never delivered from here again: the engine goes
    /// on with a turn a restart cut off.
    #[serde(default)]
    running: Option<Item>,
    #[serde(default)]
    waiting: Vec<Waiting>,
}

/// An agent's inbox. Every change is on disk before it returns.
#[derive(Debug)]
pub(crate) struct Inbox {
    dir: PathBuf,
    kept: Kept,
}

impl Inbox {
    /// Reads the inbox: the previous copy when the current one is torn, and an error for one
    /// written by a newer version or unreadable in both copies.
    pub(crate) fn open(store: &AgentStore) -> Result<Self, String> {
        let dir = store.dir.clone();
        let mut torn = false;
        for name in [INBOX, PREVIOUS] {
            let bytes = match std::fs::read(dir.join(name)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("the agent's inbox cannot be read: {error}")),
            };
            match serde_json::from_slice::<Kept>(&bytes) {
                Ok(kept) if kept.version <= VERSION => return Ok(Self { dir, kept }),
                Ok(_) => {
                    return Err("the agent's inbox was written by a newer version".to_string());
                }
                Err(_) => torn = true,
            }
        }
        if torn {
            return Err("the agent's inbox is damaged".to_string());
        }
        Ok(Self {
            dir,
            kept: Kept::default(),
        })
    }

    /// Writes `kept`, keeping the current file as the previous copy, and adopts it.
    fn write(&mut self, mut kept: Kept) -> Result<(), String> {
        kept.version = VERSION;
        let written = (|| {
            let next = self.dir.join("inbox.json.tmp");
            let mut file = std::fs::File::create(&next)?;
            std::io::Write::write_all(&mut file, &serde_json::to_vec(&kept)?)?;
            file.sync_all()?;
            let current = self.dir.join(INBOX);
            // A torn current file must not replace the good previous copy.
            let sound = std::fs::read(&current)
                .is_ok_and(|bytes| serde_json::from_slice::<Kept>(&bytes).is_ok());
            if sound {
                std::fs::copy(&current, self.dir.join(PREVIOUS))?;
            }
            std::fs::rename(next, current)
        })();
        written.map_err(|error| format!("the agent's inbox cannot be written: {error}"))?;
        self.kept = kept;
        Ok(())
    }

    fn change(&mut self, change: impl FnOnce(&mut Kept)) -> Result<(), String> {
        let mut kept = self.kept.clone();
        change(&mut kept);
        self.write(kept)
    }

    #[cfg(test)]
    fn items(&self) -> &[Item] {
        &self.kept.items
    }

    /// The messages to restore the session's queue with: what the journal holds is taken in
    /// first, once each, and a held item stays here.
    pub(crate) fn restore(
        &mut self,
        journalled: &[QueuedMessage],
        describe: impl Fn(&QueuedMessage) -> (Origin, Option<Limit>),
    ) -> Result<Vec<Item>, String> {
        let fresh: Vec<Item> = journalled
            .iter()
            .filter(|message| {
                !message.id.starts_with(CAPPED) && !self.kept.imported.contains(&message.id)
            })
            .map(|message| Item::new(message, &describe))
            .collect();
        if !fresh.is_empty() {
            self.change(|kept| {
                kept.imported
                    .extend(fresh.iter().map(|item| item.message.id.clone()));
                kept.items.extend(fresh);
            })?;
        }
        Ok(self
            .kept
            .items
            .iter()
            .filter(|item| item.admission() != Admission::Held)
            .cloned()
            .collect())
    }

    /// A message of the user's kept before the agent has a session: the session that starts
    /// restores it, so it is delivered once, whenever that is.
    pub(crate) fn add_user_item(&mut self, id: &str, text: &str) -> Result<(), String> {
        let message = QueuedMessage {
            id: id.to_string(),
            text: text.to_string(),
            steer: false,
            attachments: Vec::new(),
            user_typed: false,
            priority: Default::default(),
            sender: Default::default(),
            count: Default::default(),
        };
        let item = Item::new(&message, |_| (Origin::User, Some(Limit::Nothing)));
        self.change(|kept| {
            // Taken in already, so the journal of a restart does not add it a second time.
            kept.imported.insert(item.message.id.clone());
            kept.items.push(item);
        })
    }

    /// The session's queue as it now is. A held item is not in that queue, so it stays.
    pub(crate) fn keep(
        &mut self,
        queued: &[QueuedMessage],
        describe: impl Fn(&QueuedMessage) -> (Origin, Option<Limit>),
    ) -> Result<(), String> {
        let items: Vec<Item> = queued
            .iter()
            .filter(|message| !message.id.starts_with(CAPPED))
            .map(|message| {
                let known = self
                    .kept
                    .items
                    .iter()
                    .find(|item| item.message.id == message.id);
                match known {
                    Some(item) => Item {
                        message: message.clone(),
                        ..item.clone()
                    },
                    None => Item::new(message, &describe),
                }
            })
            .collect();
        self.change(|kept| {
            let mut held = Vec::new();
            for item in std::mem::take(&mut kept.items) {
                if items.iter().any(|new| new.message.id == item.message.id) {
                    continue;
                }
                if item.admission() == Admission::Held {
                    held.push(item);
                } else {
                    kept.taken.push(item);
                }
            }
            let excess = kept.taken.len().saturating_sub(TAKEN);
            kept.taken.drain(..excess);
            kept.items = held;
            kept.imported
                .extend(items.iter().map(|item| item.message.id.clone()));
            kept.items.extend(items);
        })
    }

    /// A turn began with `text`: the item it took from the queue is now running.
    pub(crate) fn started(&mut self, text: &str) -> Result<(), String> {
        if !self.kept.taken.iter().any(|item| item.message.text == text) {
            return Ok(());
        }
        self.change(|kept| {
            kept.running = std::mem::take(&mut kept.taken)
                .into_iter()
                .find(|item| item.message.text == text)
                .map(|item| Item {
                    attempts: item.attempts + 1,
                    ..item
                });
        })
    }

    /// The running turn ended, whatever way: it is not delivered again.
    pub(crate) fn ended(&mut self) -> Result<(), String> {
        if self.kept.running.is_none() {
            return Ok(());
        }
        self.change(|kept| kept.running = None)
    }

    /// The engine gave the running turn up after restarts: its item waits for the user.
    pub(crate) fn given_up(&mut self, completed_calls: Vec<String>) -> Result<(), String> {
        if self.kept.running.is_none() {
            return Ok(());
        }
        self.change(|kept| {
            kept.waiting.extend(kept.running.take().map(|item| Waiting {
                item,
                completed_calls,
            }));
        })
    }

    pub(crate) fn running(&self) -> Option<&Item> {
        self.kept.running.as_ref()
    }

    /// What waits for the user: turns given up on, then items whose limit was lost.
    pub(crate) fn waiting(&self) -> Vec<Waiting> {
        let lost = self
            .kept
            .items
            .iter()
            .filter(|item| item.admission() == Admission::Held)
            .map(|item| Waiting {
                item: item.clone(),
                completed_calls: Vec::new(),
            });
        self.kept.waiting.iter().cloned().chain(lost).collect()
    }

    /// Takes a waiting item out, for the user to continue or discard it.
    pub(crate) fn take_waiting(&mut self, item_id: &str) -> Result<Waiting, String> {
        let found = self
            .waiting()
            .into_iter()
            .find(|waiting| waiting.item.message.id == item_id)
            .ok_or_else(|| "no work with this id is waiting for you".to_string())?;
        self.change(|kept| {
            kept.waiting
                .retain(|waiting| waiting.item.message.id != item_id);
            kept.items.retain(|item| item.message.id != item_id);
        })?;
        Ok(found)
    }
}

/// Whether the agent has an item that may run (a held one waits for the user). Creates
/// nothing; an inbox that cannot be read counts as empty.
pub(crate) fn has_queued(data_dir: &std::path::Path, agent_id: &str) -> bool {
    super::folder(data_dir, agent_id).is_some_and(|dir| {
        Inbox::open(&AgentStore { dir }).is_ok_and(|inbox| {
            inbox
                .kept
                .items
                .iter()
                .any(|item| item.admission() != Admission::Held)
        })
    })
}

/// A live agent's inbox, as its session's queue store.
#[derive(Debug)]
pub(crate) struct AgentInbox {
    inbox: Mutex<Inbox>,
    daemon: Weak<DaemonState>,
    agent_id: String,
}

impl AgentInbox {
    pub(crate) fn open(
        daemon: &Arc<DaemonState>,
        store: &AgentStore,
        agent_id: &str,
    ) -> Result<Self, String> {
        Ok(Self {
            inbox: Mutex::new(Inbox::open(store)?),
            daemon: Arc::downgrade(daemon),
            agent_id: agent_id.to_string(),
        })
    }

    /// One step on the inbox; a write that fails is logged by the caller.
    pub(crate) fn with<R>(&self, step: impl FnOnce(&mut Inbox) -> R) -> R {
        step(&mut self.inbox.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Brings the running item up to what the session's history says of its turn.
    pub(crate) fn settle(&self, history: &[AgentEvent]) {
        let root = |event: &&AgentEvent| event.agent_id == ROOT_AGENT;
        let Some(start) = history.iter().rposition(|event| {
            root(&event) && matches!(event.event, SessionEvent::TurnStarted { .. })
        }) else {
            return;
        };
        let SessionEvent::TurnStarted { text, .. } = &history[start].event else {
            return;
        };
        let result = self.with(|inbox| {
            // Another turn began, so the one before it is over: a turn that is gone on with
            // begins no new one.
            if inbox
                .running()
                .is_some_and(|item| &item.message.text != text)
            {
                inbox.ended()?;
            }
            if inbox.running().is_none() {
                inbox.started(text)?;
            }
            if inbox
                .running()
                .is_none_or(|item| &item.message.text != text)
            {
                return Ok(());
            }
            for event in history[start + 1..].iter().filter(root) {
                match &event.event {
                    SessionEvent::TurnCompleted { .. } => return inbox.ended(),
                    SessionEvent::TurnFailed { message, .. } => {
                        return if imperium_engine::cut_off_by_restart(message) {
                            inbox.given_up(completed_calls(&history[start + 1..]))
                        } else {
                            inbox.ended()
                        };
                    }
                    _ => {}
                }
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(agent = %self.agent_id, %error, "the inbox was not updated");
        }
    }

    fn describe(&self, message: &QueuedMessage) -> (Origin, Option<Limit>) {
        let report = self
            .daemon
            .upgrade()
            .is_some_and(|daemon| daemon.initiative().is_report(&self.agent_id, &message.id));
        if report {
            (Origin::Report, Some(Limit::Initiative))
        } else {
            (Origin::User, Some(Limit::Nothing))
        }
    }
}

impl imperium_engine::QueueStore for AgentInbox {
    fn restore(&self, journalled: Vec<QueuedMessage>) -> Vec<QueuedMessage> {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        let items = match inbox.restore(&journalled, |message| self.describe(message)) {
            Ok(items) => items,
            Err(error) => {
                tracing::warn!(agent = %self.agent_id, %error, "the inbox was not updated");
                return journalled;
            }
        };
        if let Some(daemon) = self.daemon.upgrade() {
            let book = daemon.initiative();
            for item in &items {
                // The restriction is in force again before the message can run.
                if item.admission() == Admission::Run(Limit::Initiative)
                    && !book.is_report(&self.agent_id, &item.message.id)
                {
                    book.register_report(&self.agent_id, &item.message.id);
                }
            }
        }
        items.into_iter().map(|item| item.message).collect()
    }

    fn keep(&self, queued: &[QueuedMessage]) {
        let mut inbox = self.inbox.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = inbox.keep(queued, |message| self.describe(message)) {
            tracing::warn!(agent = %self.agent_id, %error, "the inbox was not updated");
        }
    }
}

/// The root agent's calls that finished, as the history has them.
fn completed_calls(history: &[AgentEvent]) -> Vec<String> {
    let finished: BTreeSet<&str> = history
        .iter()
        .filter_map(|event| match &event.event {
            SessionEvent::ToolFinished { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    history
        .iter()
        .filter(|event| event.agent_id == ROOT_AGENT)
        .filter_map(|event| match &event.event {
            SessionEvent::ToolStarted {
                call_id,
                tool,
                summary,
                ..
            } if finished.contains(call_id.as_str()) => Some(format!("{tool}: {summary}")),
            _ => None,
        })
        .collect()
}

/// What an event of an agent's session means for its running item.
pub(crate) fn observe(daemon: &DaemonState, agent_id: &str, event: &AgentEvent) {
    if event.agent_id != ROOT_AGENT
        || !matches!(
            event.event,
            SessionEvent::TurnStarted { .. }
                | SessionEvent::TurnCompleted { .. }
                | SessionEvent::TurnFailed { .. }
        )
    {
        return;
    }
    if let (Some(inbox), Some(session)) = (
        daemon.project_agents().inbox(agent_id),
        daemon.project_agents().agent(agent_id),
    ) {
        inbox.settle(&session.subscribe_with_history().0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(id: &str) -> QueuedMessage {
        serde_json::from_value(json!({"id": id, "text": "t", "steer": false})).unwrap()
    }

    fn user(_: &QueuedMessage) -> (Origin, Option<Limit>) {
        (Origin::User, Some(Limit::Nothing))
    }

    #[test]
    fn an_import_cut_off_before_the_clear_takes_each_message_once_and_no_capped_one() {
        let data = tempfile::tempdir().unwrap();
        let store = AgentStore::open(data.path(), "a1").unwrap();
        let queued = [message("q1"), message("capped-q2")];
        let restored = Inbox::open(&store).unwrap().restore(&queued, user).unwrap();
        assert_eq!(restored.len(), 1);
        // The journal still holds it: it is restored once, not twice.
        let mut again = Inbox::open(&store).unwrap();
        assert_eq!(again.restore(&queued, user).unwrap().len(), 1);
        // Run and gone, it is not taken again from an older journal.
        again.keep(&[], user).unwrap();
        assert!(again.restore(&queued, user).unwrap().is_empty());
    }

    #[test]
    fn a_started_item_is_not_delivered_again_and_a_given_up_one_waits() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentStore::open(dir.path(), "a").unwrap();
        let mut inbox = Inbox::open(&store).unwrap();
        let (first, second) = (message("1"), message("2"));
        inbox.keep(&[first.clone(), second.clone()], user).unwrap();
        inbox.keep(std::slice::from_ref(&second), user).unwrap();
        inbox.started(&first.text).unwrap();
        // A restart now: the running item is the engine's to go on with, not the queue's.
        let mut inbox = Inbox::open(&store).unwrap();
        let restored = inbox.restore(std::slice::from_ref(&second), user).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].message.id, "2");
        inbox.given_up(vec!["write: a".into()]).unwrap();
        assert!(inbox.running().is_none());
        assert_eq!(inbox.waiting()[0].completed_calls, ["write: a"]);
        // The next item runs, and ends for good.
        inbox.keep(&[], user).unwrap();
        inbox.started(&second.text).unwrap();
        inbox.ended().unwrap();
        assert!(inbox.running().is_none());
        assert_eq!(inbox.take_waiting("1").unwrap().item.message.id, "1");
        assert!(inbox.waiting().is_empty());
        assert!(inbox.take_waiting("1").is_err());
    }

    #[test]
    fn the_history_says_whether_a_running_item_ended_or_was_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentStore::open(dir.path(), "a").unwrap();
        let agent = AgentInbox {
            inbox: Mutex::new(Inbox::open(&store).unwrap()),
            daemon: Weak::new(),
            agent_id: "a".into(),
        };
        let event = |value: serde_json::Value| AgentEvent {
            agent_id: ROOT_AGENT.to_string(),
            event: serde_json::from_value(value).unwrap(),
        };
        let started = event(json!({"type": "turn_started", "text": "t"}));
        let failed = |message: &str| event(json!({"type": "turn_failed", "message": message}));
        for (end, waits) in [
            ("stopped by the user", 0),
            ("the daemon stopped during this turn", 1),
        ] {
            let id = format!("q{waits}");
            agent.with(|inbox| {
                inbox.keep(&[message(&id)], user).unwrap();
                inbox.keep(&[], user).unwrap();
            });
            agent.settle(&[started.clone(), failed(end)]);
            agent.with(|inbox| {
                assert!(inbox.running().is_none());
                assert_eq!(inbox.waiting().len(), waits);
            });
        }
    }

    #[test]
    fn unknown_origins_are_capped_and_lost_limits_held() {
        let item = |origin, limit| Item {
            message: message("q1"),
            origin,
            limit,
            label_mask: 0,
            attempts: 0,
            merge_key: None,
        };
        assert_eq!(
            item(Origin::Unknown, Some(Limit::Nothing)).admission(),
            Admission::Run(Limit::Initiative)
        );
        assert_eq!(item(Origin::User, None).admission(), Admission::Held);
        assert_eq!(
            serde_json::from_str::<Origin>("\"new\"").unwrap(),
            Origin::Unknown
        );
        assert_eq!(
            serde_json::from_str::<Limit>("\"new\"").unwrap(),
            Limit::Lost
        );
    }

    #[test]
    fn a_torn_inbox_loads_the_previous_copy_and_edits_are_kept() {
        let data = tempfile::tempdir().unwrap();
        let store = AgentStore::open(data.path(), "a1").unwrap();
        let mut inbox = Inbox::open(&store).unwrap();
        inbox.restore(&[message("q1")], user).unwrap();
        let mut changed = message("q1");
        changed.text = "changed".into();
        inbox.keep(&[changed], user).unwrap();
        assert_eq!(inbox.items()[0].message.text, "changed");
        std::fs::write(store.dir.join(INBOX), "{\"vers").unwrap();
        let previous = Inbox::open(&store).unwrap();
        assert_eq!(previous.items()[0].message.text, "t");
        std::fs::write(store.dir.join(INBOX), "{\"version\": 2}").unwrap();
        assert!(Inbox::open(&store).is_err());
    }
}
