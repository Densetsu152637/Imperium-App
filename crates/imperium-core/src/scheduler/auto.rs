//! What holds a scheduled run while nobody watches: the record of an `auto` run's calls, the
//! wait for the user's answer (SCHT/SAFE S2, S3) and the schedules switched off after runs that
//! kept being stopped (SCHT/AUTO U8).

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use imperium_engine::Session;
use imperium_engine::scheduled::{CallLog, CallRecord, ScheduledRun};
use tokio::time::Instant;

use super::lock;

/// How often a run's wait looks at what it waits for.
const TICK: Duration = Duration::from_millis(200);
/// Runs of a schedule stopped in a row that switch it off.
const STOPPED_RUNS: u32 = 3;

pub(super) const TOO_MANY_DENIALS: &str = "too many denials";
pub(super) const NOBODY_ANSWERED: &str = "nobody answered";
pub(super) const AUTO_UNAVAILABLE: &str = "auto unavailable";

/// What one run may spend on model calls (`budget.tokens`, `budget.cost_usd`), its subagents'
/// included. A model with no price costs nothing.
pub(super) struct RunBudget {
    tokens: Option<u64>,
    cost_usd: Option<f64>,
    used: Mutex<(u64, f64)>,
}

impl RunBudget {
    pub(super) fn new(tokens: Option<u64>, cost_usd: Option<f64>) -> Self {
        RunBudget {
            tokens,
            cost_usd,
            used: Mutex::default(),
        }
    }

    pub(super) fn add(&self, tokens: u64, cost_usd: f64) {
        let mut used = lock(&self.used);
        used.0 = used.0.saturating_add(tokens);
        used.1 += cost_usd;
    }

    /// Whether a limit is reached: the call that reached it was the last.
    pub(super) fn spent(&self) -> bool {
        let used = *lock(&self.used);
        self.tokens.is_some_and(|limit| used.0 >= limit)
            || self.cost_usd.is_some_and(|limit| used.1 >= limit)
    }
}

/// `<data>/schedules/auto-calls.jsonl`.
pub(super) struct CallFile {
    path: PathBuf,
    writing: Mutex<()>,
}

impl CallFile {
    pub(super) fn new(path: PathBuf) -> Self {
        CallFile {
            path,
            writing: Mutex::new(()),
        }
    }
}

impl CallLog for CallFile {
    fn append(&self, record: &CallRecord) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        let _one = lock(&self.writing);
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(&line)?;
        file.sync_data()
    }
}

/// The requests a run waits for the user's answer to.
pub(super) type Pending = Arc<Mutex<HashSet<u64>>>;

/// Why the daemon ends a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Halt {
    /// Its `budget.seconds` of running are used up.
    OutOfTime,
    NobodyAnswered,
    TooManyDenials,
    AutoUnavailable,
}

/// What the run is doing, for its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Waiting {
    NeedsYou,
    Going,
}

/// Watches a run until it has to be ended. Time waiting for the user does not count toward
/// `limit`, and no wait approves anything: after `pause_limit` without an answer the run ends.
/// `changed` hears when the run starts or stops waiting.
pub(super) async fn watch_run(
    session: &Session,
    pending: &Pending,
    gate: Option<&ScheduledRun>,
    limit: Duration,
    pause_limit: Duration,
    queued: impl Fn() -> bool,
    mut changed: impl FnMut(Waiting),
) -> Halt {
    let (mut used, mut paused) = (Duration::ZERO, Duration::ZERO);
    let mut last = Instant::now();
    let mut waiting = false;
    loop {
        tokio::time::sleep(TICK).await;
        let now = Instant::now();
        let passed = now - last;
        last = now;
        if let Some(gate) = gate {
            if gate.unavailable() {
                return Halt::AutoUnavailable;
            }
            if gate.tripped() {
                return Halt::TooManyDenials;
            }
        }
        let open = {
            let mut pending = lock(pending);
            pending.retain(|id| session.request_pending(*id));
            !pending.is_empty()
        };
        if open != waiting {
            waiting = open;
            paused = Duration::ZERO;
            changed(if open {
                Waiting::NeedsYou
            } else {
                Waiting::Going
            });
        }
        if waiting {
            paused += passed;
            if paused >= pause_limit {
                return Halt::NobodyAnswered;
            }
        } else if !queued() {
            // Waiting behind another workflow run is not the run's time.
            used += passed;
            if used >= limit {
                return Halt::OutOfTime;
            }
        }
    }
}

/// How many runs of each schedule in a row ended for want of the user, in
/// `<data>/schedules/streaks.json`.
pub(super) struct Streaks {
    path: PathBuf,
    counts: BTreeMap<String, u32>,
}

impl Streaks {
    pub(super) fn load(path: PathBuf) -> Self {
        let counts = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Streaks { path, counts }
    }

    /// Notes how a run of `id` ended. Whether the schedule is to be switched off now; the count
    /// then starts again, for when the user enables it.
    pub(super) fn ended(&mut self, id: &str, reason: Option<&str>) -> bool {
        let before = self.counts.get(id).copied().unwrap_or(0);
        let count = match reason {
            Some(TOO_MANY_DENIALS | NOBODY_ANSWERED) => before + 1,
            _ => 0,
        };
        let off = count >= STOPPED_RUNS;
        if off || count == 0 {
            self.counts.remove(id);
        } else {
            self.counts.insert(id.to_string(), count);
        }
        if count != before {
            let written = serde_json::to_vec(&self.counts)
                .map_err(std::io::Error::from)
                .and_then(|bytes| std::fs::write(&self.path, bytes));
            if let Err(error) = written {
                tracing::warn!(%error, "could not save the schedules' stopped runs");
            }
        }
        off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_runs_in_a_row_stopped_for_want_of_the_user_switch_the_schedule_off() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("streaks.json");
        let mut streaks = Streaks::load(path.clone());
        assert!(!streaks.ended("t", Some(TOO_MANY_DENIALS)));
        assert!(!streaks.ended("t", Some(NOBODY_ANSWERED)));
        assert!(!streaks.ended("t", None));
        assert!(!streaks.ended("t", Some(NOBODY_ANSWERED)));
        assert!(!streaks.ended("t", Some(TOO_MANY_DENIALS)));
        // The count survives a restart.
        let mut streaks = Streaks::load(path);
        assert!(streaks.ended("t", Some(TOO_MANY_DENIALS)));
        assert!(!streaks.ended("t", Some(TOO_MANY_DENIALS)));
    }

    #[test]
    fn each_limit_of_a_run_is_reached_on_its_own() {
        let tokens = RunBudget::new(Some(10), None);
        tokens.add(9, 100.0);
        assert!(!tokens.spent());
        tokens.add(1, 0.0);
        assert!(tokens.spent());
        let cost = RunBudget::new(None, Some(0.5));
        cost.add(1_000_000, 0.25);
        assert!(!cost.spent());
        cost.add(0, 0.25);
        assert!(cost.spent());
        assert!(!RunBudget::new(None, None).spent());
    }

    #[test]
    fn a_record_is_one_line_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let file = CallFile::new(folder.path().join("schedules").join("auto-calls.jsonl"));
        let record = CallRecord {
            run_id: "r".into(),
            task_id: "t".into(),
            time_ms: 1,
            tool: "read_file".into(),
            arguments: "{}".into(),
            stage: "rule".into(),
            model: None,
            verdict: None,
            reason: None,
        };
        file.append(&record).unwrap();
        file.append(&record).unwrap();
        let text = std::fs::read_to_string(&file.path).unwrap();
        assert_eq!(text.lines().count(), 2);
    }
}
