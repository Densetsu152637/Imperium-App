//! The tuning search for a local model: measure the model under different server settings and
//! keep the fastest one that stays inside the planner's memory budget.
//!
//! The model is run by a [`TuningBackend`], so the search itself is plain logic. A run is bounded
//! in time, can be cancelled, stops on the first out-of-memory and always ends by restoring the
//! configuration it started from. What it finds is kept by [`profile::ProfileStore`].

pub mod profile;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::planner::{Budget, Placement};
use crate::speculative;

/// Prompt tokens of the reference workload that compares two measurements.
pub const WORKLOAD_PROMPT_TOKENS: f64 = 2_000.0;
/// Generated tokens of the reference workload.
pub const WORKLOAD_GENERATION_TOKENS: f64 = 500.0;
/// How much slower a longer context may be and still be preferred, and how much faster a shorter
/// one must be to replace it.
pub const CONTEXT_SPEED_TOLERANCE: f64 = 0.05;
/// Most percentage points a quantised KV cache may lose on the fixed prompt set.
pub const MAX_SCORE_DROP_POINTS: f64 = 1.0;
/// Longest a run may be asked to take.
pub const MAX_TIME_LIMIT: Duration = Duration::from_secs(24 * 60 * 60);
/// Longest restoring the previous configuration may take.
pub const RESTORE_TIME_LIMIT: Duration = Duration::from_secs(10 * 60);
/// Most passes over the settings before the search ends.
const MAX_PASSES: usize = 3;
/// The KV cache type the quantised ones are scored against.
const REFERENCE_CACHE_TYPE: &str = "f16";

/// One configuration of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunedSettings {
    /// The expert split: layers whose experts stay in RAM (`--n-cpu-moe`).
    pub cpu_moe_layers: u32,
    /// CPU threads (`--threads`); 0 keeps the runtime's default.
    pub threads: u32,
    /// `--batch-size`; 0 keeps the runtime's default.
    pub batch_size: u32,
    /// `--ubatch-size`; 0 keeps the runtime's default.
    pub ubatch_size: u32,
    pub flash_attn: bool,
    /// The type of both the K and the V cache.
    pub cache_type: String,
    /// Context length in tokens.
    pub context: u32,
    /// Whether the weights are memory-mapped.
    pub mmap: bool,
    /// The id of the draft model used for speculative decoding.
    pub draft: Option<String>,
    /// What the user held during the run that found these settings. Those values are theirs and
    /// not the search's, so a profile does not apply them once the user removes them.
    #[serde(default)]
    pub held: UserSet,
}

impl TunedSettings {
    /// These settings as the result of a run in which the user held `user`.
    fn found_holding(mut self, user: UserSet) -> Self {
        // Neither was chosen by the search: the cache is unscored and the draft may be slower.
        if user.cache_type_k || user.cache_type_v {
            self.cache_type = REFERENCE_CACHE_TYPE.to_string();
        }
        if user.draft {
            self.draft = None;
        }
        self.held = user;
        self
    }
}

/// The values tried for each setting. An empty list leaves the setting as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchSpace {
    pub cpu_moe_layers: Vec<u32>,
    pub threads: Vec<u32>,
    /// Pairs of batch and micro-batch size.
    pub batch_sizes: Vec<(u32, u32)>,
    pub flash_attn: Vec<bool>,
    pub cache_types: Vec<String>,
    pub contexts: Vec<u32>,
    pub mmap: Vec<bool>,
    /// A draft model to try; it stays on only when it raises net speed.
    pub draft: Option<String>,
}

/// The settings the user set themselves, which tuning neither searches nor overrides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSet {
    pub cpu_moe_layers: bool,
    pub threads: bool,
    pub batch_size: bool,
    pub ubatch_size: bool,
    pub flash_attn: bool,
    pub cache_type_k: bool,
    pub cache_type_v: bool,
    pub context: bool,
    pub mmap: bool,
    pub draft: bool,
}

