//! A workflow run's journal: the run's tape streams to a file as it goes, and a stopped or
//! interrupted run is continued from it. An interrupted model generation or join is issued
//! again; any other call whose outcome is uncertain stays unknown, and fails its branch.

use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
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
}

impl TapeSink for FileSink {
    fn append(&self, line: &str) -> Result<(), TapeError> {
        if self.guard.halted() {
            return Err(TapeError("the workflow run was stopped".into()));
        }
        let line = without_images(line);
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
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

/// How a tape's line starts the one image it stores, a `tools.browser_screenshot` answer:
/// `["img",mime,width,height,base64]`. No string on a tape holds it, its quotes being escaped.
const IMAGE_ENTRY: &str = r#"["img","image/"#;

/// `tape` with the bytes of every stored picture left out. A picture of a page is kept in no
/// journal or turn tape, so replaying or continuing past one stops with [`IMAGE_NOT_STORED`].
pub(super) fn without_images(tape: &str) -> Cow<'_, str> {
    if !tape.contains(IMAGE_ENTRY) {
        return Cow::Borrowed(tape);
    }
    let mut out = String::new();
    let mut rest = tape;
    while let Some(at) = rest.find(IMAGE_ENTRY) {
        // Past `["img","image/png",1,1,"`: the fourth quote-comma opens the base64.
        let Some((start, len)) = bytes_of(&rest[at..]) else {
            break;
        };
        out.push_str(&rest[..at + start]);
        rest = &rest[at + start + len..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Where the base64 of the image entry `entry` starts, and its length.
fn bytes_of(entry: &str) -> Option<(usize, usize)> {
    let mut start = 0;
    for _ in 0..4 {
        start += entry[start..].find(',')? + 1;
    }
    start += 1;
    let len = entry.get(start..)?.find('"')?;
    Some((start, len))
}

/// Whether `tape` names a picture whose bytes were left out.
pub(super) fn lacks_images(tape: &str) -> bool {
    tape.match_indices(IMAGE_ENTRY)
        .any(|(at, _)| bytes_of(&tape[at..]).is_some_and(|(_, len)| len == 0))
}

/// Why a tape that lacks a picture cannot be used.
pub(super) const IMAGE_NOT_STORED: &str = "image not stored: the tape does not keep the picture \
    `tools.browser_screenshot` took";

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

/// Why a tape of a session with secrecy labels is not continued.
pub(super) const UNRESUMABLE_SECRETS: &str =
    "with `ratio.secrets` on a tape keeps no labelled value, so it cannot be continued";

/// The tape host of a journalled turn: a fresh recording, or the continuation of the journal.
/// With `reads_secrets` the recording names labelled values only by a keyed digest, which Ratio
/// cannot resume; without it nothing can be labelled, and the run stays resumable.
pub(super) fn tape_host(
    inner: Arc<dyn Host>,
    key: [u8; 32],
    journal: &RunJournal,
    guard: Arc<WorkflowGuard>,
    reads_secrets: bool,
) -> Result<TapeHost, String> {
    if reads_secrets && journal.resume_after.is_some() {
        return Err(format!("the run cannot be resumed: {UNRESUMABLE_SECRETS}"));
    }
    let prefix = match journal.resume_after {
        Some(_) => Some(
            std::fs::read_to_string(&journal.tape)
                .map_err(|error| format!("the run journal cannot be read: {}", error.kind()))?,
        ),
        None => None,
    };
    if prefix.as_deref().is_some_and(lacks_images) {
        return Err(format!("the run cannot be resumed: {IMAGE_NOT_STORED}"));
    }
    let sink = Arc::new(FileSink {
        file: Mutex::new(open(&journal.tape, prefix.is_none())?),
        guard,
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
                .headless(reads_secrets);
            Ok(TapeHost::record_to(inner, options, sink))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pictures_bytes_are_left_out_of_a_tape() {
        let line = r#"{"r":["L",1,["img","image/jpeg",2,3,"/9j/AAAA"]],"s":["s","[\\"img\\",\\"image/x"]}"#;
        let tape = format!("{line}\n{line}\n");
        let kept = without_images(&tape);
        assert!(!kept.contains("/9j/"), "{kept}");
        assert_eq!(kept, tape.replace("/9j/AAAA", ""));
        assert!(lacks_images(&kept));
        assert!(!lacks_images(&tape));
        assert!(matches!(without_images("{}"), Cow::Borrowed(_)));
    }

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
        };
        sink.append("first").unwrap();
        guard.halt();
        assert!(sink.append("second").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
