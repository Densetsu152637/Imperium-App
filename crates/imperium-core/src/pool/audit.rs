//! `<data>/pool/audit.jsonl`: one JSON line for each pairing, refusal, right taken away,
//! channel and change of worker mode. It names computers and rights, never a code or a key.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use imperium_protocol::methods::{PoolAuditEntry, PoolRight};
use serde::{Deserialize, Serialize};

const FILE: &str = "audit.jsonl";
/// Where the previous lines go once [`FILE`] is full.
const OLD_FILE: &str = "audit.old.jsonl";
const MAX_BYTES: u64 = 1024 * 1024;
/// How many entries one `pool.audit` call gives when none is asked for, and at most.
const PAGE: usize = 100;
const MAX_PAGE: usize = 500;

/// What happened, as the line names it.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Event {
    CodeMade,
    PairingRefused,
    /// A computer that is not paired to send work here tried to connect.
    ConnectionRefused,
    Paired,
    Revoked,
    RevokedByPeer,
    ChannelOpened,
    ChannelClosed,
    /// A task brought secrets; the line's note has their names only.
    SecretsReceived,
    WorkerOn,
    WorkerOff,
}

/// The other computer, and the right the event is about.
#[derive(Debug, Clone, Copy, Serialize)]
pub(super) struct About<'a> {
    pub(super) peer: &'a str,
    pub(super) name: &'a str,
    pub(super) right: PoolRight,
}

#[derive(Serialize)]
struct Line<'a> {
    at: String,
    event: Event,
    #[serde(flatten)]
    about: Option<About<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'a str>,
}

pub(super) struct Audit {
    dir: PathBuf,
    writing: Mutex<()>,
}

impl Audit {
    pub(super) fn new(dir: PathBuf) -> Self {
        Audit {
            dir,
            writing: Mutex::new(()),
        }
    }

    /// Appends a line. A failure is logged and does not undo what the line is about.
    pub(super) fn record(&self, event: Event, about: Option<About<'_>>, note: Option<&str>) {
        let line = Line {
            at: chrono::Local::now().to_rfc3339(),
            event,
            about,
            note,
        };
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(error) = append(&self.dir, &line) {
            tracing::warn!(%error, ?event, "could not write the pool's audit log");
        }
    }
}

/// A line as read back. Anything else in it is not passed on.
#[derive(Deserialize)]
struct Stored {
    at: String,
    event: String,
    peer: Option<String>,
    name: Option<String>,
    right: Option<String>,
    note: Option<String>,
}

impl super::Pool {
    /// `pool.audit`: the entries older than `before`, newest first.
    pub(crate) fn audit_entries(
        &self,
        before: Option<u64>,
        limit: Option<u32>,
    ) -> std::io::Result<Vec<PoolAuditEntry>> {
        self.audit.entries(before, limit)
    }
}

impl Audit {
    fn entries(
        &self,
        before: Option<u64>,
        limit: Option<u32>,
    ) -> std::io::Result<Vec<PoolAuditEntry>> {
        let limit = limit.map_or(PAGE, |limit| (limit as usize).min(MAX_PAGE));
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut entries = Vec::new();
        // An entry's id is its time in microseconds, made to rise along the file, so it stays
        // the same when the file is rotated.
        let mut last = 0;
        for file in [OLD_FILE, FILE] {
            let text = match std::fs::read(self.dir.join(file)) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            // A line cut off by a crash is left out.
            for line in text
                .lines()
                .filter_map(|line| serde_json::from_str::<Stored>(line).ok())
            {
                let micros = chrono::DateTime::parse_from_rfc3339(&line.at)
                    .map_or(0, |at| u64::try_from(at.timestamp_micros()).unwrap_or(0));
                last = micros.max(last + 1);
                let detail: Vec<String> = [line.right, line.note].into_iter().flatten().collect();
                entries.push(PoolAuditEntry {
                    id: last,
                    at: line.at,
                    peer: line.name.or(line.peer).unwrap_or_default(),
                    action: line.event,
                    detail: detail.join(": "),
                });
            }
        }
        entries.retain(|entry| before.is_none_or(|before| entry.id < before));
        entries.reverse();
        entries.truncate(limit);
        Ok(entries)
    }
}

fn append(dir: &Path, line: &Line<'_>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(FILE);
    if std::fs::metadata(&file).is_ok_and(|meta| meta.len() >= MAX_BYTES) {
        std::fs::rename(&file, dir.join(OLD_FILE))?;
    }
    let mut text = serde_json::to_vec(line).map_err(std::io::Error::other)?;
    text.push(b'\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)?
        .write_all(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_newest_first_paged_and_hold_only_the_known_fields() {
        let dir = tempfile::tempdir().unwrap();
        let audit = Audit::new(dir.path().to_path_buf());
        assert!(audit.entries(None, None).unwrap().is_empty());
        let about = About {
            peer: "fp-desk",
            name: "Desk",
            right: PoolRight::Serves,
        };
        audit.record(Event::Paired, Some(about), None);
        audit.record(Event::SecretsReceived, None, Some("TOKEN_NAME"));
        std::fs::OpenOptions::new()
            .append(true)
            .open(dir.path().join(FILE))
            .unwrap()
            .write_all(b"{\"at\":\"cut")
            .unwrap();

        let first = audit.entries(None, Some(1)).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].action, "secrets_received");
        assert_eq!(first[0].detail, "TOKEN_NAME");
        let rest = audit.entries(Some(first[0].id), None).unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(
            (rest[0].peer.as_str(), rest[0].action.as_str()),
            ("Desk", "paired")
        );
        assert!(rest[0].id < first[0].id);
    }
}