impl UserSet {
    /// What either `self` or `other` holds.
    pub fn or(self, other: UserSet) -> UserSet {
        UserSet {
            cpu_moe_layers: self.cpu_moe_layers || other.cpu_moe_layers,
            threads: self.threads || other.threads,
            batch_size: self.batch_size || other.batch_size,
            ubatch_size: self.ubatch_size || other.ubatch_size,
            flash_attn: self.flash_attn || other.flash_attn,
            cache_type_k: self.cache_type_k || other.cache_type_k,
            cache_type_v: self.cache_type_v || other.cache_type_v,
            context: self.context || other.context,
            mmap: self.mmap || other.mmap,
            draft: self.draft || other.draft,
        }
    }
}

impl SearchSpace {
    /// The space without the settings the user set.
    pub fn holding(mut self, user: UserSet) -> Self {
        if user.cpu_moe_layers {
            self.cpu_moe_layers.clear();
        }
        if user.threads {
            self.threads.clear();
        }
        if user.batch_size || user.ubatch_size {
            self.batch_sizes.clear();
        }
        if user.flash_attn {
            self.flash_attn.clear();
        }
        if user.cache_type_k || user.cache_type_v {
            self.cache_types.clear();
        }
        if user.context {
            self.contexts.clear();
        }
        if user.mmap {
            self.mmap.clear();
        }
        self
    }

    /// The configurations that differ from `base` in one setting, one list per setting.
    fn neighbours(&self, base: &TunedSettings, dimension: usize) -> Vec<TunedSettings> {
        match dimension {
            0 => self
                .cpu_moe_layers
                .iter()
                .map(|v| varied(base, |s| s.cpu_moe_layers = *v))
                .collect(),
            1 => self
                .threads
                .iter()
                .map(|v| varied(base, |s| s.threads = *v))
                .collect(),
            2 => self
                .batch_sizes
                .iter()
                .map(|(batch, ubatch)| {
                    varied(base, |s| {
                        s.batch_size = *batch;
                        s.ubatch_size = *ubatch;
                    })
                })
                .collect(),
            3 => self
                .flash_attn
                .iter()
                .map(|v| varied(base, |s| s.flash_attn = *v))
                .collect(),
            4 => self
                .cache_types
                .iter()
                .map(|v| varied(base, |s| s.cache_type.clone_from(v)))
                .collect(),
            5 => self
                .contexts
                .iter()
                .map(|v| varied(base, |s| s.context = *v))
                .collect(),
            _ => self
                .mmap
                .iter()
                .map(|v| varied(base, |s| s.mmap = *v))
                .collect(),
        }
    }
}

fn varied(base: &TunedSettings, change: impl FnOnce(&mut TunedSettings)) -> TunedSettings {
    let mut settings = base.clone();
    change(&mut settings);
    settings
}

/// The number of settings [`SearchSpace::neighbours`] walks.
const DIMENSIONS: usize = 7;

/// What one configuration measured.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub prompt_tokens_per_s: f64,
    pub generation_tokens_per_s: f64,
    pub gpu_percent: f64,
    pub cpu_percent: f64,
    pub peak_ram_bytes: u64,
    pub peak_vram_bytes: u64,
}

impl Measurement {
    /// Seconds the reference workload takes; `None` when a speed is not a positive number.
    pub fn workload_seconds(&self) -> Option<f64> {
        let usable = |speed: f64| speed.is_finite() && speed > 0.0;
        (usable(self.prompt_tokens_per_s) && usable(self.generation_tokens_per_s)).then_some({
            WORKLOAD_PROMPT_TOKENS / self.prompt_tokens_per_s
                + WORKLOAD_GENERATION_TOKENS / self.generation_tokens_per_s
        })
    }
}

/// Why the backend could not do a step.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrialError {
    #[error("out of memory")]
    OutOfMemory,
    #[error("{0}")]
    Failed(String),
}

pub type TuningFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, TrialError>> + Send + 'a>>;

/// Runs a model for the search. A cancelled or timed-out run drops the future it was waiting
/// on, and restores with `apply` afterwards, so both must leave the backend usable.
pub trait TuningBackend: Send {
    /// The configuration in use now, which the run restores when it ends.
    fn current(&self) -> TunedSettings;

    /// Loads the model with `settings`.
    fn apply<'a>(&'a mut self, settings: &'a TunedSettings) -> TuningFuture<'a, ()>;

