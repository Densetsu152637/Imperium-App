//! The run log, `<data>/schedules/runs.jsonl` (one line per run, newest last), and what the
//! scheduler remembers per schedule in `<data>/schedules/state.json`: up to when its due times
//! are dealt with, and how many runs it has had.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, Local};
use imperium_automation::History;
use imperium_protocol::methods::ScheduleRunRecord;
use serde::{Deserialize, Serialize};

/// Runs older than this are dropped.
const KEEP_DAYS: i64 = 90;
/// Most runs kept per schedule.
const KEEP_PER_SCHEDULE: usize = 500;
/// Why a run that was going when the daemon stopped is `failed`.
const DAEMON_STOPPED: &str = "daemon stopped";
/// The reason of a run the daemon stopped before it began. It is not counted as a run of its
/// due time, which is made up as a missed one.
const NEVER_STARTED: &str = "daemon stopped before it started";

fn never_started(run: &Run) -> bool {
    run.status == "skipped" && run.reason.as_deref() == Some(NEVER_STARTED)
}

/// The statuses of a run that has not ended.
const OPEN: [&str; 3] = ["deferred", "started", "needs_you"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Run {
    pub run_id: String,
    pub task_id: String,
    pub trigger: String,
    pub due: DateTime<Local>,
    #[serde(default)]
    pub start: Option<DateTime<Local>>,
    #[serde(default)]
    pub end: Option<DateTime<Local>>,
    pub status: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub tokens: Option<u64>,
    #[serde(default)]
    pub cost: Option<f64>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// Where a message to an agent went; `None` for other runs.
    #[serde(default)]
    pub outcome: Option<imperium_automation::RunOutcome>,
}

impl Run {
    pub(super) fn new(
        run_id: String,
        task_id: &str,
        trigger: &str,
        due: DateTime<Local>,
        status: &str,
    ) -> Self {
        Run {
            run_id,
            task_id: task_id.to_string(),
            trigger: trigger.to_string(),
            due,
            start: None,
            end: None,
            status: status.to_string(),
            session_id: None,
            tokens: None,
            cost: None,
            summary: String::new(),
            reason: None,
            outcome: None,
        }
    }

    pub(super) fn ended(&self) -> bool {
        // A run recorded `needs_you` without having started is over.
        !OPEN.contains(&self.status.as_str()) || self.end.is_some()
    }

    pub(super) fn shown(&self) -> ScheduleRunRecord {
        ScheduleRunRecord {
            run_id: self.run_id.clone(),
            schedule_id: self.task_id.clone(),
            status: self.status.clone(),
            reason: self.reason.clone(),
            session_id: self.session_id.clone(),
            started_at: self.start.map(|at| at.to_rfc3339()),
            ended_at: self.end.map(|at| at.to_rfc3339()),
        }
    }
}

#[derive(Debug)]
pub(super) struct RunLog {
    path: PathBuf,
    /// Oldest first.
    runs: Vec<Run>,
    /// The file on disk could not be kept aside, so it is not written over.
    unsaved: bool,
}

/// Whether run `run_id` had not ended when its daemon stopped, or has not ended yet. Read from
/// the file: sessions resume before the scheduler starts.
pub(crate) fn run_was_cut_off(data_dir: &Path, run_id: &str) -> bool {
    let Ok(bytes) = std::fs::read(data_dir.join("schedules").join("runs.jsonl")) else {
        return false;
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Run>(line).ok())
        .filter(|run| run.run_id == run_id)
        .last()
        .is_some_and(|run| !run.ended() || run.reason.as_deref() == Some(DAEMON_STOPPED))
}

/// Where a run log that cannot be read in full is kept.
fn set_aside(path: &Path, now: DateTime<Local>) -> PathBuf {
    path.with_extension(format!("jsonl.damaged-{}", now.timestamp()))
}

impl RunLog {
    /// Reads `path`. Without it, `history` (the earlier format) is read into it once and left as
    /// it is. A run that was still going is recorded as failed and is not started again.
    pub(super) fn load(path: PathBuf, history: &Path, now: DateTime<Local>) -> Self {
        // A line this daemon cannot read is left out.
        let lines = |bytes: &[u8]| -> Vec<Run> {
            String::from_utf8_lossy(bytes)
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect()
        };
        let mut unsaved = false;
        let runs = match std::fs::read(&path) {
            Ok(bytes) => {
                // The file is written over below: keep one that is damaged beside it.
                if std::str::from_utf8(&bytes).is_err()
                    && let Err(error) = std::fs::write(set_aside(&path, now), &bytes)
                {
                    tracing::warn!(%error, "the damaged schedule run log is left as it is");
                    unsaved = true;
                }
                lines(&bytes)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => imported(history),
            Err(error) => {
                tracing::warn!(%error, "the schedule run log cannot be read");
                unsaved = std::fs::rename(&path, set_aside(&path, now)).is_err();
                Vec::new()
            }
        };
        let mut log = RunLog {
            path,
            runs,
            unsaved,
        };
        for run in &mut log.runs {
            if !run.ended() {
                if run.start.is_none() {
                    run.status = "skipped".into();
                    run.reason = Some(NEVER_STARTED.into());
                } else {
                    run.status = "failed".into();
                    run.reason = Some(DAEMON_STOPPED.into());
                }
                run.end = Some(now);
            }
        }
        log.retain(now);
        log.save();
        log
    }

    /// The due time of the newest run of `task_id`, when the daemon stopped before it began.
    pub(super) fn unstarted(&self, task_id: &str) -> Option<DateTime<Local>> {
        let newest = self.runs.iter().rev().find(|run| run.task_id == task_id)?;
        never_started(newest).then_some(newest.due)
    }

    /// Whether a run of `task_id` due after `since` began.
    pub(super) fn began_since(&self, task_id: &str, since: DateTime<Local>) -> bool {
        self.runs
            .iter()
            .any(|run| run.task_id == task_id && run.due > since && run.start.is_some())
    }

    /// Every run's task and id.
    pub(super) fn ids(&self) -> impl Iterator<Item = (&str, &str)> {
        self.runs
            .iter()
            .map(|run| (run.task_id.as_str(), run.run_id.as_str()))
    }

    fn retain(&mut self, now: DateTime<Local>) {
        let oldest = now - Duration::days(KEEP_DAYS);
        let mut kept: HashMap<String, usize> = HashMap::new();
        let mut runs: Vec<Run> = std::mem::take(&mut self.runs);
        runs.sort_by_key(|run| run.due);
        runs.reverse();
        runs.retain(|run| {
            let count = kept.entry(run.task_id.clone()).or_default();
            *count += 1;
            run.due >= oldest && *count <= KEEP_PER_SCHEDULE
        });
        runs.reverse();
        self.runs = runs;
    }

    fn save(&self) {
        if self.unsaved {
            return;
        }
        if let Err(error) = self.write() {
            tracing::warn!(%error, "could not write the schedule run log");
        }
    }

    fn write(&self) -> std::io::Result<()> {
        if self.unsaved {
            return Ok(());
        }
        let mut text = String::new();
        for run in &self.runs {
            text.push_str(&serde_json::to_string(run).map_err(std::io::Error::other)?);
            text.push('\n');
        }
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let next = self.path.with_extension("jsonl.tmp");
        std::fs::write(&next, text)?;
        std::fs::rename(next, &self.path)
    }

    pub(super) fn add(&mut self, run: Run) {
        self.runs.push(run);
        self.retain(Local::now());
        self.save();
    }

    pub(super) fn change(&mut self, run_id: &str, change: impl FnOnce(&mut Run)) {
        if let Some(run) = self.runs.iter_mut().rev().find(|run| run.run_id == run_id) {
            change(run);
            self.save();
        }
    }

    /// The newest run of `task_id` that has ended.
    pub(super) fn last(&self, task_id: &str) -> Option<&Run> {
        self.runs
            .iter()
            .rev()
            .find(|run| run.task_id == task_id && run.ended() && !never_started(run))
    }

    /// Newest first, of one schedule or of all.
    pub(super) fn newest(&self, task_id: Option<&str>, limit: usize) -> Vec<Run> {
        self.runs
            .iter()
            .rev()
            .filter(|run| task_id.is_none_or(|id| run.task_id == id))
            .take(limit)
            .cloned()
            .collect()
    }
}

/// Where an unreadable state file is kept for the user.
fn keep_unreadable(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".unreadable-{}", imperium_api::time::unix_ms()));
    PathBuf::from(name)
}

