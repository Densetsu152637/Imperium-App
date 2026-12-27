//! `<data>/pool/audit.jsonl`: one JSON line for each pairing, refusal, right taken away,
//! channel and change of worker mode. It names computers and rights, never a code or a key.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use imperium_protocol::methods::PoolRight;
use serde::Serialize;

const FILE: &str = "audit.jsonl";
/// Where the previous lines go once [`FILE`] is full.
const OLD_FILE: &str = "audit.old.jsonl";
const MAX_BYTES: u64 = 1024 * 1024;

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