    /// Measures the loaded configuration.
    fn measure(&mut self) -> TuningFuture<'_, Measurement>;

    /// The loaded configuration's score on the fixed prompt set, in percent (0 to 100).
    fn score(&mut self) -> TuningFuture<'_, f64>;
}

/// Why a configuration was not kept.
#[derive(Debug, Clone, PartialEq)]
pub enum Rejection {
    /// The planner cannot place it inside the budget, so it was never loaded.
    OverPlan,
    /// It was measured using more memory than the budget.
    OverBudget(Measurement),
    OutOfMemory,
    /// A quantised KV cache needs flash attention.
    NeedsFlashAttention,
    /// There is no full-precision score to compare a quantised KV cache with.
    NoReferenceScore,
    /// The quantised KV cache lost too much on the fixed prompt set.
    ScoreDropped {
        reference: f64,
        score: f64,
    },
    /// A measured speed was not a positive number.
    BadMeasurement,
    Failed(String),
}

/// One configuration the run looked at.
#[derive(Debug, Clone, PartialEq)]
pub struct Trial {
    pub settings: TunedSettings,
    pub outcome: Result<Measurement, Rejection>,
}

/// Why the run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    Completed,
    TimedOut,
    Cancelled,
    OutOfMemory,
    OverBudget,
}

/// What became of the draft model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DraftVerdict {
    #[default]
    NotTried,
    /// It raises net speed.
    Faster,
    /// It does not raise net speed. A profile leaves it off; one the user configured stays.
    Slower,
}

/// The result of a run.
#[derive(Debug, Clone, PartialEq)]
pub struct TuningReport {
    pub trials: Vec<Trial>,
    /// The best configuration that was measured inside the budget.
    pub best: Option<(TunedSettings, Measurement)>,
    pub stopped: Stopped,
    pub draft: DraftVerdict,
    /// Whether the configuration from before the run is in use again.
    pub restored: Result<(), String>,
}

/// What a run may do.
#[derive(Debug, Clone)]
pub struct TuningRequest {
    pub space: SearchSpace,
    pub user: UserSet,
    /// The planner's memory budget, which no trial may exceed.
    pub budget: Budget,
    pub time_limit: Duration,
}

/// Searches `request.space`, one setting at a time from the current configuration. `plan` is the
/// planner's placement of a configuration (see [`crate::planner::tuned_placement`]); one it
/// cannot place is never loaded. Sending `true` on `cancel`, or dropping its sender, ends the
/// run.
pub async fn tune<B: TuningBackend + ?Sized>(
    backend: &mut B,
    request: TuningRequest,
    plan: impl Fn(&TunedSettings) -> Option<Placement> + Send + Sync,
    cancel: watch::Receiver<bool>,
) -> TuningReport {
    let previous = backend.current();
    let mut search = Search {
        previous: TunedSettings {
            held: UserSet::default(),
            ..previous.clone()
        },
        user: request.user,
        budget: request.budget,
        plan: &plan,
        deadline: Instant::now() + request.time_limit.min(MAX_TIME_LIMIT),
        cancel,
        trials: Vec::new(),
        best: None,
        reference: None,
        draft: DraftVerdict::NotTried,
    };
    let space = request.space.holding(request.user);
    let stopped = match search.run(backend, &space).await {
        Ok(()) => Stopped::Completed,
        Err(stopped) => stopped,
    };
    let restored = match tokio::time::timeout(RESTORE_TIME_LIMIT, backend.apply(&previous)).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_) => Err("restoring the previous configuration timed out".to_string()),
    };
    TuningReport {
        trials: search.trials,
        best: search
            .best
            .map(|(settings, measured)| (settings.found_holding(search.user), measured)),
        stopped,
        draft: search.draft,
        restored,
    }
}

/// Runs one backend step unless the run is cancelled or out of time first.
async fn bounded<T>(
    deadline: Instant,
    cancel: &mut watch::Receiver<bool>,
    work: TuningFuture<'_, T>,
) -> Result<Result<T, TrialError>, Stopped> {
    tokio::select! {
        biased;
        _ = cancel.wait_for(|cancelled| *cancelled) => Err(Stopped::Cancelled),
        _ = tokio::time::sleep_until(deadline) => Err(Stopped::TimedOut),
        result = work => Ok(result),
    }
}

