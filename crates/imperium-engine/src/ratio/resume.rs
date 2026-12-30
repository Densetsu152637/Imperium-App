//! Resuming a turn a daemon restart cut off (`ratio.resume`, RH-16).
//!
//! While such a turn runs, its Ratio tape is appended to one file in the session's data folder:
//! a header line, then one line per tape line, each behind a digest chained over the session's
//! tape key, so a torn or changed file is refused. The file goes when the turn ends. A resume
//! claims the file first (by renaming it), so a turn is resumed at most once. Tool calls,
//! engine operations and approvals that were open at the cut are answered as interrupted; only
//! model calls are issued again, and everything live runs under the session's current rules.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ::ratio::Value;
use ::ratio::frame::FrameCtx;
use ::ratio::host::{
    ChatRequest, ConvId, DeniedBy, EffectKey, HostError, Labelled, ModelRequest, ModelResponse,
    Operation, ToolInvocation, ToolOutcome, ToolResult,
};
use ::ratio::tape::{Resolution, Resolver, TapeError, TapeSink, hex};
use imperium_api::time::unix_ms as now_ms;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::RatioHost;

/// The longest file a turn may grow to; a longer turn cannot be resumed.
const MAX_BYTES: usize = 16 * 1024 * 1024;

const FORMAT: &str = "imperium-ratio-resume";

/// What an interrupted call is answered with.
const INTERRUPTED: &str =
    "interrupted by a daemon restart: it was not run again, and it may or may not have finished";

/// The error an interrupted call or approval is answered with.
pub(super) fn interrupted() -> HostError {
    HostError::Denied {
        by: DeniedBy::Floor,
        message: INTERRUPTED.to_owned(),
    }
}

/// [`Interrupted`] for a run that goes on somewhere else ([`super::run_entry_resumed`]): a
/// dispatch open at the cut does not end the run. Each of its calls is answered as failed, in the
/// conversation too, so the model reads it and goes on; none is run.
pub(super) struct Onward(pub(super) Arc<RatioHost>);

impl Onward {
    fn answer(&self, frame: &FrameCtx, call: &ToolInvocation) -> Result<ToolOutcome, HostError> {
        let conv = call
            .arg("conv")
            .and_then(Value::as_int)
            .ok_or_else(interrupted)?;
        let owner = self.0.owner_of(frame, conv);
        let answered = call.answered()?;
        let results = call
            .tool_calls()?
            .iter()
            .map(|asked| {
                // A call routed to a Ratio tool came with its result.
                let result = answered
                    .iter()
                    .find(|done| done.call_id == asked.id)
                    .cloned()
                    .unwrap_or_else(|| {
                        ToolResult::failed(asked, Labelled::plain(INTERRUPTED.to_owned()))
                    });
                self.0.convs.answer_call(
                    &owner,
                    conv,
                    &result.call_id,
                    result.text.value.clone(),
                    result.text.labels,
                )?;
                Ok(result)
            })
            .collect::<Result<Vec<_>, HostError>>()?;
        self.0.note_labelled(conv);
        match (&*call.builtin, results.first()) {
            ("tools.dispatch", Some(result)) => Ok(ToolOutcome::result(result)),
            _ => Ok(ToolOutcome::results(&results)),
        }
    }
}

impl Resolver for Onward {
    fn tool(
        &self,
        frame: &FrameCtx,
        key: &EffectKey,
        call: &ToolInvocation,
    ) -> Resolution<ToolOutcome> {
        if matches!(&*call.builtin, "tools.dispatch" | "tools.dispatch_all") {
            return Resolution::Answer(self.answer(frame, call));
        }
        Interrupted.tool(frame, key, call)
    }

    fn generate(
        &self,
        frame: &FrameCtx,
        key: &EffectKey,
        req: &ModelRequest,
    ) -> Resolution<ModelResponse> {
        Interrupted.generate(frame, key, req)
    }

    fn chat(
        &self,
        frame: &FrameCtx,
        key: &EffectKey,
        conv: ConvId,
        req: &ChatRequest,
    ) -> Resolution<ModelResponse> {
        Interrupted.chat(frame, key, conv, req)
    }

    fn operation(&self, frame: &FrameCtx, key: &EffectKey, op: &Operation) -> Resolution<Value> {
        Interrupted.operation(frame, key, op)
    }
}

/// What a turn was run with, checked before it is resumed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Header {
    format: String,
    ratio: String,
    ir: u32,
    tape: u32,
    pub hash: String,
    pub closure_hash: String,
    /// The turn's message and index, and the digest of the conversation before it.
    pub message: String,
    pub index: i64,
    pub history: String,
    pub started_ms: u64,
}

/// The digest of the conversation a turn starts from.
pub(crate) fn history_digest<'a>(texts: impl Iterator<Item = &'a str>) -> String {
    let mut digest = Sha256::new();
    for text in texts {
        digest.update((text.len() as u64).to_le_bytes());
        digest.update(text.as_bytes());
    }
    hex(&digest.finalize())
}

