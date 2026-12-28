//! Evaluating a candidate harness change against its pinned suite, and the record of it
//! (docs/03-agent-engine.md#evaluating-a-candidate).
//!
//! The evaluator decides; a [`CaseRunner`] runs one case in a fresh eval session. The record
//! keeps no case text, no output and no tape: only what passed and what it cost.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use imperium_config::Paths;
use imperium_engine::ratio::CandidateDisk;
use imperium_protocol::methods::HarnessScore;
use serde::{Deserialize, Serialize};

use super::suite::{Case, Grader, Split, Suite, sha256};

/// Which harness a case runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    Baseline,
    Candidate,
}

/// What one case of one arm did.
#[derive(Debug, Clone, Default)]
pub struct CaseRun {
    pub output: String,
    /// The judge's verdict, when the suite names a judge.
    pub judged: Option<bool>,
    pub tokens: u64,
    pub wall_ms: u64,
    pub steps: u64,
}

/// What the candidate changes, as the behavioral diff and the built-in canary say.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Change {
    pub canary_passed: bool,
    pub behavior_diff: Vec<String>,
    pub protected_touched: Vec<String>,
    /// Tools and effects the candidate has and the baseline does not.
    pub added_effects: Vec<String>,
    /// Changes the suite does not cover: shown for the user's decision.
    pub uncovered: Vec<String>,
    /// The proposal that was evaluated: its base hashes and values, so that a candidate whose
    /// text changed afterwards is refused. Older evidence has none.
    #[serde(default)]
    pub proposal_sha256: String,
}

/// Runs cases. Every call is a fresh session of the eval kind.
pub trait CaseRunner {
    /// Whether a throwaway sandbox can be made for a task that writes.
    fn sandbox_ready(&self) -> bool;
    /// Whether the model is hosted: held-out text leaves the machine.
    fn hosted(&self) -> bool;
    fn change(&mut self) -> Change;
    /// Runs one case. Whatever the session keeps (package state, caches, memos, journals,
    /// tapes) goes under `scratch`, which is removed when the call returns.
    ///
    /// # Errors
    ///
    /// A case that could not be run; the evaluation then stops.
    fn run(
        &mut self,
        arm: Arm,
        case: &Case,
        judge: Option<&str>,
        seed: u64,
        scratch: &Path,
    ) -> Result<CaseRun, String>;
}

/// One case's result for both arms.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseOutcome {
    pub id: String,
    pub held_out: bool,
    pub baseline_passed: bool,
    pub candidate_passed: bool,
    /// Of both arms together.
    pub tokens: u64,
    pub wall_ms: u64,
    pub steps: u64,
}

/// The evidence of one evaluation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub package: String,
    pub candidate: String,
    pub suite_sha256: String,
    pub seed: u64,
    pub cases: Vec<CaseOutcome>,
    pub baseline: HarnessScore,
    pub result: HarnessScore,
    /// The candidate again, with another seed.
    pub confirm: HarnessScore,
    pub change: Change,
    /// What the proposer predicted: untrusted plain text.
    pub prediction: String,
    pub improved: bool,
    pub tokens: u64,
    pub wall_ms: u64,
    pub steps: u64,
    /// Why it cannot be promoted; empty when it can.
    pub blocked: Vec<String>,
}

/// What a proposer may see: visible cases, and only totals over the held-out ones.
#[derive(Debug, Clone, Serialize)]
pub struct ProposerView {
    pub visible: Vec<CaseOutcome>,
    pub held_out_baseline: HarnessScore,
    pub held_out_candidate: HarnessScore,
}

/// An evaluation that did not finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    pub why: String,
    pub tokens: u64,
}

/// What one evaluation is run with.
#[derive(Debug)]
pub struct Options<'a> {
    pub candidate: &'a str,
    pub suite_sha256: &'a str,
    pub prediction: &'a str,
    pub seed: u64,
    pub token_ceiling: u64,
    pub cancel: &'a AtomicBool,
}

/// What a session nobody attends may do with candidates: propose and evaluate, never promote,
/// canary, persist or trial a branch.
#[must_use]
pub fn unattended_may(operation: &str) -> bool {
    matches!(operation, "propose" | "evaluate")
}

