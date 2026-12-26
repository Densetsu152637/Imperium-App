//! The files the daemon keeps about its caps: whole or not at all, and one writer at a time.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::Entry;

pub(super) fn read_json<T: for<'de> Deserialize<'de>>(path: &std::path::Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Makes each write's temporary file its own.
static WRITES: AtomicU64 = AtomicU64::new(0);
/// Serialises every read-modify-write of the journal.
pub(super) static JOURNAL: Mutex<()> = Mutex::new(());

/// Writes `value` through a temporary file of its own, flushed to disk before it replaces
/// `path`, so a reader (or a crash) never sees half a file and two writers never share one.
pub(super) fn write_json<T: Serialize>(path: &std::path::Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(format!(
        "json.{}.{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let bytes = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

pub(super) fn write_or_log<T: Serialize>(path: &std::path::Path, value: &T) {
    if let Err(error) = write_json(path, value) {
        tracing::warn!(path = %path.display(), %error, "could not write a limits file");
    }
}

/// The journal's entries. A file that is not there is an empty journal; one that cannot be read
/// or parsed is kept as `.bak` and not overwritten blind (`None`: the caller writes nothing).
pub(super) fn read_journal(path: &std::path::Path) -> Option<Vec<Entry>> {
    match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "the limits journal could not be read; not written");
            None
        }
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(entries) => Some(entries),
            Err(error) => {
                let backup = path.with_extension("json.bak");
                match std::fs::copy(path, &backup) {
                    Ok(_) => {
                        tracing::warn!(path = %path.display(), %error, backup = %backup.display(), "the limits journal is unreadable; kept as a backup and started again");
                        Some(Vec::new())
                    }
                    Err(copy) => {
                        tracing::warn!(path = %path.display(), %error, %copy, "the limits journal is unreadable and could not be backed up; not written");
                        None
                    }
                }
            }
        },
    }
}