impl Header {
    pub(crate) fn new(
        (hash, closure_hash): (&str, &str),
        message: &str,
        index: i64,
        history: String,
    ) -> Header {
        Header {
            format: FORMAT.to_owned(),
            ratio: ::ratio::VERSION.to_owned(),
            ir: ::ratio::IR_VERSION,
            tape: ::ratio::TAPE_VERSION,
            hash: hash.to_owned(),
            closure_hash: closure_hash.to_owned(),
            message: message.to_owned(),
            index,
            history,
            started_ms: now_ms(),
        }
    }

    /// Refuses a turn another Ratio, another harness or another conversation recorded.
    ///
    /// # Errors
    ///
    /// The reason the turn cannot be resumed.
    pub(crate) fn check(&self, package: (&str, &str), history: &str) -> Result<(), &'static str> {
        if (self.ratio.as_str(), self.ir, self.tape)
            != (::ratio::VERSION, ::ratio::IR_VERSION, ::ratio::TAPE_VERSION)
        {
            return Err("it was recorded by another version of Ratio");
        }
        if (self.hash.as_str(), self.closure_hash.as_str()) != package {
            return Err("its harness has changed");
        }
        if self.history != history {
            return Err("its conversation has changed");
        }
        Ok(())
    }

    /// Time since the turn started, the daemon's downtime included.
    pub(crate) fn since_start(&self) -> Duration {
        Duration::from_millis(now_ms().saturating_sub(self.started_ms))
    }
}

fn chain(key: &[u8; 32], previous: &str, line: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(key);
    digest.update(previous.as_bytes());
    digest.update(line.as_bytes());
    hex(&digest.finalize())
}

#[derive(Debug)]
struct Appending {
    /// `None` once a write failed or the file grew too large.
    file: Option<std::fs::File>,
    previous: String,
    bytes: usize,
}

/// The file a running turn's tape is appended to.
#[derive(Debug)]
pub(crate) struct ResumeFile {
    path: PathBuf,
    key: [u8; 32],
    appending: Mutex<Appending>,
}

impl ResumeFile {
    /// A new file at `path` for the turn `header` describes, replacing an older turn's.
    pub(crate) fn create(
        path: &Path,
        key: [u8; 32],
        header: &Header,
    ) -> std::io::Result<Arc<ResumeFile>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        remove_if_there(path)?;
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let made = Arc::new(ResumeFile {
            path: path.to_owned(),
            key,
            appending: Mutex::new(Appending {
                file: Some(options.open(path)?),
                previous: String::new(),
                bytes: 0,
            }),
        });
        let header = serde_json::to_string(header)?;
        made.write(&header)
            .map_err(|e| std::io::Error::other(e.0))?;
        Ok(made)
    }

    fn write(&self, line: &str) -> Result<(), TapeError> {
        let mut appending = self
            .appending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let digest = chain(&self.key, &appending.previous, line);
        let row = format!("{digest} {line}\n");
        let fits = appending.bytes.saturating_add(row.len()) <= MAX_BYTES;
        let written = fits
            && appending
                .file
                .as_mut()
                .is_some_and(|file| file.write_all(row.as_bytes()).is_ok());
        if !written {
            appending.file = None;
            return Err(TapeError("the turn's tape could not be kept".to_owned()));
        }
        appending.bytes += row.len();
        appending.previous = digest;
        Ok(())
    }

    /// Removes the file at the turn's end; whether every line had been kept.
    pub(crate) fn finish(&self) -> bool {
        let kept = {
            let mut appending = self
                .appending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            appending.file.take().is_some()
        };
        if let Err(error) = remove_if_there(&self.path) {
            tracing::warn!(%error, "a finished turn's resume tape was not removed");
        }
        kept
    }
}

impl TapeSink for ResumeFile {
    fn append(&self, line: &str) -> Result<(), TapeError> {
        self.write(line)
    }
}

/// The sink of a resumed turn's continuation: a turn is resumed once, so nothing is kept.
pub(super) struct Discard;

impl TapeSink for Discard {
    fn append(&self, _line: &str) -> Result<(), TapeError> {
        Ok(())
    }
}

/// An interrupted turn, claimed for its one resume.
#[derive(Debug, Clone)]
pub(crate) struct Claimed {
    pub header: Header,
    pub tape: String,
    path: PathBuf,
}