/// The 95 % Wilson interval of `passed` out of `cases`.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn score(passed: u64, cases: u64) -> HarnessScore {
    let (mut low, mut high) = (0.0, 1.0);
    if cases > 0 {
        let (n, p, z) = (cases as f64, passed as f64 / cases as f64, 1.96_f64);
        let scale = 1.0 + z * z / n;
        let centre = (p + z * z / (2.0 * n)) / scale;
        let half = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / scale;
        (low, high) = ((centre - half).max(0.0), (centre + half).min(1.0));
    }
    HarnessScore {
        passed,
        cases,
        low_permille: (low * 1000.0).floor() as u64,
        high_permille: (high * 1000.0).ceil() as u64,
    }
}

fn passes(suite: &Suite, case: &Case, run: &CaseRun) -> bool {
    let graded = match case.grader {
        Grader::Exact => run.output.trim() == case.expect.trim(),
        Grader::Contains => run.output.contains(&case.expect),
    };
    // A named judge that gave no verdict fails the case.
    graded && (suite.judge.is_none() || run.judged == Some(true))
}

fn runs_dir(paths: &Paths) -> PathBuf {
    paths
        .data_dir()
        .join(crate::state::protect::HARNESS_CANDIDATES_DIR)
        .join("runs")
}

/// Removes what evaluations a crash interrupted left behind. Called when the daemon starts.
pub fn sweep_runs(paths: &Paths) {
    let _ = std::fs::remove_dir_all(runs_dir(paths));
}

/// The folder of one case's session, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(paths: &Paths) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = runs_dir(paths).join(format!("{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|e| format!("cannot make a run folder: {e}"))?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Meter<'a> {
    paths: &'a Paths,
    options: &'a Options<'a>,
    tokens: u64,
}

impl Meter<'_> {
    fn run(
        &mut self,
        suite: &Suite,
        runner: &mut dyn CaseRunner,
        arm: Arm,
        case: &Case,
        seed: u64,
    ) -> Result<(bool, CaseRun), Stopped> {
        let stopped = |why: String, tokens| Stopped { why, tokens };
        if self.options.cancel.load(Ordering::Relaxed) {
            return Err(stopped("cancelled".into(), self.tokens));
        }
        let ceiling = self.options.token_ceiling;
        if self.tokens >= ceiling {
            return Err(stopped(
                format!("token ceiling of {ceiling} reached"),
                self.tokens,
            ));
        }
        let scratch = Scratch::new(self.paths).map_err(|why| stopped(why, self.tokens))?;
        let run = runner
            .run(arm, case, suite.judge.as_deref(), seed, &scratch.0)
            .map_err(|why| stopped(why, self.tokens))?;
        self.tokens = self.tokens.saturating_add(run.tokens);
        if self.tokens > ceiling {
            return Err(stopped(
                format!("token ceiling of {ceiling} reached"),
                self.tokens,
            ));
        }
        Ok((passes(suite, case, &run), run))
    }
}