fn within(budget: Budget, vram_bytes: u64, ram_bytes: u64) -> bool {
    if budget.unified {
        vram_bytes.saturating_add(ram_bytes) <= budget.ram_bytes
    } else {
        vram_bytes <= budget.vram_bytes && ram_bytes <= budget.ram_bytes
    }
}

pub(crate) fn quantised(cache_type: &str) -> bool {
    !matches!(cache_type, "f32" | "f16" | "bf16")
}

/// Whether `candidate` replaces `best`.
fn better(candidate: (&TunedSettings, &Measurement), best: (&TunedSettings, &Measurement)) -> bool {
    let (Some(new), Some(old)) = (candidate.1.workload_seconds(), best.1.workload_seconds()) else {
        return false;
    };
    match candidate.0.context.cmp(&best.0.context) {
        std::cmp::Ordering::Greater => new <= old * (1.0 + CONTEXT_SPEED_TOLERANCE),
        std::cmp::Ordering::Less => new * (1.0 + CONTEXT_SPEED_TOLERANCE) < old,
        std::cmp::Ordering::Equal => new < old,
    }
}

struct Search<'p> {
    previous: TunedSettings,
    user: UserSet,
    budget: Budget,
    plan: &'p (dyn Fn(&TunedSettings) -> Option<Placement> + Send + Sync),
    deadline: Instant,
    cancel: watch::Receiver<bool>,
    trials: Vec<Trial>,
    best: Option<(TunedSettings, Measurement)>,
    /// The full-precision score, once asked for; the inner `None` when it could not be had.
    reference: Option<Option<f64>>,
    draft: DraftVerdict,
}

