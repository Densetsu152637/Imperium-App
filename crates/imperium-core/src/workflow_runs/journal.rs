//! A run's journal on disk, `<data>/workflow-runs/<id>/`: `run.json` (what the run started
//! with and what it used) and `tape.jsonl` (the engine's). The folder is protected from agents.

use std::path::{Path, PathBuf};

use imperium_api::PermissionMode;
use imperium_engine::ratio::lang::tape::TAPE_VERSION;
use imperium_protocol::methods::{WorkflowLimits, WorkflowStatus};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Automatic resumes after restarts before a run is left stopped.
pub(crate) const MAX_AUTO_RESUMES: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Header {
    pub workflow: String,
    pub package_hash: String,
    pub tape_version: u32,
    pub app_version: String,
    pub args: Value,
    pub limits: WorkflowLimits,
    pub hosted_strong: bool,
    pub read_only: bool,
    pub mode: PermissionMode,
    pub folders: Vec<String>,
    pub parent: Option<String>,
    pub started_ms: u64,
    pub auto_resumes: u32,
    pub tokens: u64,
    pub agents: u32,
    pub status: WorkflowStatus,
}

pub(crate) fn dir(data: &Path, id: &str) -> Option<PathBuf> {
    // A session id is a file name, never a path.
    let plain = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    plain.then(|| data.join(crate::state::protect::WORKFLOW_RUNS_DIR).join(id))
}

pub(crate) fn tape(dir: &Path) -> PathBuf {
    dir.join("tape.jsonl")
}

pub(crate) fn save(dir: &Path, header: &Header) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temporary = dir.join("run.json.tmp");
    std::fs::write(&temporary, serde_json::to_vec(header)?)?;
    std::fs::rename(temporary, dir.join("run.json"))
}

pub(crate) fn load(dir: &Path) -> Result<Header, String> {
    let text = std::fs::read_to_string(dir.join("run.json"))
        .map_err(|_| "the run has no journal".to_owned())?;
    serde_json::from_str(&text).map_err(|_| "the run journal is broken".to_owned())
}

impl Header {
    /// Whether the run never had its turn: the tape is made when the turn starts, so without
    /// one and with nothing spent there is nothing to continue, only to begin.
    pub(crate) fn never_began(&self, dir: &Path) -> bool {
        self.tokens == 0 && self.agents == 0 && matches!(tape(dir).try_exists(), Ok(false))
    }

    /// Why the run cannot be continued now, `None` when it can. `package_hash` is the
    /// package's as it is now and `now_ms` the time.
    pub(crate) fn refusal(&self, dir: &Path, package_hash: &str, now_ms: u64) -> Option<String> {
        if self.package_hash != package_hash {
            return Some("the workflow package changed since the run started".into());
        }
        if self.tape_version != TAPE_VERSION {
            return Some("the run was recorded by another Ratio tape version".into());
        }
        let began = !self.never_began(dir);
        let first = std::fs::read_to_string(tape(dir))
            .ok()
            .and_then(|text| text.lines().next().map(str::to_owned));
        let first = first.and_then(|line| serde_json::from_str::<Value>(&line).ok());
        if began && first.is_none() {
            return Some("the run's tape is missing or broken".into());
        }
        // Ratio refuses to resume such a tape, after the run would already count as running.
        if first.is_some_and(|line| line.get("headless") == Some(&Value::Bool(true))) {
            return Some(
                "the run could read secrets (`ratio.secrets`), so it cannot be resumed".into(),
            );
        }
        // A run that never began has its whole time still.
        if began && self.wall_left(now_ms) == 0 {
            return Some("the run's time limit ran out while it was stopped".into());
        }
        None
    }

    /// Seconds of the run's wall time left; time the daemon was down counts.
    pub(crate) fn wall_left(&self, now_ms: u64) -> u64 {
        let wall = self
            .limits
            .wall_seconds
            .unwrap_or(imperium_protocol::methods::WORKFLOW_DEFAULT_WALL_SECONDS);
        wall.saturating_sub(now_ms.saturating_sub(self.started_ms) / 1000)
    }
}