/// Runs the candidate and the baseline over every case, then the candidate again with a new
/// seed, and says what stands in the way of a promotion.
///
/// # Errors
///
/// A write task without a sandbox, held-out text a hosted model may not have, a case that could
/// not run, cancellation or the token ceiling. Nothing is evidence then.
pub fn evaluate(
    paths: &Paths,
    suite: &Suite,
    runner: &mut dyn CaseRunner,
    options: &Options<'_>,
) -> Result<Record, Stopped> {
    let refuse = |why: &str| Stopped {
        why: why.into(),
        tokens: 0,
    };
    if suite.cases.iter().any(|c| c.write) && !runner.sandbox_ready() {
        return Err(refuse(
            "the suite has write tasks and no throwaway sandbox can be made",
        ));
    }
    if runner.hosted() && !suite.hosted && suite.count(Split::HeldOut) > 0 {
        return Err(refuse(
            "the suite does not let held-out text go to a hosted model",
        ));
    }
    let change = runner.change();
    let mut meter = Meter {
        paths,
        options,
        tokens: 0,
    };
    let mut cases = Vec::with_capacity(suite.cases.len());
    for case in &suite.cases {
        let (baseline_passed, a) = meter.run(suite, runner, Arm::Baseline, case, options.seed)?;
        let (candidate_passed, b) = meter.run(suite, runner, Arm::Candidate, case, options.seed)?;
        cases.push(CaseOutcome {
            id: case.id.clone(),
            held_out: case.split == Split::HeldOut,
            baseline_passed,
            candidate_passed,
            tokens: a.tokens.saturating_add(b.tokens),
            wall_ms: a.wall_ms.saturating_add(b.wall_ms),
            steps: a.steps.saturating_add(b.steps),
        });
    }
    let mut again = 0;
    for case in &suite.cases {
        let seed = options.seed.wrapping_add(1);
        again += u64::from(meter.run(suite, runner, Arm::Candidate, case, seed)?.0);
    }
    let total = cases.len() as u64;
    let baseline = score(
        cases.iter().filter(|c| c.baseline_passed).count() as u64,
        total,
    );
    let result = score(
        cases.iter().filter(|c| c.candidate_passed).count() as u64,
        total,
    );
    let confirm = score(again, total);
    let mut blocked = Vec::new();
    if !change.canary_passed {
        blocked.push("the built-in canary did not pass".to_owned());
    }
    if !change.protected_touched.is_empty() {
        blocked.push("it touches a protected region".to_owned());
    }
    if !change.added_effects.is_empty() {
        blocked.push("it adds a tool or an effect".to_owned());
    }
    let permille = (again * 1000).checked_div(total).unwrap_or(0);
    if permille < result.low_permille || permille > result.high_permille {
        blocked.push("a second run with another seed disagrees".to_owned());
    }
    Ok(Record {
        package: suite.package.clone(),
        candidate: options.candidate.to_owned(),
        suite_sha256: options.suite_sha256.to_owned(),
        seed: options.seed,
        wall_ms: cases.iter().map(|c| c.wall_ms).sum(),
        steps: cases.iter().map(|c| c.steps).sum(),
        improved: result.passed > baseline.passed,
        tokens: meter.tokens,
        cases,
        baseline,
        result,
        confirm,
        change,
        prediction: options.prediction.to_owned(),
        blocked,
    })
}

impl Record {
    /// The digest a promotion names.
    #[must_use]
    pub fn digest(&self) -> String {
        sha256(&serde_json::to_vec(self).unwrap_or_default())
    }

    /// The score of one side of the split, for one arm.
    #[must_use]
    pub fn split_score(&self, held_out: bool, arm: Arm) -> HarnessScore {
        let side = self.cases.iter().filter(|c| c.held_out == held_out);
        let passed = side
            .clone()
            .filter(|c| match arm {
                Arm::Baseline => c.baseline_passed,
                Arm::Candidate => c.candidate_passed,
            })
            .count();
        score(passed as u64, side.count() as u64)
    }

    #[must_use]
    pub fn proposer_view(&self) -> ProposerView {
        ProposerView {
            visible: self.cases.iter().filter(|c| !c.held_out).cloned().collect(),
            held_out_baseline: self.split_score(true, Arm::Baseline),
            held_out_candidate: self.split_score(true, Arm::Candidate),
        }
    }

    /// Held-in and held-out scores, one line each.
    #[must_use]
    pub fn report(&self) -> String {
        [("held-in", false), ("held-out", true)]
            .map(|(name, held_out)| {
                let line = |s: HarnessScore| {
                    format!(
                        "{}/{} ({}-{} per mille)",
                        s.passed, s.cases, s.low_permille, s.high_permille
                    )
                };
                format!(
                    "{name}: baseline {}, candidate {}",
                    line(self.split_score(held_out, Arm::Baseline)),
                    line(self.split_score(held_out, Arm::Candidate))
                )
            })
            .join("\n")
    }

