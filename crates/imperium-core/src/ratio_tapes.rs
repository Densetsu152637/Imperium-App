//! The tapes of a session's harness turns (RatioHost stage 5): each turn of a remembered session's
//! root harness is recorded, and its tape kept in a file beside the session's journal
//! (`<id>.agents/ratio-tape.root.<turn>.jsonl`), so that `harnesses.replay` can run the turn again.
//!
//! The first line of a file is its header: the package that ran, what the turn was run with and the
//! digest of the tape after it. A value that is labelled secret is on the tape by its digest only.
//! The files go with the session.

use std::path::{Path, PathBuf};

use imperium_engine::ratio::{HarnessTurn, HarnessWatch, TurnSetup, lang};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

const FORMAT: &str = "imperium-ratio-turn";

/// How many of a session's newest turns keep their tape.
const KEPT: usize = 20;

/// The longest tape kept: a longer turn has none.
const MAX_TAPE_BYTES: usize = 16 * 1024 * 1024;

/// The first line of a turn's file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct TapeHeader {
    format: String,
    sha256: String,
    /// What resolves to the package: its qualified name, or its file's path.
    pub spec: String,
    pub hash: String,
    pub closure_hash: String,
    ratio: String,
    ir: u32,
    tape: u32,
    pub setup: TurnSetup,
}

impl TapeHeader {
    /// Refuses a tape another version of the Ratio library recorded.
    fn check_versions(&self) -> Result<(), String> {
        let recorded = (self.ratio.as_str(), self.ir, self.tape);
        let running = (lang::VERSION, lang::IR_VERSION, lang::TAPE_VERSION);
        if recorded == running {
            return Ok(());
        }
        let shown = |(ratio, ir, tape): (&str, u32, u32)| format!("{ratio} (IR {ir}, tape {tape})");
        Err(format!(
            "the turn was recorded by Ratio {} and this Imperium runs Ratio {}, which cannot \
             replay it",
            shown(recorded),
            shown(running)
        ))
    }
}

fn digest(tape: &str) -> String {
    lang::tape::hex(&Sha256::digest(tape.as_bytes()))
}

/// The folder of a session's tapes and the number each has.
#[derive(Debug, Clone)]
pub(crate) struct Tapes {
    dir: PathBuf,
}

/// The file a session's running harness turn keeps its tape in (`ratio.resume`).
pub(crate) fn resume_file(journal: &Path) -> PathBuf {
    imperium_engine::agents_dir(journal).join("ratio-resume.root.jsonl")
}

impl Tapes {
    /// The tapes of the session whose journal file is `journal`.
    pub(crate) fn of(journal: &Path) -> Tapes {
        Tapes {
            dir: imperium_engine::agents_dir(journal),
        }
    }

    fn file(&self, turn: u32) -> PathBuf {
        self.dir.join(format!("ratio-tape.root.{turn}.jsonl"))
    }

    /// The turns that have a tape, in order.
    pub(crate) fn turns(&self) -> Vec<u32> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut turns: Vec<u32> = entries
            .flatten()
            .filter_map(|entry| {
                entry
                    .file_name()
                    .to_str()?
                    .strip_prefix("ratio-tape.root.")?
                    .strip_suffix(".jsonl")?
                    .parse()
                    .ok()
            })
            .collect();
        turns.sort_unstable();
        turns
    }

    /// Keeps `text` as the next turn's file, and the newest [`KEPT`] files only.
    fn keep(&self, text: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        std::fs::create_dir_all(&self.dir)?;
        let turns = self.turns();
        let next = turns.last().map_or(1, |last| last.saturating_add(1));
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.file(next))?;
        file.write_all(text.as_bytes())?;
        for old in turns.iter().rev().skip(KEPT - 1) {
            std::fs::remove_file(self.file(*old))?;
        }
        Ok(())
    }

    /// The header and the tape of `turn`.
    ///
    /// # Errors
    ///
    /// A turn without a tape (naming the ones there are), a file that changed since it was
    /// written, or a recording of another version.
    pub(crate) fn read(&self, turn: u32) -> Result<(TapeHeader, String), String> {
        let turns = self.turns();
        if !turns.contains(&turn) {
            let kept: Vec<String> = turns.iter().map(ToString::to_string).collect();
            return Err(if kept.is_empty() {
                "the session has no recorded harness turn".to_owned()
            } else {
                format!(
                    "the session has no recorded harness turn {turn}; it has {}",
                    kept.join(", ")
                )
            });
        }
        let text = std::fs::read_to_string(self.file(turn))
            .map_err(|error| format!("the tape of turn {turn} could not be read: {error}"))?;
        let unreadable = || format!("the tape of turn {turn} does not read");
        let (header, tape) = text.split_once('\n').ok_or_else(unreadable)?;
        let header: TapeHeader = serde_json::from_str(header).map_err(|_| unreadable())?;
        if header.format != FORMAT || header.sha256 != digest(tape) {
            return Err(format!(
                "the tape of turn {turn} was refused: its contents changed since it was recorded"
            ));
        }
        header.check_versions()?;
        Ok((header, tape.to_owned()))
    }
}