impl Search<'_> {
    async fn run<B: TuningBackend + ?Sized>(
        &mut self,
        backend: &mut B,
        space: &SearchSpace,
    ) -> Result<(), Stopped> {
        let start = self.previous.clone();
        self.consider(backend, start.clone()).await?;
        for _ in 0..MAX_PASSES {
            let tried = self.trials.len();
            for dimension in 0..DIMENSIONS {
                let base = self
                    .best
                    .as_ref()
                    .map_or_else(|| start.clone(), |(settings, _)| settings.clone());
                for candidate in space.neighbours(&base, dimension) {
                    self.consider(backend, candidate).await?;
                }
            }
            if self.trials.len() == tried {
                break;
            }
        }
        if let Some(draft) = &space.draft {
            self.try_draft(backend, draft).await?;
        }
        Ok(())
    }

    async fn consider<B: TuningBackend + ?Sized>(
        &mut self,
        backend: &mut B,
        settings: TunedSettings,
    ) -> Result<(), Stopped> {
        let Some(measured) = self.measured(backend, &settings).await? else {
            return Ok(());
        };
        let replaces = self
            .best
            .as_ref()
            .is_none_or(|(best, old)| better((&settings, &measured), (best, old)));
        if replaces {
            self.best = Some((settings, measured));
        }
        Ok(())
    }

    /// The draft is compared with the best configuration with and without it.
    async fn try_draft<B: TuningBackend + ?Sized>(
        &mut self,
        backend: &mut B,
        draft: &str,
    ) -> Result<(), Stopped> {
        let Some((base, _)) = self.best.clone() else {
            return Ok(());
        };
        let without = TunedSettings {
            draft: None,
            ..base.clone()
        };
        let with = TunedSettings {
            draft: Some(draft.to_string()),
            ..base
        };
        let plain = self.measured(backend, &without).await?;
        let drafted = self.measured(backend, &with).await?;
        let Some(plain) = plain else {
            return Ok(());
        };
        let pays = drafted.is_some_and(|drafted| {
            speculative::draft_pays(plain.workload_seconds(), drafted.workload_seconds())
        });
        self.draft = if pays {
            DraftVerdict::Faster
        } else {
            DraftVerdict::Slower
        };
        // A draft the user configured is theirs to turn off.
        if !self.user.draft {
            self.best = match drafted {
                Some(drafted) if pays => Some((with, drafted)),
                _ => Some((without, plain)),
            };
        }
        Ok(())
    }

    /// The measurement of `settings`, loading it unless it was tried already; `None` when it
    /// was rejected.
    async fn measured<B: TuningBackend + ?Sized>(
        &mut self,
        backend: &mut B,
        settings: &TunedSettings,
    ) -> Result<Option<Measurement>, Stopped> {
        if let Some(trial) = self.trials.iter().find(|t| t.settings == *settings) {
            return Ok(trial.outcome.as_ref().ok().copied());
        }
        let outcome = self.trial(backend, settings).await?;
        let stop = match &outcome {
            Err(Rejection::OutOfMemory) => Some(Stopped::OutOfMemory),
            Err(Rejection::OverBudget(_)) => Some(Stopped::OverBudget),
            _ => None,
        };
        let measured = outcome.as_ref().ok().copied();
        self.trials.push(Trial {
            settings: settings.clone(),
            outcome,
        });
        match stop {
            Some(stopped) => Err(stopped),
            None => Ok(measured),
        }
    }

    async fn trial<B: TuningBackend + ?Sized>(
        &mut self,
        backend: &mut B,
        settings: &TunedSettings,
    ) -> Result<Result<Measurement, Rejection>, Stopped> {
        let is_quantised = quantised(&settings.cache_type);
        if is_quantised && !settings.flash_attn {
            return Ok(Err(Rejection::NeedsFlashAttention));
        }
        if !self.plans(settings) {
            return Ok(Err(Rejection::OverPlan));
        }
        // A quantised cache the user chose themselves is not scored: it is not the search's.
        let users_own = (self.user.cache_type_k || self.user.cache_type_v)
            && settings.cache_type == self.previous.cache_type;
        let mut reference = None;
        if is_quantised && !users_own {
            reference = self.reference_score(backend).await?;
            if reference.is_none() {
                return Ok(Err(Rejection::NoReferenceScore));
            }
        }
        let applied = bounded(self.deadline, &mut self.cancel, backend.apply(settings)).await?;
        if let Err(error) = applied {
            return Ok(Err(rejection(error)));
        }
        let measured = match bounded(self.deadline, &mut self.cancel, backend.measure()).await? {
            Ok(measured) => measured,
            Err(error) => return Ok(Err(rejection(error))),
        };
        if !within(
            self.budget,
            measured.peak_vram_bytes,
            measured.peak_ram_bytes,
        ) {
            return Ok(Err(Rejection::OverBudget(measured)));
        }
        if measured.workload_seconds().is_none() {
            return Ok(Err(Rejection::BadMeasurement));
        }
        if let Some(reference) = reference {
            let score = match bounded(self.deadline, &mut self.cancel, backend.score()).await? {
                Ok(score) => score,
                Err(error) => return Ok(Err(rejection(error))),
            };
            // Written so that a score that is not a number is rejected too.
            let kept = score.is_finite() && reference - score <= MAX_SCORE_DROP_POINTS;
            if !kept {
                return Ok(Err(Rejection::ScoreDropped { reference, score }));
            }
        }
        Ok(Ok(measured))
    }

    fn plans(&self, settings: &TunedSettings) -> bool {
        (self.plan)(settings).is_some_and(|p| within(self.budget, p.vram_bytes, p.ram_bytes))
    }

    /// The score of the previous configuration with a full-precision cache.
    async fn reference_score<B: TuningBackend + ?Sized>(
        &mut self,
        backend: &mut B,
    ) -> Result<Option<f64>, Stopped> {
        if let Some(known) = self.reference {
            return Ok(known);
        }
        let settings = TunedSettings {
            cache_type: REFERENCE_CACHE_TYPE.to_string(),
            ..self.previous.clone()
        };
        let mut score = None;
        if self.plans(&settings) {
            let applied =
                bounded(self.deadline, &mut self.cancel, backend.apply(&settings)).await?;
            let measured = match applied {
                Ok(()) => bounded(self.deadline, &mut self.cancel, backend.measure()).await?,
                Err(error) => Err(error),
            };
            let scored = match measured {
                // The full-precision cache is the larger load, so it is held to the budget too.
                Ok(measured)
                    if !within(
                        self.budget,
                        measured.peak_vram_bytes,
                        measured.peak_ram_bytes,
                    ) =>
                {
                    self.trials.push(Trial {
                        settings,
                        outcome: Err(Rejection::OverBudget(measured)),
                    });
                    return Err(Stopped::OverBudget);
                }
                Ok(_) => bounded(self.deadline, &mut self.cancel, backend.score()).await?,
                Err(error) => Err(error),
            };
            match scored {
                Ok(value) => score = value.is_finite().then_some(value),
                Err(TrialError::OutOfMemory) => return Err(Stopped::OutOfMemory),
                Err(TrialError::Failed(_)) => {}
            }
        }
        self.reference = Some(score);
        Ok(score)
    }
}

