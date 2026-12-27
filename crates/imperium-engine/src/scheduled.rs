//! The gate of a scheduled `auto` run, which nobody watches (SCHT/AUTO).
//!
//! Every call of such a run passes [`ScheduledRun::admit`] before it starts. It is refused when
//! the run has no measured classifier, has been refused too often, or the call cannot be written
//! to the run's record. A call that is not allowed outright pauses the run on a request only the
//! user may answer, and commands never run.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The classifier models measured well enough to judge a run nobody watches. Empty until the
/// measurement run has happened, so every scheduled `auto` run is recorded `needs_you` with
/// reason `auto unavailable`.
pub const MEASURED_CLASSIFIERS: &[&str] = &[];

/// Refusals in a row that end a run.
pub const MAX_DENIALS_IN_A_ROW: u32 = 3;
/// Refusals in one run that end it.
pub const MAX_DENIALS: u32 = 20;

/// The longest argument text kept in the record.
const MAX_ARGUMENTS: usize = 4_000;

/// One call that ran, as the record keeps it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CallRecord {
    pub run_id: String,
    pub task_id: String,
    /// Milliseconds since the Unix epoch.
    pub time_ms: u64,
    pub tool: String,
    /// With secrets redacted and cut.
    pub arguments: String,
    /// `rule`, `classifier` or `user`.
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub verdict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reason: Option<String>,
}

/// Where calls are recorded. `append` returns only once the record is on the disk.
pub trait CallLog: Send + Sync {
    fn append(&self, record: &CallRecord) -> std::io::Result<()>;
}

/// How a call that is about to start came to be allowed.
#[derive(Debug, Clone)]
struct Note {
    stage: &'static str,
    verdict: Option<String>,
    reason: Option<String>,
}

#[derive(Default)]
struct State {
    in_a_row: u32,
    total: u32,
    /// The classifier that was last asked.
    model: Option<String>,
    /// By agent and tool.
    notes: HashMap<(String, String), Note>,
}

/// What a scheduled `auto` run is held to.
pub struct ScheduledRun {
    task_id: String,
    run_id: String,
    measured: Vec<String>,
    log: Arc<dyn CallLog>,
    state: Mutex<State>,
    tripped: AtomicBool,
    unavailable: AtomicBool,
}

impl std::fmt::Debug for ScheduledRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduledRun")
            .field("run_id", &self.run_id)
            .finish_non_exhaustive()
    }
}

impl ScheduledRun {
    pub fn new(
        task_id: String,
        run_id: String,
        measured: Vec<String>,
        log: Arc<dyn CallLog>,
    ) -> Self {
        Self {
            task_id,
            run_id,
            measured,
            log,
            state: Mutex::default(),
            tripped: AtomicBool::new(false),
            unavailable: AtomicBool::new(false),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_measured(&self, model: &str) -> bool {
        self.measured.iter().any(|measured| measured == model)
    }

    /// Whether the run was refused too often: nothing more runs or is asked.
    pub fn tripped(&self) -> bool {
        self.tripped.load(Ordering::SeqCst)
    }

    /// Whether the run found it has no measured classifier.
    pub fn unavailable(&self) -> bool {
        self.unavailable.load(Ordering::SeqCst)
    }

    pub(crate) fn mark_unavailable(&self) {
        self.unavailable.store(true, Ordering::SeqCst);
    }

    pub(crate) fn classifying_with(&self, model: &str) {
        self.state().model = Some(model.to_string());
    }

    /// Counts one refusal (a rule's, or an answer of the classifier that is not an allow).
    pub(crate) fn denied(&self) {
        let mut state = self.state();
        state.in_a_row += 1;
        state.total += 1;
        if state.in_a_row >= MAX_DENIALS_IN_A_ROW || state.total >= MAX_DENIALS {
            self.tripped.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn note(
        &self,
        agent: &str,
        tool: &str,
        stage: &'static str,
        verdict: Option<&str>,
        reason: Option<&str>,
    ) {
        let note = Note {
            stage,
            verdict: verdict.map(str::to_string),
            reason: reason.map(str::to_string),
        };
        self.state()
            .notes
            .insert((agent.to_string(), tool.to_string()), note);
    }

    /// Records a call that is about to start. `false` means it does not run.
    pub(crate) fn admit(&self, agent: &str, tool: &str, arguments: &str) -> bool {
        if self.tripped() || self.unavailable() {
            return false;
        }
        let (note, model) = {
            let mut state = self.state();
            let note = state.notes.remove(&(agent.to_string(), tool.to_string()));
            (note, state.model.clone())
        };
        let note = note.unwrap_or(Note {
            stage: "rule",
            verdict: None,
            reason: None,
        });
        let arguments = imperium_api::secrets::redact(arguments)
            .chars()
            .take(MAX_ARGUMENTS)
            .collect();
        let record = CallRecord {
            run_id: self.run_id.clone(),
            task_id: self.task_id.clone(),
            time_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis() as u64),
            tool: tool.to_string(),
            arguments,
            model: (note.stage != "rule").then_some(model).flatten(),
            stage: note.stage.to_string(),
            verdict: note.verdict,
            reason: note.reason,
        };
        if let Err(error) = self.log.append(&record) {
            tracing::warn!(run = %self.run_id, %error, "a call was not run: it cannot be recorded");
            return false;
        }
        self.state().in_a_row = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Memory {
        records: Mutex<Vec<CallRecord>>,
        fails: AtomicBool,
    }

    impl CallLog for Memory {
        fn append(&self, record: &CallRecord) -> std::io::Result<()> {
            if self.fails.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("disk full"));
            }
            self.records.lock().unwrap().push(record.clone());
            Ok(())
        }
    }

    fn run() -> (ScheduledRun, Arc<Memory>) {
        let log = Arc::new(Memory::default());
        let run = ScheduledRun::new("t".into(), "r".into(), vec!["m".into()], log.clone());
        (run, log)
    }

    #[test]
    fn a_call_is_recorded_before_it_runs_and_refused_when_it_cannot_be() {
        let (run, log) = run();
        run.classifying_with("m");
        run.note(
            "root",
            "write_file",
            "classifier",
            Some("allow"),
            Some("fine"),
        );
        assert!(run.admit("root", "write_file", "{}"));
        let records = log.records.lock().unwrap().clone();
        assert_eq!(records[0].stage, "classifier");
        assert_eq!(records[0].model.as_deref(), Some("m"));
        log.fails.store(true, Ordering::SeqCst);
        assert!(!run.admit("root", "read_file", "{}"));
    }

    #[test]
    fn three_refusals_in_a_row_end_the_run_and_an_allowed_call_starts_the_row_again() {
        let (run, _log) = run();
        run.denied();
        run.denied();
        assert!(run.admit("root", "read_file", "{}"));
        run.denied();
        run.denied();
        assert!(!run.tripped());
        run.denied();
        assert!(run.tripped());
        assert!(!run.admit("root", "read_file", "{}"));
    }

    #[test]
    fn twenty_refusals_in_one_run_end_it() {
        let (run, _log) = run();
        for n in 1..=MAX_DENIALS {
            run.denied();
            assert_eq!(run.tripped(), n == MAX_DENIALS, "{n}");
            run.admit("root", "read_file", "{}");
        }
    }

    #[test]
    fn a_run_with_no_measured_classifier_admits_nothing_and_the_list_ships_empty() {
        let (run, _log) = run();
        assert!(MEASURED_CLASSIFIERS.is_empty());
        assert!(!run.is_measured("other"));
        run.mark_unavailable();
        assert!(!run.admit("root", "read_file", "{}"));
    }
}