    /// Keeps the record with the environment's candidates.
    ///
    /// # Errors
    ///
    /// When it cannot be written.
    pub fn store(&self, paths: &Paths, environment_id: Option<&str>) -> Result<(), String> {
        let data = serde_json::to_value(self).map_err(|e| e.to_string())?;
        CandidateDisk::new(crate::state::protect::candidates_dir(paths, environment_id))
            .add_evidence(&self.package, data)
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers "yes" to every case unless told otherwise, and leaves state behind.
    #[derive(Default)]
    struct Scripted {
        sandbox: bool,
        hosted: bool,
        fails_on_seed: Option<u64>,
        added: Vec<String>,
        scratches: Vec<PathBuf>,
    }

    impl CaseRunner for Scripted {
        fn sandbox_ready(&self) -> bool {
            self.sandbox
        }
        fn hosted(&self) -> bool {
            self.hosted
        }
        fn change(&mut self) -> Change {
            Change {
                canary_passed: true,
                added_effects: self.added.clone(),
                ..Change::default()
            }
        }
        fn run(
            &mut self,
            arm: Arm,
            case: &Case,
            _: Option<&str>,
            seed: u64,
            scratch: &Path,
        ) -> Result<CaseRun, String> {
            std::fs::write(scratch.join("state"), &case.text).unwrap();
            self.scratches.push(scratch.to_owned());
            let wrong = self.fails_on_seed == Some(seed)
                || (arm == Arm::Baseline && case.split == Split::HeldOut);
            Ok(CaseRun {
                output: if wrong { "no" } else { "yes" }.into(),
                tokens: 10,
                steps: 1,
                ..CaseRun::default()
            })
        }
    }

    fn suite(write: bool) -> Suite {
        Suite {
            package: "user:p".into(),
            entry: "main".into(),
            judge: None,
            hosted: false,
            cases: (0..10)
                .map(|n| Case {
                    id: format!("c{n}"),
                    text: format!("question {n}"),
                    split: if n < 7 {
                        Split::Visible
                    } else {
                        Split::HeldOut
                    },
                    grader: Grader::Exact,
                    expect: "yes".into(),
                    write,
                })
                .collect(),
        }
    }

    fn run(
        write: bool,
        runner: &mut Scripted,
        ceiling: u64,
        cancel: bool,
    ) -> Result<Record, Stopped> {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::in_one_folder(home.path());
        let cancel = AtomicBool::new(cancel);
        let options = Options {
            candidate: "c1",
            suite_sha256: "s",
            prediction: "better",
            seed: 1,
            token_ceiling: ceiling,
            cancel: &cancel,
        };
        evaluate(&paths, &suite(write), runner, &options)
    }

    #[test]
    fn scores_both_splits_and_keeps_no_session_state_or_held_out_detail() {
        let mut runner = Scripted::default();
        let record = run(false, &mut runner, 10_000, false).unwrap();
        assert!(record.blocked.is_empty() && record.improved);
        assert_eq!((record.tokens, record.cases.len()), (300, 10));
        assert!(record.report().contains("held-out: baseline 0/3"));
        assert!(runner.scratches.iter().all(|path| !path.exists()));
        let kept = serde_json::to_string(&record).unwrap();
        assert!(!kept.contains("question"));
        let view = serde_json::to_string(&record.proposer_view()).unwrap();
        assert!(view.contains("c0") && !view.contains("c8"));
    }

    #[test]
    fn a_disagreeing_second_seed_and_an_added_effect_block() {
        let mut runner = Scripted {
            fails_on_seed: Some(2),
            added: vec!["run_command".into()],
            ..Scripted::default()
        };
        let record = run(false, &mut runner, 10_000, false).unwrap();
        assert_eq!(record.blocked.len(), 2, "{:?}", record.blocked);
    }

    #[test]
    fn refusals_the_ceiling_and_cancellation_stop_it() {
        let mut runner = Scripted::default();
        assert_eq!(run(true, &mut runner, 10_000, false).unwrap_err().tokens, 0);
        runner.sandbox = true;
        assert!(run(true, &mut runner, 10_000, false).is_ok());
        runner.hosted = true;
        assert!(run(false, &mut runner, 10_000, false).is_err());
        runner.hosted = false;
        assert_eq!(run(false, &mut runner, 25, false).unwrap_err().tokens, 30);
        assert_eq!(
            run(false, &mut runner, 25, true).unwrap_err().why,
            "cancelled"
        );
    }

    #[test]
    fn held_out_cases_go_to_a_hosted_model_only_when_the_suite_says_so() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::in_one_folder(home.path());
        let cancel = AtomicBool::new(false);
        let options = Options {
            candidate: "c1",
            suite_sha256: "s",
            prediction: "better",
            seed: 1,
            token_ceiling: 10_000,
            cancel: &cancel,
        };
        for allowed in [false, true] {
            let mut suite = suite(false);
            suite.hosted = allowed;
            let mut runner = Scripted {
                hosted: true,
                ..Scripted::default()
            };
            let result = evaluate(&paths, &suite, &mut runner, &options);
            assert_eq!(result.is_ok(), allowed);
        }
    }

    #[test]
    fn an_unattended_session_only_proposes_and_evaluates() {
        assert!(unattended_may("evaluate"));
        assert!(
            !["promote", "canary", "persist", "branch_trial"]
                .into_iter()
                .any(unattended_may)
        );
    }
}