impl Claimed {
    /// Removes the claim once the resumed turn has ended.
    pub(crate) fn done(&self) {
        if let Err(error) = remove_if_there(&self.path) {
            tracing::warn!(%error, "a resumed turn's tape was not removed");
        }
    }
}

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The header and tape of a file's text.
fn read(key: &[u8; 32], text: &str) -> Option<(Header, String)> {
    // A line without its end was torn by the restart.
    let rows = text.strip_suffix('\n')?;
    let mut previous = String::new();
    let mut header = None;
    let mut tape = String::new();
    for row in rows.split('\n') {
        let (digest, line) = row.split_once(' ')?;
        if chain(key, &previous, line) != digest {
            return None;
        }
        digest.clone_into(&mut previous);
        if header.is_none() {
            header = Some(serde_json::from_str::<Header>(line).ok()?);
        } else {
            tape.push_str(line);
            tape.push('\n');
        }
    }
    header
        .filter(|h| h.format == FORMAT)
        .map(|header| (header, tape))
}

/// Claims the interrupted turn whose file is `path`, so that it is resumed at most once.
///
/// `Ok(None)` when no turn was interrupted.
///
/// # Errors
///
/// Why the interrupted turn is not resumed; its files are removed.
pub(crate) fn claim(path: &Path, key: &[u8; 32]) -> Result<Option<Claimed>, &'static str> {
    let claimed = path.with_extension("claimed");
    if claimed.exists() {
        // The daemon stopped again while the turn was being resumed.
        let removed = remove_if_there(&claimed).and_then(|()| remove_if_there(path));
        if removed.is_err() {
            tracing::warn!("a resumed turn's tape was not removed");
        }
        return Err("the daemon stopped again while it was being resumed");
    }
    if !path.exists() {
        return Ok(None);
    }
    if std::fs::rename(path, &claimed).is_err() {
        return Err("its tape could not be claimed");
    }
    let read = std::fs::read_to_string(&claimed)
        .ok()
        .filter(|text| text.len() <= MAX_BYTES)
        .and_then(|text| read(key, &text));
    let Some((header, tape)) = read else {
        if remove_if_there(&claimed).is_err() {
            tracing::warn!("a refused resume tape was not removed");
        }
        return Err("its tape is torn or was changed");
    };
    Ok(Some(Claimed {
        header,
        tape,
        path: claimed,
    }))
}

/// Answers the calls that were open at the cut: model calls are issued again, every other call
/// is answered as interrupted. An approval recorded before the cut is asked again (the default).
pub(super) struct Interrupted;

impl Resolver for Interrupted {
    fn tool(&self, _: &FrameCtx, _: &EffectKey, _: &ToolInvocation) -> Resolution<ToolOutcome> {
        Resolution::Answer(Err(interrupted()))
    }

    fn generate(&self, _: &FrameCtx, _: &EffectKey, _: &ModelRequest) -> Resolution<ModelResponse> {
        Resolution::Reissue
    }

    fn chat(
        &self,
        _: &FrameCtx,
        _: &EffectKey,
        _: ConvId,
        _: &ChatRequest,
    ) -> Resolution<ModelResponse> {
        Resolution::Reissue
    }

    fn operation(&self, _: &FrameCtx, _: &EffectKey, _: &Operation) -> Resolution<Value> {
        Resolution::Answer(Err(interrupted()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    fn written(path: &Path) {
        let header = Header::new(("h", "c"), "hello", 0, history_digest([].into_iter()));
        let file = ResumeFile::create(path, KEY, &header).unwrap();
        file.append("{\"a\":1}").unwrap();
    }

    #[test]
    fn a_turn_is_claimed_once_and_a_second_crash_refuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        assert!(claim(&path, &KEY).unwrap().is_none());
        written(&path);
        let claimed = claim(&path, &KEY).unwrap().unwrap();
        assert_eq!(claimed.tape, "{\"a\":1}\n");
        assert_eq!(claimed.header.message, "hello");
        // Not done: the daemon stopped again.
        assert!(claim(&path, &KEY).is_err());
        assert!(claim(&path, &KEY).unwrap().is_none());
    }

    #[test]
    fn a_torn_or_changed_tape_and_another_key_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let cases: [fn(String) -> String; 2] = [
            |text| text[..text.len() - 1].to_owned(),
            |text| text.replace("{\"a\":1}", "{\"a\":2}"),
        ];
        for change in cases {
            written(&path);
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, change(text)).unwrap();
            assert!(claim(&path, &KEY).is_err());
            assert!(claim(&path, &KEY).unwrap().is_none());
        }
        written(&path);
        assert!(claim(&path, &[8; 32]).is_err());
    }

    #[test]
    fn the_file_goes_with_the_turn_and_another_harness_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let history = history_digest(["a"].into_iter());
        let header = Header::new(("h", "c"), "hello", 0, history.clone());
        assert!(header.check(("h", "c"), &history).is_ok());
        assert!(header.check(("other", "c"), &history).is_err());
        assert!(header.check(("h", "c"), "other").is_err());
        let file = ResumeFile::create(&path, KEY, &header).unwrap();
        assert!(file.finish());
        assert!(!path.exists());
    }
}
