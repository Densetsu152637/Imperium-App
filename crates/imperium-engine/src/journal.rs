use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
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

/// The folder of a journal's older segments, `<id>.journal/`, beside `<id>.jsonl`. They are
/// named `NNNN.jsonl` from 0001, oldest first; the active segment stays `<id>.jsonl`.
pub fn segments_dir(journal: &Path) -> PathBuf {
    journal.with_extension("journal")
}

/// The number a segment's file name stands for (`0001.jsonl` is 1).
fn segment_number(name: &str) -> Option<u32> {
    let digits = name.strip_suffix(".jsonl")?;
    (digits.len() >= 4 && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|number| *number > 0)
}

/// The files of a journal, oldest first, and whether none is known to be missing.
fn journal_files(journal: &Path) -> (Vec<PathBuf>, bool) {
    let folder = segments_dir(journal);
    let mut complete = true;
    let mut numbered = Vec::new();
    match std::fs::read_dir(&folder) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        if let Some(number) = entry.file_name().to_str().and_then(segment_number) {
                            numbered.push((number, entry.path()));
                        }
                    }
                    Err(_) => complete = false,
                }
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => complete = false,
    }
    numbered.sort();
    complete &= numbered
        .iter()
        .zip(1u32..)
        .all(|((number, _), expected)| *number == expected);
    let mut files: Vec<PathBuf> = numbered.into_iter().map(|(_, path)| path).collect();
    files.push(journal.to_path_buf());
    (files, complete)
}

/// The whole journal as one run of bytes, every segment in order, and whether nothing of it is
/// missing or unreadable. An error when there is no journal at all, or the active segment
/// cannot be read.
pub fn journal_bytes(journal: &Path) -> std::io::Result<(Vec<u8>, bool)> {
    let (files, mut complete) = journal_files(journal);
    let mut bytes = Vec::new();
    let segmented = files.len() > 1;
    for path in &files {
        match std::fs::read(path) {
            Ok(read) => bytes.extend(read),
            Err(error) if path == journal => {
                // Just rotated: nothing written to the new active segment yet.
                if !(segmented && error.kind() == ErrorKind::NotFound) {
                    return Err(error);
                }
            }
            Err(_) => complete = false,
        }
    }
    Ok((bytes, complete))
}

/// The journal's length in bytes over every segment: a position in it stays the same when the
/// active segment is rotated.
pub fn journal_len(journal: &Path) -> u64 {
    journal_files(journal)
        .0
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|meta| meta.len())
        .sum()
}

/// What a journal with a part missing is taken to hold: labelled (secret) data, every label,
/// since what was lost may have named any.
fn missing_part() -> AgentEvent {
    AgentEvent {
        agent_id: ROOT_AGENT.to_owned(),
        event: SessionEvent::ConversationLabelled {
            conversation: crate::ratio::MAIN_CONVERSATION as u64,
            message: 0,
            labels: u32::MAX,
        },
    }
}

/// [`missing_part`] as a journal line, for a copy made from a journal with a part missing.
pub fn missing_part_line() -> Vec<u8> {
    let event = missing_part();
    let mut line = serde_json::to_vec(&Line {
        at_ms: 0,
        event: &event,
    })
    .unwrap_or_default();
    line.push(b'\n');
    line
}

/// The events recorded in a journal, oldest first, over every segment; unreadable lines are
/// skipped. A journal with a segment missing or unreadable starts with a label event, so it
/// counts as labelled.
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
    let (files, mut complete) = journal_files(path);
    let mut events = Vec::new();
    for file in &files {
        match std::fs::read(file) {
            Ok(bytes) => events.extend(
                String::from_utf8_lossy(&bytes)
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Stored>(line).ok())
                    .map(|stored| (stored.at_ms, stored.event)),
            ),
            // A session that has no journal yet is not one with a part missing.
            Err(error) if error.kind() == ErrorKind::NotFound && file == path => {}
            Err(_) => complete = false,
        }
    }
    if !complete {
        events.insert(0, (0, missing_part()));
    }
    events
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
    read_events(journal)
        .into_iter()
        .rev()
        .find_map(|event| match event.event {
            SessionEvent::ModelChanged { to, .. } if event.agent_id == ROOT_AGENT => Some(to),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> AgentEvent {
        AgentEvent {
            agent_id: ROOT_AGENT.to_owned(),
            event: SessionEvent::TextDelta { text: text.into() },
        }
    }

    fn write(path: &Path, texts: &[&str]) {
        let mut journal = Journal::open(path).unwrap();
        for text in texts {
            journal.record(&said(text)).unwrap();
        }
    }

    fn segmented(folder: &Path) -> PathBuf {
        let journal = folder.join("s.jsonl");
        write(&segments_dir(&journal).join("0001.jsonl"), &["a", "b"]);
        write(&segments_dir(&journal).join("0002.jsonl"), &["c"]);
        write(&journal, &["d"]);
        journal
    }

    #[test]
    fn a_journal_built_from_segments_by_hand_loads_whole_and_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let journal = segmented(dir.path());
        assert_eq!(read_events(&journal), ["a", "b", "c", "d"].map(said));
        let (bytes, complete) = journal_bytes(&journal).unwrap();
        assert!(complete);
        assert_eq!(bytes.len() as u64, journal_len(&journal));
    }

    #[test]
    fn a_missing_segment_makes_the_conversation_count_as_labelled() {
        let dir = tempfile::tempdir().unwrap();
        let journal = segmented(dir.path());
        std::fs::remove_file(segments_dir(&journal).join("0001.jsonl")).unwrap();
        let events = read_events(&journal);
        assert_eq!(
            events,
            [missing_part(), said("c"), said("d")],
            "the loss is told first"
        );
        assert_ne!(crate::agent::journalled_labels(&events, &[ROOT_AGENT]), 0);
        assert!(!journal_bytes(&journal).unwrap().1);
    }

    #[test]
    fn an_unreadable_segment_counts_as_labelled_and_no_journal_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        assert!(read_events(&journal).is_empty());
        // A folder where a segment's file should be cannot be read.
        std::fs::create_dir_all(segments_dir(&journal).join("0001.jsonl")).unwrap();
        assert_eq!(read_events(&journal), [missing_part()]);
    }
}