/// The narrower of what the run started with and what its session has now.
pub(crate) fn narrower(recorded: PermissionMode, now: PermissionMode) -> PermissionMode {
    use PermissionMode::{AcceptEdits, Auto, Default};
    // Neither of these two holds the other: only `default` is within both.
    if matches!((recorded, now), (Auto, AcceptEdits) | (AcceptEdits, Auto)) {
        return Default;
    }
    crate::state::stricter(recorded, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            workflow: "std:x".into(),
            package_hash: "aa".into(),
            tape_version: TAPE_VERSION,
            app_version: "1".into(),
            args: Value::Null,
            limits: WorkflowLimits {
                wall_seconds: Some(60),
                ..WorkflowLimits::default()
            },
            hosted_strong: false,
            read_only: false,
            mode: PermissionMode::Default,
            folders: Vec::new(),
            parent: None,
            started_ms: 0,
            auto_resumes: 0,
            tokens: 0,
            agents: 0,
            status: WorkflowStatus::Stopped,
        }
    }

    #[test]
    fn a_run_still_waiting_for_its_turn_is_begun_not_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let mut h = header();
        assert!(h.never_began(tmp.path()));
        assert_eq!(h.refusal(tmp.path(), "aa", 61_000), None);
        h.agents = 1;
        assert!(
            h.refusal(tmp.path(), "aa", 1000)
                .unwrap()
                .contains("missing")
        );
    }

    #[test]
    fn a_changed_package_tape_or_clock_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let mut h = header();
        std::fs::write(tape(tmp.path()), "{}\n").unwrap();
        assert_eq!(h.refusal(tmp.path(), "aa", 1000), None);
        assert!(
            h.refusal(tmp.path(), "bb", 1000)
                .unwrap()
                .contains("changed")
        );
        assert!(
            h.refusal(tmp.path(), "aa", 61_000)
                .unwrap()
                .contains("time")
        );
        std::fs::write(tape(tmp.path()), "not json\n").unwrap();
        assert!(
            h.refusal(tmp.path(), "aa", 1000)
                .unwrap()
                .contains("broken")
        );
        h.tape_version = TAPE_VERSION - 1;
        assert!(
            h.refusal(tmp.path(), "aa", 1000)
                .unwrap()
                .contains("version")
        );
    }

    /// A tape recorded with secrecy labels on cannot be continued: it is refused before the run
    /// counts as running.
    #[test]
    fn a_headless_tape_is_refused_and_another_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tape(tmp.path()), "{\"headless\":false}\n").unwrap();
        assert_eq!(header().refusal(tmp.path(), "aa", 1000), None);
        std::fs::write(tape(tmp.path()), "{\"headless\":true}\n").unwrap();
        assert!(
            header()
                .refusal(tmp.path(), "aa", 1000)
                .unwrap()
                .contains("ratio.secrets")
        );
    }

    #[test]
    fn a_header_round_trips_and_a_resume_never_widens() {
        let tmp = tempfile::tempdir().unwrap();
        save(tmp.path(), &header()).unwrap();
        assert_eq!(load(tmp.path()).unwrap(), header());
        use PermissionMode::{AcceptEdits, Ask, Auto, Default, DontAsk, Full, Plan};
        assert_eq!(narrower(Default, Full), Default);
        assert_eq!(narrower(Full, Ask), Ask);
        assert_eq!(narrower(DontAsk, Plan), Plan);
        assert_eq!(narrower(Ask, Plan), Plan);
        assert_eq!(narrower(DontAsk, Ask), Plan);
        assert_eq!(narrower(Auto, AcceptEdits), Default);
        assert!(dir(tmp.path(), "../x").is_none());
    }
}
