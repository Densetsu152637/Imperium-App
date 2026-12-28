//! `imperium run --suite`: Ratio's scored suite over the run's own endpoint.
//!
//! Ratio does the running, scoring, comparing and formatting; this module only gives it a host
//! per run. The host has no dispatcher, so a tool call is refused: a suite runs no command and
//! writes no file of this machine's. Ratio builds each run's scope from the suite's `budget`, and
//! the run's cost and token ceilings cover every run together.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use imperium_engine::ratio::lang as ratio;
use imperium_engine::ratio::{HostConfig, ModelEntry, RatioHost};
use imperium_engine::{BudgetGate, BudgetVerdict, ModelRuntime};
use ratio::interp::testing::{HeadlessTask, TestFiles, TestingHost};
use ratio::suite::{
    LiveHost, LiveRun, RunHost, Scorer, ScorerSpec, Suite, SuiteReport, Summary, Task, compare,
    parse_tasks, run,
};
use serde_json::{Value, json};

use super::Prepared;

/// The largest file a suite run reads.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// Where a suite run stands, read back by `session.eval_result`.
#[derive(Debug, Default)]
pub(crate) struct Slot {
    /// Whether this evaluation runs a suite at all.
    active: AtomicBool,
    /// Set when the session is deleted: no further run starts.
    cancelled: AtomicBool,
    outcome: Mutex<Option<Value>>,
}

impl Slot {
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// For a suite evaluation, what stands as its `last_reply`: `null` until it is over, then
    /// `{"suite": {"report", "comparison", "error"}}`. `None` for any other evaluation.
    pub(crate) fn reply(&self) -> Option<Option<Value>> {
        self.active.load(Ordering::SeqCst).then(|| {
            self.outcome
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        })
    }

    fn finish(&self, outcome: Value) {
        *self.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(json!({
            "suite": outcome
        }));
    }
}

/// The files a suite run was given, read before its session exists, so that an unreadable one
/// refuses the request.
#[derive(Debug)]
pub(crate) struct Files {
    suite: Suite,
    folder: PathBuf,
    tasks: String,
    baseline: Option<String>,
    keep_tapes: Option<PathBuf>,
    walls: bool,
    harness: String,
}

fn read(path: &Path, what: &str) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!("{what} must be given as an absolute path"));
    }
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{what} {}: {e}", path.display()))?
        .len();
    if size > MAX_FILE {
        return Err(format!("{what} {} is too large", path.display()));
    }
    std::fs::read_to_string(path).map_err(|e| format!("{what} {}: {e}", path.display()))
}

impl Files {
    pub(crate) fn load(
        suite: &str,
        baseline: Option<&str>,
        keep_tapes: Option<&str>,
        no_wall: bool,
        harness: &str,
    ) -> Result<Files, String> {
        let path = PathBuf::from(suite);
        let text = read(&path, "the suite file")?;
        let suite = Suite::parse(&text).map_err(|e| format!("the suite file: {e}"))?;
        let folder = path
            .parent()
            .ok_or("the suite file has a folder")?
            .to_path_buf();
        let tasks = read(&folder.join(&suite.tasks), "the task file")?;
        parse_tasks(&tasks).map_err(|e| format!("the task file: {e}"))?;
        let baseline = baseline
            .map(|path| read(Path::new(path), "the baseline report"))
            .transpose()?;
        let keep_tapes = keep_tapes.map(PathBuf::from);
        if keep_tapes.as_ref().is_some_and(|dir| !dir.is_absolute()) {
            return Err("the tapes folder must be given as an absolute path".into());
        }
        Ok(Files {
            suite,
            folder,
            tasks,
            baseline,
            keep_tapes,
            walls: !no_wall,
            harness: harness.to_string(),
        })
    }
}

/// Marks the evaluation as a suite run and runs it on a blocking thread, as Ratio's runner
/// blocks.
pub(crate) fn start(prepared: Arc<Prepared>, files: Files, config_dir: PathBuf) {
    prepared.run.suite.active.store(true, Ordering::SeqCst);
    let runtime = tokio::runtime::Handle::current();
    let handle = runtime.clone();
    handle.spawn_blocking(move || {
        let outcome = match run_suite(&prepared, &files, &config_dir, runtime) {
            Ok(outcome) => outcome,
            Err(error) => json!({ "report": null, "comparison": null, "error": error }),
        };
        prepared.run.suite.finish(outcome);
    });
}

