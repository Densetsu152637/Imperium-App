use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use imperium_protocol::session::AgentEvent;
use serde::{Deserialize, Serialize};

/// Append-only JSON Lines record of a session: one object per event, with a timestamp.
#[derive(Debug)]
pub(crate) struct Journal {
    file: File,
}

#[derive(Serialize)]
struct Line<'a> {
    at_ms: u64,
    #[serde(flatten)]
    event: &'a AgentEvent,
}

impl Journal {
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Journal { file })
    }

    pub(crate) fn record(&mut self, event: &AgentEvent) -> std::io::Result<()> {
        let at_ms = imperium_api::time::unix_ms();
        let mut line = serde_json::to_vec(&Line { at_ms, event })?;
        line.push(b'\n');
        self.file.write_all(&line)
    }

    /// Flushes every recorded line to the disk, so it is there after a power cut too.
    pub(crate) fn sync(&mut self) -> std::io::Result<()> {
        self.file.sync_data()
    }
}

/// The events recorded in a journal, oldest first; unreadable lines are skipped.
pub fn read_events(path: &Path) -> Vec<AgentEvent> {
    read_timed_events(path)
        .into_iter()
        .map(|(_, event)| event)
        .collect()
}

/// [`read_events`] with the time each event was recorded, in milliseconds since the Unix epoch
/// (0 for a line without one).
pub(crate) fn read_timed_events(path: &Path) -> Vec<(u64, AgentEvent)> {
    #[derive(Deserialize)]
    struct Stored {
        #[serde(default)]
        at_ms: u64,
        #[serde(flatten)]
        event: AgentEvent,
    }
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Stored>(line).ok())
        .map(|stored| (stored.at_ms, stored.event))
        .collect()
}

/// Where a session's root conversation is kept between turns, beside its journal.
pub fn messages_path(journal: &Path) -> std::path::PathBuf {
    journal.with_extension("messages.json")
}

/// Every file a session may keep its root conversation in, beside its journal: the file itself
/// and the copies its replacement leaves (an unfinished write, the previous content, a damaged
/// file set aside). For whoever erases or moves a session's storage.
pub fn conversation_files(journal: &Path) -> Vec<std::path::PathBuf> {
    let messages = messages_path(journal);
    // The file, and whatever lies beside it under its name with a further suffix: a file set
    // aside gets a name that is free, so the names are not a fixed list.
    let copies = messages
        .file_name()
        .and_then(|name| name.to_str())
        .zip(messages.parent())
        .map(|(name, folder)| {
            let prefix = format!("{name}.");
            std::fs::read_dir(folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(&prefix))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut files = vec![messages];
    files.extend(copies);
    files
}

/// The model a session's journal last switched its root agent to, if it was ever switched, so
/// a resumed session keeps it.
pub fn journalled_model(journal: &Path) -> Option<String> {
    use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
    read_events(journal)
        .into_iter()
        .rev()
        .find_map(|event| match event.event {
            SessionEvent::ModelChanged { to, .. } if event.agent_id == ROOT_AGENT => Some(to),
            _ => None,
        })
}