/// Keeps the tape of each turn of a session's root harness.
#[derive(Debug)]
pub(crate) struct TapeKeeper {
    pub tapes: Tapes,
    pub spec: String,
    pub hash: String,
    pub closure_hash: String,
    /// Where a running turn keeps its tape for a resume; `None` with `ratio.resume` off.
    pub resume: Option<PathBuf>,
}

impl HarnessWatch for TapeKeeper {
    fn resume_tape(&self) -> Option<PathBuf> {
        self.resume.clone()
    }

    fn turn(&self, turn: &HarnessTurn) {
        let (Some(tape), Some(setup)) = (&turn.tape, &turn.setup) else {
            return;
        };
        if tape.len() > MAX_TAPE_BYTES {
            tracing::warn!(
                bytes = tape.len(),
                "a harness turn's tape is too long to keep"
            );
            return;
        }
        let header = TapeHeader {
            format: FORMAT.to_owned(),
            sha256: digest(tape),
            spec: self.spec.clone(),
            hash: self.hash.clone(),
            closure_hash: self.closure_hash.clone(),
            ratio: lang::VERSION.to_owned(),
            ir: lang::IR_VERSION,
            tape: lang::TAPE_VERSION,
            setup: setup.clone(),
        };
        // The turn is over whatever happens to its tape: a failure costs only its replay.
        let kept = serde_json::to_string(&header)
            .map_err(std::io::Error::from)
            .and_then(|header| self.tapes.keep(&format!("{header}\n{tape}")));
        if let Err(error) = kept {
            tracing::warn!(%error, "a harness turn's tape was not kept");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_engine::ratio::{Reply, RunRecord};

    fn setup(message: &str) -> TurnSetup {
        TurnSetup {
            message: message.to_owned(),
            index: 0,
            may_replace: true,
            mode: "default".into(),
            tools: Some(vec!["read_file".into()]),
            changes: true,
            attended: true,
            cost_cap: None,
            token_cap: None,
            models: Vec::new(),
            steps: 1000,
            heap: 1 << 20,
            call_depth: 64,
        }
    }

    fn keeper(journal: &Path) -> TapeKeeper {
        TapeKeeper {
            resume: None,
            tapes: Tapes::of(journal),
            spec: "user:probe".into(),
            hash: "aa".into(),
            closure_hash: "bb".into(),
        }
    }

    fn turn(message: &str, tape: Option<&str>) -> HarnessTurn {
        HarnessTurn {
            reply: Ok(Reply {
                text: "done".into(),
                status: "done".into(),
                labels: lang::Labels::NONE,
            }),
            notices: Vec::new(),
            record: RunRecord::default(),
            tape: tape.map(str::to_owned),
            tape_report: None,
            setup: Some(setup(message)),
            labels: lang::Labels::NONE,
        }
    }

    #[test]
    fn each_recorded_turn_is_read_back_by_its_number() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = keeper(&dir.path().join("s1.jsonl"));
        assert!(keeper.tapes.read(1).unwrap_err().contains("no recorded"));
        keeper.turn(&turn("one", Some("{\"tape\":10}\n")));
        keeper.turn(&turn("not recorded", None));
        keeper.turn(&turn("two", Some("{\"tape\":10}\n{\"end\":\"x\"}\n")));
        assert_eq!(keeper.tapes.turns(), vec![1, 2]);
        let (header, tape) = keeper.tapes.read(2).unwrap();
        assert_eq!(header.setup, setup("two"));
        assert_eq!(header.spec, "user:probe");
        assert_eq!(tape, "{\"tape\":10}\n{\"end\":\"x\"}\n");
        let missing = keeper.tapes.read(3).unwrap_err();
        assert!(missing.contains("it has 1, 2"), "{missing}");
    }

    #[test]
    fn a_tape_that_changed_or_is_another_versions_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = keeper(&dir.path().join("s1.jsonl"));
        keeper.turn(&turn("one", Some("{\"tape\":10}\n")));
        let file = keeper.tapes.file(1);
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("{\"tape\":10}", "{\"tape\":11}")).unwrap();
        assert!(keeper.tapes.read(1).unwrap_err().contains("changed since"));
        let version = format!("\"ratio\":\"{}\"", lang::VERSION);
        std::fs::write(&file, text.replace(&version, "\"ratio\":\"0.0.1\"")).unwrap();
        let refused = keeper.tapes.read(1).unwrap_err();
        assert!(refused.contains("0.0.1"), "{refused}");
        assert!(refused.contains(lang::VERSION), "{refused}");
        // A tape kept by Imperium 0.2.546, whose other format versions are the running ones.
        std::fs::write(&file, text.replace(&version, "\"ratio\":\"0.8.0\"")).unwrap();
        let refused = keeper.tapes.read(1).unwrap_err();
        assert!(refused.contains("recorded by Ratio 0.8.0"), "{refused}");
    }

    #[test]
    fn only_the_newest_tapes_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let keeper = keeper(&dir.path().join("s1.jsonl"));
        for _ in 0..KEPT + 3 {
            keeper.turn(&turn("again", Some("{\"tape\":10}\n")));
        }
        let turns = keeper.tapes.turns();
        assert_eq!(turns.len(), KEPT);
        assert_eq!(turns.first(), Some(&4), "a turn keeps its number");
    }
}