fn package_hash(hex: &str) -> [u8; 32] {
    let mut hash = [0u8; 32];
    for (byte, pair) in hash.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *byte = std::str::from_utf8(pair)
            .ok()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            .unwrap_or_default();
    }
    hash
}

/// The scorer package the suite names, which must not be the package under test.
fn scorer(
    files: &Files,
    config_dir: &Path,
    harness: Option<&Path>,
) -> Result<Option<Scorer>, String> {
    let ScorerSpec::Package { path, function } = &files.suite.scorer else {
        return Ok(None);
    };
    let mut entry = files.folder.join(path);
    if entry.is_dir() {
        entry = entry.join("main.ratio");
    }
    let real = entry
        .canonicalize()
        .map_err(|e| format!("the scorer `{path}`: {e}"))?;
    // A package's path is its file, or its folder.
    let tested = harness.and_then(|p| p.canonicalize().ok()).and_then(|p| {
        if p.is_dir() {
            Some(p)
        } else {
            p.parent().map(Path::to_path_buf)
        }
    });
    if tested.as_deref() == real.parent() {
        return Err(format!(
            "the scorer `{path}` has the same source folder as the package under test: a scorer \
             is a separate package (or use \"self\")"
        ));
    }
    let loaded = crate::harnesses::load_scorer(&real, config_dir)?;
    ratio::suite::scorer(&loaded, path, function)
        .map(Some)
        .map_err(|e| format!("the scorer `{path}`: {e:?}"))
}

/// The runs not yet started, as `<task>#<index>`, from `(task, index)` on.
fn unstarted(tasks: &[Task], runs: u32, task: &str, index: u32) -> Vec<String> {
    tasks
        .iter()
        .flat_map(|t| (0..runs).map(move |i| (t.id.as_str(), i)))
        .skip_while(|&(id, i)| id != task || i != index)
        .map(|(id, i)| format!("{id}#{i}"))
        .collect()
}

fn run_suite(
    prepared: &Arc<Prepared>,
    files: &Files,
    config_dir: &Path,
    runtime: tokio::runtime::Handle,
) -> Result<Value, String> {
    let resolved = crate::harnesses::resolve(&files.harness, config_dir)?;
    let program = resolved.program;
    if let Some(problem) = &program.turn_problem {
        return Err(problem.clone());
    }
    let scorer = scorer(files, config_dir, resolved.path.as_deref())?;
    let tasks = parse_tasks(&files.tasks)?;
    let model_runtime = Arc::new(ModelRuntime::new(
        prepared.clients(),
        reqwest::Client::new(),
        None,
    ));
    let deadline = prepared
        .timeout_s
        .map(|s| Instant::now() + std::time::Duration::from_secs(s));
    let make = {
        let prepared = Arc::clone(prepared);
        let program = Arc::clone(&program.prepared);
        let tasks = tasks.clone();
        Arc::new(move |live: &LiveRun<'_>| {
            let stopped = if prepared.run.suite.cancelled.load(Ordering::SeqCst)
                || deadline.is_some_and(|d| Instant::now() >= d)
            {
                Some("the suite was cancelled".to_string())
            } else {
                match prepared.gate.check(&prepared.model.spec) {
                    BudgetVerdict::Go => None,
                    BudgetVerdict::Blocked(why) | BudgetVerdict::Ask { message: why, .. } => {
                        Some(why)
                    }
                }
            };
            if let Some(why) = stopped {
                let left = unstarted(&tasks, live.suite.runs, &live.task.id, live.index);
                return Err(format!("{why}; runs not started: {}", left.join(", ")));
            }
            let task = live.task;
            let testing = TestingHost::new(
                &program,
                "turn",
                live.scope.clone(),
                live.seed,
                TestFiles::None,
                false,
            )
            .headless(HeadlessTask {
                id: task.id.clone(),
                text: task.text.clone(),
                raw: task.raw.clone(),
                fixtures: task.fixtures.clone(),
            });
            let mut config = HostConfig::new(runtime.clone(), live.scope.clone());
            config.root = "turn".to_string();
            config.headless = true;
            let entry = |name: &str, id: Option<&str>| {
                let mut model = prepared.model.clone();
                if let Some(id) = id {
                    model.model = id.to_string();
                }
                ModelEntry::new(name, model, Arc::clone(&model_runtime), prepared.card)
            };
            config.models = vec![entry("default", None)];
            let mut aliases = BTreeMap::from([("princeps".to_string(), "default".to_string())]);
            for (name, id) in &prepared.aliases {
                let target = match id {
                    Some(id) => {
                        config.models.push(entry(name, Some(id)));
                        name.clone()
                    }
                    None => "default".to_string(),
                };
                aliases.insert(name.clone(), target);
            }
            config.aliases = aliases;
            config.gate = Some(Arc::clone(&prepared.gate) as Arc<dyn BudgetGate>);
            config.suite_task = Some(Arc::new(testing));
            let host = RatioHost::new(config);
            host.load(&program);
            host.new_turn();
            host.seed_turn(live.seed);
            host.start_entry(live.origin.clone());
            Ok(LiveHost::new(host))
        })
    };
    let report = run(
        &program.prepared,
        &program.name,
        package_hash(&program.hash),
        &files.suite,
        &files.tasks,
        scorer.as_ref(),
        &RunHost::Live {
            make,
            keep: files.keep_tapes.is_some(),
        },
    )?;
    if let Some(folder) = &files.keep_tapes {
        keep_tapes(folder, &report)?;
    }
    let text = report.to_json(files.walls);
    let (comparison, error) = match &files.baseline {
        None => (None, None),
        Some(baseline) => match Summary::parse(baseline)
            .and_then(|base| compare(&base, &Summary::parse(&report.to_json(true))?))
        {
            Ok(comparison) => (Some(comparison.to_json()), None),
            Err(error) => (None, Some(error)),
        },
    };
    Ok(json!({ "report": text, "comparison": comparison, "error": error }))
}