fn imported(history: &Path) -> Vec<Run> {
    History::load(history)
        .records()
        .map(|(id, record)| {
            let status = if record.ok { "completed" } else { "failed" };
            let run_id = format!("{id}-0");
            let mut run = Run::new(run_id, id, "history", record.at, status);
            run.start = Some(record.at);
            run.summary = record.summary.clone();
            run.outcome = record.outcome;
            run.session_id = record.session_id.clone();
            run.outcome = record.outcome;
            run
        })
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Mark {
    handled: Option<DateTime<Local>>,
    /// What `handled` was before, to go back to when the run it was set for never began.
    #[serde(default)]
    before: Option<DateTime<Local>>,
    #[serde(default)]
    runs: u64,
}

#[derive(Debug)]
pub(super) struct Marks {
    path: PathBuf,
    marks: BTreeMap<String, Mark>,
}

impl Marks {
    pub(super) fn load(path: PathBuf) -> Self {
        let marks = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(%error, "the schedule state is damaged and set aside");
                let _ = std::fs::rename(&path, keep_unreadable(&path));
                BTreeMap::new()
            }),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "the schedule state cannot be read");
                    let _ = std::fs::rename(&path, keep_unreadable(&path));
                }
                BTreeMap::new()
            }
        };
        Marks { path, marks }
    }

    pub(super) fn handled(&self, id: &str) -> Option<DateTime<Local>> {
        self.marks.get(id).and_then(|mark| mark.handled)
    }

    pub(super) fn set_handled(&mut self, id: &str, at: DateTime<Local>) {
        let mark = self.marks.entry(id.to_string()).or_default();
        mark.before = mark.handled;
        mark.handled = Some(at);
        self.save();
    }

    /// What `handled` was before its last change.
    pub(super) fn before(&self, id: &str) -> Option<DateTime<Local>> {
        self.marks.get(id).and_then(|mark| mark.before)
    }

    /// Takes the last change of `handled` back.
    pub(super) fn rewind(&mut self, id: &str) {
        if let Some(mark) = self.marks.get_mut(id)
            && let Some(before) = mark.before.take()
        {
            mark.handled = Some(before);
            self.save();
        }
    }

    /// Numbers new runs above every run recorded, also when the state was lost.
    pub(super) fn count_runs<'a>(&mut self, runs: impl Iterator<Item = (&'a str, &'a str)>) {
        for (task, run_id) in runs {
            let number = run_id.rsplit_once('-').and_then(|(_, n)| n.parse().ok());
            if let Some(number) = number {
                let mark = self.marks.entry(task.to_string()).or_default();
                mark.runs = mark.runs.max(number);
            }
        }
    }

    /// The number of a new run of `id`, from 1.
    pub(super) fn next_run(&mut self, id: &str) -> u64 {
        let mark = self.marks.entry(id.to_string()).or_default();
        mark.runs += 1;
        let number = mark.runs;
        self.save();
        number
    }

    fn save(&self) {
        let written = serde_json::to_string(&self.marks)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                if let Some(folder) = self.path.parent() {
                    std::fs::create_dir_all(folder)?;
                }
                // Whole or not at all: a cut write would lose every mark.
                let next = self.path.with_extension("json.tmp");
                let mut file = std::fs::File::create(&next)?;
                std::io::Write::write_all(&mut file, text.as_bytes())?;
                file.sync_all()?;
                std::fs::rename(next, &self.path)
            });
        if let Err(error) = written {
            tracing::warn!(%error, "could not write the schedule state");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_automation::RunRecord;

    fn run(number: usize, due: DateTime<Local>, status: &str) -> Run {
        Run::new(format!("t-{number}"), "t", "every", due, status)
    }

    #[test]
    fn a_damaged_run_log_is_kept_beside_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runs.jsonl");
        let damaged = [&b"not a run\n"[..], &[0xffu8, b'\n'][..]].concat();
        std::fs::write(&path, &damaged).unwrap();
        let now = Local::now();
        RunLog::load(path.clone(), &dir.path().join("history.jsonl"), now);
        assert_eq!(std::fs::read(set_aside(&path, now)).unwrap(), damaged);
    }

    #[test]
    fn retention_keeps_500_runs_per_task_and_90_days() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("runs.jsonl");
        let now = Local::now();
        let mut log = RunLog::load(path.clone(), &folder.path().join("history.json"), now);
        log.runs = (0..501)
            .map(|n| run(n, now - Duration::seconds(1000 - n as i64), "completed"))
            .chain([Run::new(
                "old".into(),
                "other",
                "every",
                now - Duration::days(91),
                "completed",
            )])
            .collect();
        log.retain(now);
        assert_eq!(log.runs.len(), 500);
        assert_eq!(log.runs[0].run_id, "t-1");
        assert_eq!(log.newest(Some("t"), 2)[0].run_id, "t-500");
    }

    #[test]
    fn a_run_that_never_began_is_not_the_last_run_and_a_bad_line_loses_only_itself() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("runs.jsonl");
        let history = folder.path().join("history.json");
        let now = Local::now();
        let mut log = RunLog::load(path.clone(), &history, now);
        log.add(run(1, now - Duration::hours(2), "completed"));
        log.add(run(2, now - Duration::hours(1), "deferred"));
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.extend_from_slice(b"\xff\n");
        std::fs::write(&path, bytes).unwrap();
        let log = RunLog::load(path, &history, now);
        assert_eq!(log.newest(None, 10).len(), 2);
        assert_eq!(log.last("t").unwrap().run_id, "t-1");
        assert_eq!(log.unstarted("t"), Some(now - Duration::hours(1)));
        let mut marks = Marks::load(folder.path().join("state.json"));
        marks.count_runs(log.ids());
        assert_eq!(marks.next_run("t"), 3);
    }

    #[test]
    fn only_a_run_the_daemon_stopped_under_counts_as_cut_off() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("schedules");
        std::fs::create_dir_all(&folder).unwrap();
        let (path, history) = (folder.join("runs.jsonl"), folder.join("history.json"));
        let now = Local::now();
        let mut log = RunLog::load(path.clone(), &history, now);
        log.add(run(1, now - Duration::hours(2), "completed"));
        let mut open = run(2, now - Duration::hours(1), "running");
        open.start = Some(now);
        open.end = None;
        log.add(open);
        assert!(!run_was_cut_off(data.path(), "t-1"));
        assert!(run_was_cut_off(data.path(), "t-2"));
        // Still so once the next daemon has recorded it as failed.
        RunLog::load(path, &history, now);
        assert!(run_was_cut_off(data.path(), "t-2"));
    }

    #[test]
    fn history_is_imported_once_and_left_alone_and_an_open_run_fails_at_restart() {
        let folder = tempfile::tempdir().unwrap();
        let history = folder.path().join("history.json");
        let path = folder.path().join("runs.jsonl");
        let now = Local::now();
        let mut old = History::load(&history);
        let record = RunRecord {
            at: now - Duration::hours(1),
            ok: true,
            summary: "done".into(),
            session_id: Some("s1".into()),
            outcome: None,
        };
        old.record("report", record).unwrap();
        let before = std::fs::read(&history).unwrap();
        let mut log = RunLog::load(path.clone(), &history, now);
        assert_eq!(
            log.last("report").unwrap().session_id.as_deref(),
            Some("s1")
        );
        let mut going = run(1, now, "started");
        going.start = Some(now);
        log.add(going);
        assert!(log.last("t").is_none());
        let log = RunLog::load(path, &history, now);
        assert_eq!(log.newest(None, 10).len(), 2, "imported once");
        let interrupted = log.last("t").unwrap();
        assert_eq!(interrupted.status, "failed");
        assert_eq!(interrupted.reason.as_deref(), Some(DAEMON_STOPPED));
        assert_eq!(std::fs::read(&history).unwrap(), before);
    }
}
