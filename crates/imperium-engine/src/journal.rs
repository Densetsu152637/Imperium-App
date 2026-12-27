use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use imperium_protocol::session::AgentEvent;
use serde::{Deserialize, Serialize};

/// Append-only JSON Lines record of a session: one object per event, with a timestamp.
#[derive(Debug)]
pub(crate) struct Journal {
    /// `None` once [`Journal::close`] was called: a replaced session writes nothing more.
    file: Option<File>,
    /// The exclusive lock on the sibling file [`lock_path`], held while this journal is live.
    lock: Option<File>,
}

/// The file locked in place of the journal: a lock on the journal itself is mandatory on
/// Windows and would stop it being read and exported while its session runs.
fn lock_path(journal: &Path) -> PathBuf {
    let mut name = journal.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

fn take_lock(journal: &Path) -> std::io::Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path(journal))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "another running session holds this journal",
        )),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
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
        let lock = take_lock(path)?;
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Journal {
            file: Some(file),
            lock: Some(lock),
        })
    }

    /// Lets another session open the journal. This one still writes: it is for a session
    /// nothing holds any more, whose task has not ended yet.
    pub(crate) fn release_lock(&mut self) {
        self.lock = None;
    }

    /// Ends writing and releases the lock, for a session that another one replaces: nothing of
    /// it is written after the new session's first line.
    pub(crate) fn close(&mut self) {
        self.file = None;
        self.lock = None;
    }

    pub(crate) fn record(&mut self, event: &AgentEvent) -> std::io::Result<()> {
        let at_ms = imperium_api::time::unix_ms();
        let mut line = serde_json::to_vec(&Line { at_ms, event })?;
        line.push(b'\n');
        match &mut self.file {
            Some(file) => file.write_all(&line),
            None => Ok(()),
        }
    }

    /// Flushes every recorded line to the disk, so it is there after a power cut too.
    pub(crate) fn sync(&mut self) -> std::io::Result<()> {
        self.file.as_ref().map_or(Ok(()), File::sync_data)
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

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn a_held_journal_cannot_be_opened_again_but_can_be_read() {
        let dir = std::env::temp_dir().join(format!("journal-lock-{}", std::process::id()));
        let path = dir.join("s.jsonl");
        let mut first = Journal::open(&path).unwrap();
        let error = Journal::open(&path).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        // The journal itself is not locked: reading it works while it is held.
        assert!(std::fs::read_to_string(&path).is_ok());
        first.close();
        first.sync().unwrap();
        let mut second = Journal::open(&path).unwrap();
        second.release_lock();
        assert!(Journal::open(&path).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
}