/// Writes each run's tape as `<task number>-<task id>-<run>.tape`, never over a file.
fn keep_tapes(folder: &Path, report: &SuiteReport) -> Result<(), String> {
    use std::io::Write;
    std::fs::create_dir_all(folder).map_err(|e| format!("the tapes folder: {e}"))?;
    for (number, task) in report.tasks.iter().enumerate() {
        for ran in &task.runs {
            let Some(tape) = &ran.tape else { continue };
            let path = folder.join(tape_name(number, &task.id, ran.index));
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut file| file.write_all(tape.as_bytes()))
                .map_err(|e| format!("the tape {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// A task's id is the task file's own text: only its plain characters reach a file name.
fn tape_name(number: usize, task: &str, run: u32) -> String {
    let id: String = task
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{number:03}-{id}-{run}.tape")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("suite.json"),
            r#"{"suite":"s","entry":"turn","tasks":"t.jsonl","runs":2,"scorer":"self","pass_at":0.5}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("t.jsonl"),
            "{\"id\":\"b\",\"text\":\"two\"}\n{\"id\":\"a\",\"text\":\"one\"}\n",
        )
        .unwrap();
        let suite = dir.path().join("suite.json").display().to_string();
        (dir, suite)
    }

    #[test]
    fn unreadable_files_refuse_before_a_run() {
        let (dir, suite) = folder();
        assert!(Files::load(&suite, None, None, false, "std:default").is_ok());
        let missing = dir.path().join("none.json").display().to_string();
        assert!(Files::load(&missing, None, None, false, "std:default").is_err());
        assert!(Files::load(&suite, Some(&missing), None, false, "std:default").is_err());
        assert!(Files::load(&suite, None, Some("relative"), false, "std:default").is_err());
        std::fs::remove_file(dir.path().join("t.jsonl")).unwrap();
        assert!(Files::load(&suite, None, None, false, "std:default").is_err());
    }

    #[test]
    fn a_stopped_suite_names_what_it_did_not_start_in_task_order() {
        let (_dir, suite) = folder();
        let files = Files::load(&suite, None, None, false, "std:default").unwrap();
        let tasks = parse_tasks(&files.tasks).unwrap();
        assert_eq!(unstarted(&tasks, 2, "a", 1), ["a#1", "b#0", "b#1"]);
    }

    #[test]
    fn a_task_id_cannot_leave_the_tapes_folder() {
        assert_eq!(tape_name(0, "../../x", 1), "000-______x-1.tape");
    }

    #[test]
    fn only_a_suite_evaluation_answers_with_a_suite_reply() {
        let slot = Slot::default();
        assert_eq!(slot.reply(), None);
        slot.active.store(true, Ordering::SeqCst);
        assert_eq!(slot.reply(), Some(None));
        slot.finish(json!({"report": "{}"}));
        assert_eq!(slot.reply().unwrap().unwrap()["suite"]["report"], "{}");
    }
}
