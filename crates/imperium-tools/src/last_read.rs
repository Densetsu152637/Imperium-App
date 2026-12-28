//! The stale-write check (66/E4b): what each agent last saw of a file, and what the user saved in
//! the editor meanwhile. Both live in memory, so a restarted daemon starts empty.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use crate::file_locks::{self, LockKey};

/// A larger file is compared by its length and modification time.
const MAX_HASHED: u64 = 4 * 1024 * 1024;
/// The most names a note lists.
const NOTE_NAMES: usize = 20;

/// What a file held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stamp {
    Content(u64),
    Large(u64, Option<SystemTime>),
}

fn hash(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn stamp(bytes: &[u8], modified: Option<SystemTime>) -> Stamp {
    if bytes.len() as u64 > MAX_HASHED {
        Stamp::Large(bytes.len() as u64, modified)
    } else {
        Stamp::Content(hash(bytes))
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct Saves {
    /// What the user last saved to each file.
    latest: HashMap<LockKey, Stamp>,
    /// The files saved since the last note, in order.
    unreported: Vec<PathBuf>,
}

/// The user's own saves in one session.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserSaves(Arc<Mutex<Saves>>);

impl UserSaves {
    /// The user saved `bytes` to `path`.
    pub(crate) fn record(&self, path: &Path, bytes: &[u8]) {
        let Ok(key) = file_locks::key_for(path) else {
            return;
        };
        let modified = std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok();
        let mut saves = lock(&self.0);
        saves.latest.insert(key, stamp(bytes, modified));
        if !saves.unreported.iter().any(|one| one == path) {
            saves.unreported.push(path.to_path_buf());
        }
    }

    /// The note for the next turn: which files the user saved, by name only, once. A name that
    /// could disguise itself (a control or direction character) is counted, not shown.
    pub(crate) fn take_note(&self, root: &Path) -> Option<String> {
        let paths = std::mem::take(&mut lock(&self.0).unreported);
        if paths.is_empty() {
            return None;
        }
        let (mut names, mut hidden) = (Vec::new(), 0);
        for path in &paths {
            let name = path.strip_prefix(root).unwrap_or(path).to_string_lossy();
            let disguised = name.chars().any(|c| {
                c.is_control()
                    || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
            });
            if disguised {
                hidden += 1;
            } else {
                names.push(serde_json::Value::from(name.replace('\\', "/")).to_string());
            }
        }
        let more = names.len().saturating_sub(NOTE_NAMES);
        names.truncate(NOTE_NAMES);
        let mut note = format!(
            "[note from Imperium: the user saved these files in the editor; read them again before \
             changing them: {}",
            names.join(", ")
        );
        if more > 0 {
            note.push_str(&format!(" and {more} more"));
        }
        if hidden > 0 {
            note.push_str(&format!(" ({hidden} with an unsafe name left out)"));
        }
        note.push(']');
        Some(note)
    }
}

#[derive(Debug, Clone, Copy)]
struct Seen {
    stamp: Stamp,
    /// Pages of one read disagreed.
    inconsistent: bool,
}

/// The record is what an agent has seen, not part of what a workspace is.
impl PartialEq for LastRead {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for LastRead {}

/// What one agent last saw of each file. Clones share the record; [`LastRead::fresh`] does not.
#[derive(Debug, Clone, Default)]
pub(crate) struct LastRead {
    seen: Arc<Mutex<HashMap<LockKey, Seen>>>,
    pub(crate) saves: UserSaves,
    /// Whether a stale write is refused, and whether a turn is told of the user's saves.
    check: bool,
    pub(crate) notes: bool,
}

impl LastRead {
    pub(crate) fn new(check: bool, notes: bool) -> Self {
        LastRead {
            check,
            notes,
            ..LastRead::default()
        }
    }

    /// A new agent's record: empty, over the same saves.
    pub(crate) fn fresh(&self) -> Self {
        LastRead {
            seen: Arc::default(),
            ..self.clone()
        }
    }

    /// A read that began at the file's start (`first`) or continued at a later page.
    pub(crate) fn read(&self, key: LockKey, stamp: Stamp, first: bool) {
        let mut seen = lock(&self.seen);
        let inconsistent = !first
            && seen
                .get(&key)
                .is_some_and(|old| old.inconsistent || old.stamp != stamp);
        seen.insert(
            key,
            Seen {
                stamp,
                inconsistent,
            },
        );
    }

    /// The agent wrote `stamp`.
    pub(crate) fn wrote(&self, key: LockKey, stamp: Stamp) {
        self.read(key, stamp, true);
    }

    /// Whether the file holds what the agent saw; `None` when it never saw it.
    pub(crate) fn matches(&self, key: &LockKey, now: Stamp) -> Option<bool> {
        lock(&self.seen)
            .get(key)
            .map(|seen| !seen.inconsistent && seen.stamp == now)
    }

    /// Why a write over `now` is refused, if it is.
    pub(crate) fn stale(&self, key: &LockKey, now: Stamp, path: &str) -> Option<String> {
        if !self.check || self.matches(key, now) != Some(false) {
            return None;
        }
        let by_user = lock(&self.saves.0).latest.get(key) == Some(&now);
        let who = if by_user {
            " (saved by the user in the editor)"
        } else {
            ""
        };
        Some(format!(
            "{path} changed since you read it{who}; read it again before writing it"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_names_twenty_files_once_and_hides_disguised_ones() {
        let saves = UserSaves::default();
        let root = std::env::temp_dir().join(format!("last-read-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(saves.take_note(&root), None);
        for n in 0..25 {
            let path = root.join(format!("f{n}"));
            std::fs::write(&path, "secret text").unwrap();
            saves.record(&path, b"secret text");
        }
        let evil = root.join("a\u{202e}b");
        std::fs::write(&evil, "x").unwrap();
        saves.record(&evil, b"x");
        let note = saves.take_note(&root).unwrap();
        assert!(
            note.contains("\"f0\"")
                && note.contains("and 5 more")
                && note.contains("1 with an unsafe")
        );
        assert!(!note.contains("secret text") && !note.contains('\u{202e}'));
        assert_eq!(saves.take_note(&root), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disagreeing_pages_and_a_touched_large_file_are_stale() {
        let dir = std::env::temp_dir().join(format!("last-read-p-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("f");
        std::fs::write(&file, "x").unwrap();
        let key = file_locks::key_for(&file).unwrap();
        let record = LastRead::new(true, false);
        record.read(key.clone(), stamp(b"one", None), true);
        record.read(key.clone(), stamp(b"two", None), false);
        assert!(record.stale(&key, stamp(b"two", None), "f").is_some());
        let big = vec![0; MAX_HASHED as usize + 1];
        record.read(key.clone(), stamp(&big, Some(SystemTime::UNIX_EPOCH)), true);
        assert!(
            record
                .stale(&key, stamp(&big, Some(SystemTime::UNIX_EPOCH)), "f")
                .is_none()
        );
        assert!(record.stale(&key, stamp(&big, None), "f").is_some());
        assert!(record.fresh().stale(&key, stamp(&big, None), "f").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
