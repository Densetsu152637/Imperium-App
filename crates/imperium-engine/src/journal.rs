use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};

use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};
use serde::{Deserialize, Serialize};

/// Append-only JSON Lines record of a session: one object per event, with a timestamp.
#[derive(Debug)]
pub(crate) struct Journal {
    /// `None` once [`Journal::close`] was called: a replaced session writes nothing more.
    file: Option<File>,
    /// The exclusive lock on the sibling file [`lock_path`], held while this journal is live.
    lock: Option<File>,
    path: PathBuf,
    /// The size past which the active segment is set aside; `None` (the default): never.
    rotate_at: Option<u64>,
}

/// The size of a segment of a persistent agent's journal, when rotation is on.
pub const SEGMENT_BYTES: u64 = 8 * 1024 * 1024;

/// The first line of a segment made by rotation: its number, so that the loss of the segment
/// before it is noticed. Not an event: readers of events skip it.
#[derive(Serialize, Deserialize)]
struct SegmentHead {
    segment: u32,
}

/// Whether a journal is there: its active segment, or older ones (a crash between setting the
/// active segment aside and starting the next one leaves only those).
pub fn journal_exists(journal: &Path) -> bool {
    journal.exists() || segments_dir(journal).is_dir()
}

/// The segment number the head of the active segment names, when it has one.
fn head_number(journal: &Path) -> Option<u32> {
    let mut first = String::new();
    BufReader::new(File::open(journal).ok()?)
        .read_line(&mut first)
        .ok()?;
    serde_json::from_str::<SegmentHead>(&first)
        .ok()
        .map(|head| head.segment)
}

/// The file locked in place of the journal: a lock on the journal itself is mandatory on
/// Windows and would stop it being read and exported while its session runs.
fn lock_path(journal: &Path) -> PathBuf {
    let mut name = journal.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// The files beside a journal that only an erased session is rid of: the candidate tools'
/// signing key and the journal's lock file.
pub fn key_and_lock_files(journal: &Path) -> [PathBuf; 2] {
    [journal.with_extension("candidates.key"), lock_path(journal)]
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
            path: path.to_path_buf(),
            rotate_at: None,
        })
    }

    /// Lets another session open the journal. This one still writes: it is for a session
    /// nothing holds any more, whose task has not ended yet.
    pub(crate) fn release_lock(&mut self) {
        self.lock = None;
    }

    /// Takes the lock again after [`Journal::release_lock`], when no replacement started.
    pub(crate) fn retake_lock(&mut self) -> std::io::Result<()> {
        if self.lock.is_none() && self.file.is_some() {
            self.lock = Some(take_lock(&self.path)?);
        }
        Ok(())
    }

    /// Ends writing and releases the lock, for a session that another one replaces: nothing of
    /// it is written after the new session's first line.
    pub(crate) fn close(&mut self) {
        self.file = None;
        self.lock = None;
    }

    /// Sets the active segment aside once it holds `bytes`.
    pub(crate) fn rotate_at(&mut self, bytes: u64) {
        self.rotate_at = Some(bytes);
    }

    /// Moves a full active segment to `<id>.journal/NNNN.jsonl` and starts the next. A line is
    /// only ever in one of the two: the move is one rename.
    fn rotate(&mut self) -> std::io::Result<()> {
        let Some(limit) = self.rotate_at else {
            return Ok(());
        };
        let Some(file) = &self.file else {
            return Ok(());
        };
        if file.metadata()?.len() < limit {
            return Ok(());
        }
        let folder = segments_dir(&self.path);
        std::fs::create_dir_all(&folder)?;
        let older = journal_files(&self.path).0.len() - 1;
        let number = u32::try_from(older + 1).unwrap_or(u32::MAX);
        let to = folder.join(format!("{number:04}.jsonl"));
        // Never over a segment that is there (a gap would make this number one in use).
        if to.exists() {
            return Ok(());
        }
        file.sync_data()?;
        std::fs::rename(&self.path, &to)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let mut head = serde_json::to_vec(&SegmentHead {
            segment: number.saturating_add(1),
        })?;
        head.push(b'\n');
        let written = file.write_all(&head);
        self.file = Some(file);
        written
    }

    pub(crate) fn record(&mut self, event: &AgentEvent) -> std::io::Result<()> {
        let at_ms = imperium_api::time::unix_ms();
        let mut line = serde_json::to_vec(&Line { at_ms, event })?;
        line.push(b'\n');
        // Before the line is written: a failed rotation leaves it going to the active segment.
        if let Err(error) = self.rotate() {
            tracing::warn!(path = %self.path.display(), %error, "could not rotate the journal");
        }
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
    // The active segment says which it is: every one before it has to be there.
    if let Some(number) = head_number(journal) {
        complete &= numbered.len() + 1 >= number as usize;
    }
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

    fn labelled(labels: u32) -> AgentEvent {
        AgentEvent {
            agent_id: ROOT_AGENT.to_owned(),
            event: SessionEvent::ConversationLabelled {
                conversation: 1,
                message: 0,
                labels,
            },
        }
    }

    #[test]
    fn a_rotated_journal_replays_the_same_and_keeps_its_first_label() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        let mut events = vec![labelled(2)];
        events.push(AgentEvent {
            agent_id: ROOT_AGENT.to_owned(),
            event: SessionEvent::ModelChanged {
                from: "a".into(),
                to: "b".into(),
                compacted: false,
            },
        });
        events.extend((0..40).map(|n| said(&n.to_string())));
        let mut writer = Journal::open(&journal).unwrap();
        writer.rotate_at(200);
        for event in &events {
            writer.record(event).unwrap();
        }
        assert!(segments_dir(&journal).join("0002.jsonl").is_file());
        // A reader needs no rotation setting, and loses and repeats nothing.
        assert_eq!(read_events(&journal), events);
        assert_eq!(journalled_model(&journal).as_deref(), Some("b"));
        assert_eq!(
            crate::agent::journalled_labels(&read_events(&journal), &[ROOT_AGENT]),
            2
        );
        // A crash between the move and the new segment: everything is still read.
        let last = std::fs::read(&journal).unwrap();
        let count = journal_files(&journal).0.len();
        let aside = segments_dir(&journal).join(format!("{count:04}.jsonl"));
        std::fs::rename(&journal, &aside).unwrap();
        assert!(journal_exists(&journal));
        assert_eq!(read_events(&journal), events);
        // The head of the active segment tells the loss of the one before it.
        std::fs::rename(&aside, &journal).unwrap();
        assert_eq!(std::fs::read(&journal).unwrap(), last);
        std::fs::remove_file(segments_dir(&journal).join(format!("{:04}.jsonl", count - 1)))
            .unwrap();
        assert_eq!(read_events(&journal)[0], missing_part());
    }

    #[test]
    fn a_journal_is_not_rotated_unless_it_is_asked_to() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("s.jsonl");
        write(&journal, &["a", "b", "c"]);
        assert!(!segments_dir(&journal).exists());
        let text = std::fs::read_to_string(&journal).unwrap();
        assert_eq!(text.lines().count(), 3);
    }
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
