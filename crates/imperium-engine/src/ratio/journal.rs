//! A workflow run's journal: the run's tape streams to a file as it goes, and a stopped or
//! interrupted run is continued from it. An interrupted model generation or join is issued
//! again; any other call whose outcome is uncertain stays unknown, and fails its branch.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ::ratio::Value;
use ::ratio::frame::FrameCtx;
use ::ratio::host::{ChatRequest, ConvId, EffectKey, Host, ModelRequest, ModelResponse, Operation};
use ::ratio::tape::{
    RecordMode, RecordOptions, Resolution, Resolver, ResumeOptions, TapeError, TapeHost, TapeSink,
};

use crate::workflow_run::{RunJournal, WorkflowGuard};

/// Appends each line durably. It takes nothing once the run is stopped, so what the stop itself
/// cancelled is not replayed as the run's outcome.
struct FileSink {
    file: Mutex<File>,
    guard: Arc<WorkflowGuard>,
    /// Set for the continuation of a run that can read secrets: Ratio records a resumed tape
    /// with labelled values in clear, so nothing more of it is kept. Whether the marker that
    /// refuses a second resume is written.
    sealed: Option<AtomicBool>,
}

/// A redacted body with nothing in its place: Ratio refuses to resume a tape holding one.
const SEAL: &str = concat!(
    r#"{"blob":"r:"#,
    "0000000000000000000000000000000000000000000000000000000000000000",
    r#"","redacted":true}"#
);

impl TapeSink for FileSink {
    fn append(&self, line: &str) -> Result<(), TapeError> {
        if self.guard.halted() {
            return Err(TapeError("the workflow run was stopped".into()));
        }
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let line = match &self.sealed {
            Some(marked) if marked.swap(true, Ordering::Relaxed) => return Ok(()),
            Some(_) => SEAL,
            None => line,
        };
        file.write_all(format!("{line}\n").as_bytes())
            .and_then(|()| file.sync_data())
            .map_err(|error| {
                TapeError(format!(
                    "the run journal cannot be written: {}",
                    error.kind()
                ))
            })
    }
}

struct Interrupted;

impl Resolver for Interrupted {
    fn generate(
        &self,
        _frame: &FrameCtx,
        _key: &EffectKey,
        _req: &ModelRequest,
    ) -> Resolution<ModelResponse> {
        Resolution::Reissue
    }

    fn chat(
        &self,
        _frame: &FrameCtx,
        _key: &EffectKey,
        _conv: ConvId,
        _req: &ChatRequest,
    ) -> Resolution<ModelResponse> {
        Resolution::Reissue
    }

    fn operation(&self, _frame: &FrameCtx, _key: &EffectKey, op: &Operation) -> Resolution<Value> {
        // A join only waits. A spawn or a delegate might already have started an agent.
        if waits_only(&op.builtin) {
            Resolution::Reissue
        } else {
            Resolution::Unknown
        }
    }
}

fn waits_only(builtin: &str) -> bool {
    matches!(builtin, "agents.join" | "agents.join_as")
}

fn open(path: &Path, truncate: bool) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(truncate);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .and_then(|mut file| {
            std::io::Seek::seek(&mut file, std::io::SeekFrom::End(0))?;
            Ok(file)
        })
        .map_err(|error| format!("the run journal cannot be opened: {}", error.kind()))
}

/// The tape host of a journalled turn: a fresh recording, or the continuation of the journal.
pub(super) fn tape_host(
    inner: Arc<dyn Host>,
    key: [u8; 32],
    journal: &RunJournal,
    guard: Arc<WorkflowGuard>,
    reads_secrets: bool,
) -> Result<TapeHost, String> {
    let prefix = match journal.resume_after {
        Some(_) => Some(
            std::fs::read_to_string(&journal.tape)
                .map_err(|error| format!("the run journal cannot be read: {}", error.kind()))?,
        ),
        None => None,
    };
    let sink = Arc::new(FileSink {
        file: Mutex::new(open(&journal.tape, prefix.is_none())?),
        guard,
        sealed: (prefix.is_some() && reads_secrets).then(AtomicBool::default),
    });
    match (prefix, journal.resume_after) {
        (Some(prefix), Some(since_start)) => TapeHost::resume(
            inner,
            &prefix,
            ResumeOptions {
                redaction_key: key,
                mode: RecordMode::Default,
                since_start,
                limit: None,
                permute: None,
            },
            sink,
            Arc::new(Interrupted),
        )
        .map_err(|error| format!("the run cannot be resumed: {error}")),
        _ => {
            let options = RecordOptions::new(key)
                .map_err(|e| format!("the tape cannot be recorded: {}", e.0))?
                .headless(true);
            Ok(TapeHost::record_to(inner, options, sink))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_join_is_issued_again() {
        assert!(waits_only("agents.join"));
        assert!(waits_only("agents.join_as"));
        assert!(!waits_only("agents.spawn"));
        assert!(!waits_only("agents.delegate"));
    }

    #[test]
    fn a_stopped_run_adds_nothing_to_its_journal() {
        let dir = std::env::temp_dir().join(format!("journal-sink-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tape.jsonl");
        let guard = Arc::new(WorkflowGuard::new(
            "std:x".into(),
            false,
            1,
            1,
            1,
            std::time::Duration::from_secs(1),
            Box::new(|_| {}),
        ));
        let sink = FileSink {
            file: Mutex::new(open(&path, true).unwrap()),
            guard: Arc::clone(&guard),
            sealed: None,
        };
        sink.append("first").unwrap();
        guard.halt();
        assert!(sink.append("second").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A resumed run that can read secrets records in clear, so its continuation is not kept.
    #[test]
    fn a_sealed_journal_keeps_only_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tape.jsonl");
        let sink = FileSink {
            file: Mutex::new(open(&path, true).unwrap()),
            guard: Arc::new(WorkflowGuard::new(
                "std:x".into(),
                false,
                1,
                1,
                1,
                std::time::Duration::from_secs(1),
                Box::new(|_| {}),
            )),
            sealed: Some(AtomicBool::default()),
        };
        sink.append("canary-secret").unwrap();
        sink.append("canary-secret").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{SEAL}\n"));
    }
}