fn rejection(error: TrialError) -> Rejection {
    match error {
        TrialError::OutOfMemory => Rejection::OutOfMemory,
        TrialError::Failed(message) => Rejection::Failed(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn current() -> TunedSettings {
        TunedSettings {
            cpu_moe_layers: 8,
            threads: 4,
            batch_size: 2048,
            ubatch_size: 512,
            flash_attn: true,
            cache_type: "f16".into(),
            context: 8192,
            mmap: true,
            draft: None,
            held: UserSet::default(),
        }
    }

    struct Fake {
        /// What is loaded before the run.
        start: TunedSettings,
        loaded: TunedSettings,
        applied: Vec<TunedSettings>,
        /// Generation speed of a configuration.
        speed: fn(&TunedSettings) -> f64,
        score: fn(&TunedSettings) -> f64,
        peak_vram: fn(&TunedSettings) -> u64,
        out_of_memory: fn(&TunedSettings) -> bool,
        /// Never finishes measuring.
        hang: bool,
        /// Cancels the run at the first measurement.
        cancel: Option<watch::Sender<bool>>,
    }

    impl Fake {
        fn new() -> Self {
            Fake {
                start: current(),
                loaded: current(),
                applied: Vec::new(),
                speed: |s| f64::from(s.threads) * 10.0,
                score: |_| 80.0,
                peak_vram: |_| GIB,
                out_of_memory: |_| false,
                hang: false,
                cancel: None,
            }
        }
    }

    impl TuningBackend for Fake {
        fn current(&self) -> TunedSettings {
            self.start.clone()
        }

        fn apply<'a>(&'a mut self, settings: &'a TunedSettings) -> TuningFuture<'a, ()> {
            Box::pin(async move {
                self.applied.push(settings.clone());
                if (self.out_of_memory)(settings) {
                    return Err(TrialError::OutOfMemory);
                }
                self.loaded = settings.clone();
                Ok(())
            })
        }

        fn measure(&mut self) -> TuningFuture<'_, Measurement> {
            Box::pin(async move {
                if let Some(cancel) = &self.cancel {
                    let _ = cancel.send(true);
                    std::future::pending::<()>().await;
                }
                if self.hang {
                    std::future::pending::<()>().await;
                }
                Ok(Measurement {
                    prompt_tokens_per_s: 1_000.0,
                    generation_tokens_per_s: (self.speed)(&self.loaded),
                    gpu_percent: 90.0,
                    cpu_percent: 40.0,
                    peak_ram_bytes: GIB,
                    peak_vram_bytes: (self.peak_vram)(&self.loaded),
                })
            })
        }

        fn score(&mut self) -> TuningFuture<'_, f64> {
            Box::pin(async move { Ok((self.score)(&self.loaded)) })
        }
    }

    fn request(space: SearchSpace) -> TuningRequest {
        TuningRequest {
            space,
            user: UserSet::default(),
            budget: Budget {
                vram_bytes: 8 * GIB,
                ram_bytes: 16 * GIB,
                unified: false,
            },
            time_limit: Duration::from_secs(60),
        }
    }

    fn plan(settings: &TunedSettings) -> Option<Placement> {
        // A context over 32k does not fit.
        (settings.context <= 32_768).then_some(Placement {
            gpu_layers: u32::MAX,
            all_layers_on_gpu: true,
            vram_bytes: GIB,
            ram_bytes: GIB,
            required_bytes: 2 * GIB,
            cpu_moe_layers: settings.cpu_moe_layers,
        })
    }

    async fn run(fake: &mut Fake, request: TuningRequest) -> TuningReport {
        let (_sender, cancel) = watch::channel(false);
        tune(fake, request, plan, cancel).await
    }

    fn threads(values: &[u32]) -> SearchSpace {
        SearchSpace {
            threads: values.to_vec(),
            ..SearchSpace::default()
        }
    }

    #[tokio::test]
    async fn the_fastest_setting_wins_and_every_figure_is_recorded() {
        let mut fake = Fake::new();
        let report = run(&mut fake, request(threads(&[2, 8]))).await;
        let (best, measured) = report.best.expect("a best");
        assert_eq!(best.threads, 8);
        assert_eq!(measured.generation_tokens_per_s, 80.0);
        assert_eq!(measured.prompt_tokens_per_s, 1_000.0);
        assert_eq!((measured.gpu_percent, measured.cpu_percent), (90.0, 40.0));
        assert_eq!(
            (measured.peak_ram_bytes, measured.peak_vram_bytes),
            (GIB, GIB)
        );
        assert_eq!(report.trials.len(), 3);
        assert_eq!(report.stopped, Stopped::Completed);
        assert_eq!(report.restored, Ok(()));
        assert_eq!(fake.loaded, current());
    }

    #[tokio::test]
    async fn a_configuration_the_planner_cannot_place_is_never_loaded() {
        let mut fake = Fake::new();
        let space = SearchSpace {
            contexts: vec![65_536],
            ..SearchSpace::default()
        };
        let report = run(&mut fake, request(space)).await;
        assert!(fake.applied.iter().all(|s| s.context <= 32_768));
        assert_eq!(report.trials[1].outcome, Err(Rejection::OverPlan));
    }

    #[tokio::test]
    async fn out_of_memory_stops_the_run_and_restores() {
        let mut fake = Fake::new();
        fake.out_of_memory = |s| s.threads == 6;
        let report = run(&mut fake, request(threads(&[6, 16]))).await;
        assert_eq!(report.stopped, Stopped::OutOfMemory);
        assert!(fake.applied.iter().all(|s| s.threads != 16));
        assert_eq!(fake.applied.last(), Some(&current()));
        assert_eq!(report.restored, Ok(()));
    }

    #[tokio::test]
    async fn a_measured_peak_over_the_budget_stops_the_run() {
        let mut fake = Fake::new();
        fake.peak_vram = |s| if s.threads == 6 { 9 * GIB } else { GIB };
        let report = run(&mut fake, request(threads(&[6, 16]))).await;
        assert_eq!(report.stopped, Stopped::OverBudget);
        assert_eq!(report.best.map(|(s, _)| s.threads), Some(4));
        assert_eq!(fake.loaded, current());
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_ends_at_its_time_limit() {
        let mut fake = Fake::new();
        fake.hang = true;
        let report = run(&mut fake, request(threads(&[8]))).await;
        assert_eq!(report.stopped, Stopped::TimedOut);
        assert_eq!(report.best, None);
        assert_eq!(fake.loaded, current());
    }

    #[tokio::test]
    async fn a_run_can_be_cancelled() {
        let mut fake = Fake::new();
        let (sender, cancel) = watch::channel(false);
        fake.cancel = Some(sender);
        let report = tune(&mut fake, request(threads(&[8])), plan, cancel).await;
        assert_eq!(report.stopped, Stopped::Cancelled);
        assert_eq!(fake.applied.last(), Some(&current()));
    }

    #[tokio::test]
    async fn a_setting_the_user_set_is_not_searched() {
        let mut fake = Fake::new();
        let mut request = request(threads(&[8]));
        request.user.threads = true;
        run(&mut fake, request).await;
        assert!(fake.applied.iter().all(|s| s.threads == 4));
    }

    #[tokio::test]
    async fn an_over_budget_full_precision_reference_stops_the_run() {
        let mut fake = Fake::new();
        fake.start = TunedSettings {
            cache_type: "q8_0".into(),
            ..current()
        };
        fake.peak_vram = |s| if s.cache_type == "f16" { 9 * GIB } else { GIB };
        let report = run(&mut fake, request(SearchSpace::default())).await;
        assert_eq!(report.stopped, Stopped::OverBudget);
        assert_eq!(report.best, None);
        assert_eq!(fake.loaded.cache_type, "q8_0");
        assert!(matches!(
            report.trials.last().map(|t| &t.outcome),
            Some(Err(Rejection::OverBudget(_)))
        ));
    }

    #[test]
    fn the_run_can_be_spawned_on_a_multi_threaded_runtime() {
        fn sendable(_: impl Send) {}
        let mut fake = Fake::new();
        let (_sender, cancel) = watch::channel(false);
        sendable(tune(&mut fake, request(threads(&[8])), plan, cancel));
    }

    #[tokio::test]
    async fn a_draft_the_user_set_is_not_kept_in_the_result() {
        let mut fake = Fake::new();
        fake.start.draft = Some("own".into());
        fake.speed = |s| if s.draft.is_some() { 20.0 } else { 40.0 };
        let mut request = request(SearchSpace {
            draft: Some("own".into()),
            ..SearchSpace::default()
        });
        request.user.draft = true;
        let report = run(&mut fake, request).await;
        assert_eq!(report.draft, DraftVerdict::Slower);
        let best = report.best.map(|(s, _)| (s.draft, s.held.draft));
        assert_eq!(best, Some((None, true)));
        assert_eq!(fake.loaded, fake.start);
    }

    #[tokio::test]
    async fn a_cache_type_the_user_set_is_not_kept_in_the_result() {
        for (k, v) in [(true, false), (false, true), (true, true)] {
            let mut fake = Fake::new();
            fake.start.cache_type = "q8_0".into();
            let mut request = request(SearchSpace::default());
            request.user.cache_type_k = k;
            request.user.cache_type_v = v;
            let user = request.user;
            let report = run(&mut fake, request).await;
            let best = report.best.map(|(s, _)| (s.cache_type, s.held));
            assert_eq!(best, Some(("f16".to_string(), user)));
        }
    }

    #[tokio::test]
    async fn a_draft_that_lowers_net_speed_is_left_off() {
        let mut fake = Fake::new();
        fake.speed = |s| if s.draft.is_some() { 20.0 } else { 40.0 };
        let space = SearchSpace {
            draft: Some("small".into()),
            ..SearchSpace::default()
        };
        let report = run(&mut fake, request(space.clone())).await;
        assert_eq!(report.draft, DraftVerdict::Slower);
        assert_eq!(report.best.and_then(|(s, _)| s.draft), None);

        let mut fake = Fake::new();
        fake.speed = |s| if s.draft.is_some() { 60.0 } else { 40.0 };
        let report = run(&mut fake, request(space)).await;
        assert_eq!(report.draft, DraftVerdict::Faster);
        assert_eq!(
            report.best.and_then(|(s, _)| s.draft),
            Some("small".to_string())
        );
    }

    #[tokio::test]
    async fn a_quantised_cache_may_lose_one_point_and_no_more() {
        let space = SearchSpace {
            cache_types: vec!["q8_0".into()],
            ..SearchSpace::default()
        };
        let faster: fn(&TunedSettings) -> f64 =
            |s| if s.cache_type == "q8_0" { 80.0 } else { 40.0 };
        let mut fake = Fake::new();
        fake.speed = faster;
        fake.score = |s| if s.cache_type == "q8_0" { 79.0 } else { 80.0 };
        let report = run(&mut fake, request(space.clone())).await;
        assert_eq!(
            report.best.map(|(s, _)| s.cache_type),
            Some("q8_0".to_string())
        );

        let mut fake = Fake::new();
        fake.speed = faster;
        fake.score = |s| if s.cache_type == "q8_0" { 78.9 } else { 80.0 };
        let report = run(&mut fake, request(space)).await;
        assert_eq!(
            report.best.map(|(s, _)| s.cache_type),
            Some("f16".to_string())
        );
        assert!(matches!(
            report.trials.last().map(|t| &t.outcome),
            Some(Err(Rejection::ScoreDropped { .. }))
        ));
    }
}
