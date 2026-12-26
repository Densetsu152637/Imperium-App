//! Memory estimates calibrated against measured use.
//!
//! The planner's estimate ([`crate::planner::Footprint`]) is static: weights, a KV cache
//! computed from the model's shape, and a fixed runtime overhead. Real servers differ: compute
//! buffers grow with batch size, a runtime pack may allocate more or less than another, a driver
//! reserves its own share. A benchmark run reads the model's server process while it loads and
//! answers prompts and reports its peak memory; [`Calibration`] compares that peak with what was
//! statically planned for the same placement and keeps the ratio, per model and lane, in a file
//! for one hardware fingerprint (the machine, its GPUs and the runtime pack).
//!
//! What is compared is the part the planner corrects: the model's fixed memory (weights plus
//! runtime overhead, as the static estimate has it), against the measured peak less the KV cache
//! the static estimate computed for the pool the model ran with. Both are static figures, never
//! the already-corrected plan, so repeated measurements converge on the true ratio instead of
//! compounding.
//!
//! The planner then moves the footprint's overhead by the ratio ([`factor_permille`]), bounded
//! so a stale or noisy measurement cannot do much harm: the estimate never goes below
//! [`MIN_FACTOR_PERMILLE`] of the static one (a measured saving is taken only in part) nor above
//! [`MAX_FACTOR_PERMILLE`] of it. A ratio outside [`ACCEPT_MIN_PERMILLE`] to
//! [`ACCEPT_MAX_PERMILLE`] is a bad measurement (the wrong process, a failed load) and is
//! discarded, not clamped. Nothing measured: no change.
//!
//! [`factor_permille`]: Calibration::factor_permille

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::planner::Correction;

/// The static estimate: no correction.
pub const NEUTRAL_PERMILLE: u32 = 1000;
/// The lowest factor ever applied: planning at most 5% under the static estimate.
pub const MIN_FACTOR_PERMILLE: u32 = 950;
/// The highest factor ever applied: planning at most 50% over the static estimate.
pub const MAX_FACTOR_PERMILLE: u32 = 1500;
/// The lowest measured ratio believed; below it the reading is discarded.
pub const ACCEPT_MIN_PERMILLE: u32 = 700;
/// The highest measured ratio believed; above it the reading is discarded.
pub const ACCEPT_MAX_PERMILLE: u32 = 2000;
/// Entries kept per hardware fingerprint; the least recently measured go first.
const MAX_ENTRIES: usize = 256;
const VERSION: u32 = 1;
/// What the static estimate a factor was measured against counted. 0 (no tag): weights and
/// runtime overhead only, so a vision projector's memory is inside the factor; 1: the estimate
/// counts the projector ([`crate::planner::Footprint::of`]); 2: it leaves out the tables the
/// runtime keeps in RAM and counts a hybrid mixture-of-experts model's recurrent state.
pub const ESTIMATE_VERSION: u32 = 2;
/// The first [`ESTIMATE_VERSION`] whose factors are right for a model with a vision projector.
pub const COUNTS_PROJECTOR: u32 = 1;
/// The first [`ESTIMATE_VERSION`] whose factors are right for a model with tables kept in RAM or
/// a counted recurrent state.
pub const COUNTS_HOST_TENSORS: u32 = 2;

/// Where a model ran, as far as memory estimates are concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Every layer in GPU memory (or in the shared memory of a unified-memory machine).
    Gpu,
    /// All in RAM.
    Cpu,
    /// Every layer on the GPU with some layers' mixture-of-experts experts in RAM
    /// (`--n-cpu-moe`): measured on the GPU, against the part of the weights planned there.
    GpuExperts,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Lane::Gpu => "gpu",
            Lane::Cpu => "cpu",
            Lane::GpuExperts => "gpu_experts",
        }
    }
}

/// Keeps a factor within what the planner may apply.
pub fn clamp_factor(permille: u32) -> u32 {
    permille.clamp(MIN_FACTOR_PERMILLE, MAX_FACTOR_PERMILLE)
}

/// What a measurement says about the estimate for one model in one lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Measured peak over planned, in thousandths, smoothed over the measurements so far and
    /// clamped to the bounds.
    pub factor_permille: u32,
    /// The latest planned memory (VRAM plus RAM), in bytes.
    pub planned_bytes: u64,
    /// The latest measured peak, in bytes.
    pub measured_bytes: u64,
    pub samples: u32,
    /// Seconds since the epoch of the latest measurement; orders entries for pruning.
    pub updated_at: u64,
    /// The [`ESTIMATE_VERSION`] the measurement was made against; entries saved before it
    /// existed read as 0.
    #[serde(default)]
    pub estimate: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    fingerprint: String,
    entries: BTreeMap<String, Entry>,
}

/// The measured corrections for one hardware fingerprint.
#[derive(Debug)]
pub struct Calibration {
    /// `None` keeps the entries in memory only.
    path: Option<PathBuf>,
    fingerprint: String,
    entries: Mutex<BTreeMap<String, Entry>>,
}

fn key(model_id: &str, lane: Lane) -> String {
    format!("{model_id}\u{1f}{}", lane.as_str())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Calibration {
    /// Corrections kept only in memory.
    pub fn in_memory(fingerprint: &str) -> Self {
        Calibration {
            path: None,
            fingerprint: fingerprint.to_string(),
            entries: Mutex::default(),
        }
    }

    /// The corrections saved in `dir` for `fingerprint`. A missing, unreadable or foreign file
    /// starts empty: a calibration is only ever an optimisation, never a reason to fail.
    pub fn open(dir: &Path, fingerprint: &str) -> Self {
        let name: String = fingerprint
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let path = dir.join(format!("{name}.json"));
        let entries: BTreeMap<String, Entry> = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<File>(&text).ok())
            .filter(|file| file.version == VERSION && file.fingerprint == fingerprint)
            .map(|file| {
                file.entries
                    .into_iter()
                    .map(|(key, mut entry)| {
                        // A hand-edited or corrupted file must not widen the bounds.
                        entry.factor_permille = clamp_factor(entry.factor_permille);
                        (key, entry)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Calibration {
            path: Some(path),
            fingerprint: fingerprint.to_string(),
            entries: Mutex::new(entries),
        }
    }

    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The factor to plan `model_id` with, in thousandths: 1000 when nothing was measured.
    pub fn factor_permille(&self, model_id: &str, cpu: bool) -> u32 {
        let lane = if cpu { Lane::Cpu } else { Lane::Gpu };
        self.factor_in(model_id, lane).unwrap_or(NEUTRAL_PERMILLE)
    }

    /// The factor measured for `model_id` in `lane`, when there is one.
    pub fn factor_in(&self, model_id: &str, lane: Lane) -> Option<u32> {
        self.correction(model_id, lane, 0)
            .map(|correction| correction.factor_permille)
    }

    /// What was measured for `model_id` in `lane`: the factor and the memory it was measured
    /// against, which is all it is a factor of. One measured against an estimate older than
    /// `since` ([`COUNTS_PROJECTOR`], [`COUNTS_HOST_TENSORS`]) would count twice what that
    /// estimate left out, and is ignored until a new measurement replaces it.
    pub fn correction(&self, model_id: &str, lane: Lane, since: u32) -> Option<Correction> {
        lock(&self.entries)
            .get(&key(model_id, lane))
            .filter(|entry| entry.estimate >= since)
            .map(|entry| Correction {
                factor_permille: clamp_factor(entry.factor_permille),
                base_bytes: Some(entry.planned_bytes),
                reserve_bytes: 0,
            })
    }

    /// The entry for `model_id` in `lane`, for display and tests.
    pub fn entry(&self, model_id: &str, lane: Lane) -> Option<Entry> {
        lock(&self.entries).get(&key(model_id, lane)).cloned()
    }

    /// Records the memory measured for a model's fixed part against the memory the static
    /// estimate gave it, and saves. Ignored when either is zero or the ratio is outside what is
    /// believed ([`ACCEPT_MIN_PERMILLE`], [`ACCEPT_MAX_PERMILLE`]). Returns the factor now in
    /// force for the model and lane.
    pub fn record(
        &self,
        model_id: &str,
        lane: Lane,
        planned_bytes: u64,
        measured_bytes: u64,
        now: u64,
    ) -> Option<u32> {
        if planned_bytes == 0 || measured_bytes == 0 {
            return None;
        }
        let ratio = u32::try_from(
            u128::from(measured_bytes)
                .saturating_mul(1000)
                .checked_div(u128::from(planned_bytes))?,
        )
        .unwrap_or(u32::MAX);
        if !(ACCEPT_MIN_PERMILLE..=ACCEPT_MAX_PERMILLE).contains(&ratio) {
            return None;
        }
        let ratio = clamp_factor(ratio);
        let (factor, snapshot) = {
            let mut entries = lock(&self.entries);
            let entry = entries.entry(key(model_id, lane)).or_insert(Entry {
                factor_permille: ratio,
                planned_bytes,
                measured_bytes,
                samples: 0,
                updated_at: now,
                estimate: ESTIMATE_VERSION,
            });
            // Measured against an older estimate: it starts over, it is not smoothed in.
            if entry.estimate < ESTIMATE_VERSION {
                *entry = Entry {
                    factor_permille: ratio,
                    planned_bytes,
                    measured_bytes,
                    samples: 0,
                    updated_at: now,
                    estimate: ESTIMATE_VERSION,
                };
            }
            // Smoothed, but a higher reading counts in full: a model that needed more than was
            // planned must not be planned for less next time because one run was quiet.
            entry.factor_permille = if entry.samples == 0 {
                ratio
            } else {
                clamp_factor(((entry.factor_permille + ratio) / 2).max(ratio))
            };
            entry.planned_bytes = planned_bytes;
            entry.measured_bytes = measured_bytes;
            entry.samples = entry.samples.saturating_add(1);
            entry.updated_at = now;
            let factor = entry.factor_permille;
            prune(&mut entries);
            (factor, entries.clone())
        };
        if let Err(error) = self.save(&snapshot) {
            tracing::warn!(%error, "could not save the memory calibration");
        }
        Some(factor)
    }

    fn save(&self, entries: &BTreeMap<String, Entry>) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(&File {
            version: VERSION,
            fingerprint: self.fingerprint.clone(),
            entries: entries.clone(),
        })
        .map_err(io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        imperium_api::fs::replace_file(path, &temporary, text)
    }
}

fn prune(entries: &mut BTreeMap<String, Entry>) {
    while entries.len() > MAX_ENTRIES {
        let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, entry)| entry.updated_at)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        entries.remove(&oldest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn nothing_measured_leaves_the_estimate_alone() {
        let calibration = Calibration::in_memory("abc");
        assert_eq!(calibration.factor_permille("m", false), NEUTRAL_PERMILLE);
        assert_eq!(calibration.factor_permille("m", true), NEUTRAL_PERMILLE);
    }

    #[test]
    fn a_measurement_sets_a_factor_within_the_bounds() {
        let calibration = Calibration::in_memory("abc");
        // 11 GiB measured against 10 GiB planned.
        let factor = calibration.record("m", Lane::Gpu, 10 * GIB, 11 * GIB, 1);
        assert_eq!(factor, Some(1100));
        assert_eq!(calibration.factor_permille("m", false), 1100);
        // The CPU lane has its own entry.
        assert_eq!(calibration.factor_permille("m", true), NEUTRAL_PERMILLE);
        // A ratio that is believable but past what is applied is capped; one under is floored.
        calibration.record("big", Lane::Gpu, 10 * GIB, 19 * GIB, 1);
        assert_eq!(
            calibration.factor_permille("big", false),
            MAX_FACTOR_PERMILLE
        );
        calibration.record("small", Lane::Cpu, 10 * GIB, 8 * GIB, 1);
        // A split with experts in RAM is its own lane: it moves neither of the others.
        calibration.record("big", Lane::GpuExperts, 10 * GIB, 11 * GIB, 1);
        assert_eq!(calibration.factor_in("big", Lane::GpuExperts), Some(1100));
        assert_eq!(calibration.factor_in("small", Lane::GpuExperts), None);
        assert_eq!(
            calibration.factor_permille("small", true),
            MIN_FACTOR_PERMILLE
        );
    }

    #[test]
    fn a_ratio_that_cannot_be_right_is_discarded_not_clamped() {
        let calibration = Calibration::in_memory("abc");
        // Forty times over (the wrong process), a tenth (a load that failed).
        assert_eq!(calibration.record("m", Lane::Gpu, GIB, 40 * GIB, 1), None);
        assert_eq!(calibration.record("m", Lane::Gpu, 10 * GIB, GIB, 1), None);
        assert!(calibration.entry("m", Lane::Gpu).is_none());
        // And one does not disturb what was learned.
        calibration.record("m", Lane::Gpu, 10 * GIB, 12 * GIB, 2);
        assert_eq!(calibration.record("m", Lane::Gpu, GIB, 40 * GIB, 3), None);
        assert_eq!(calibration.factor_permille("m", false), 1200);
    }

    #[test]
    fn measuring_against_the_static_plan_converges() {
        use crate::planner::Footprint;
        // The true fixed memory is 1.2 times the static estimate. Each round plans with the
        // factor in force, measures, and records against the static plan, as the supervisor does.
        let calibration = Calibration::in_memory("abc");
        let fixed = Footprint::estimate(10 * GIB);
        let static_base = fixed.weights_bytes + fixed.overhead_bytes;
        let true_fixed = static_base / 10 * 12;
        let mut seen = Vec::new();
        for round in 0..4 {
            let planned = fixed.calibrated(calibration.factor_permille("m", false));
            // What the planner reserves for the fixed part now.
            assert!(planned.weights_bytes + planned.overhead_bytes >= static_base);
            seen.push(calibration.record("m", Lane::Gpu, static_base, true_fixed, round));
        }
        // The same every round (1.2, less integer rounding), not compounding.
        assert!(seen.iter().all(|factor| *factor == seen[0]), "{seen:?}");
        assert!(matches!(seen[0], Some(1199 | 1200)), "{seen:?}");
    }

    #[test]
    fn an_empty_measurement_is_ignored() {
        let calibration = Calibration::in_memory("abc");
        assert_eq!(calibration.record("m", Lane::Gpu, 0, GIB, 1), None);
        assert_eq!(calibration.record("m", Lane::Gpu, GIB, 0, 1), None);
        assert!(calibration.entry("m", Lane::Gpu).is_none());
    }

    #[test]
    fn a_higher_reading_counts_in_full_and_a_lower_one_only_in_part() {
        let calibration = Calibration::in_memory("abc");
        calibration.record("m", Lane::Gpu, 10 * GIB, 11 * GIB, 1);
        assert_eq!(calibration.factor_permille("m", false), 1100);
        // A quiet run: 1.0 against 1.1 averages to 1.05.
        calibration.record("m", Lane::Gpu, 10 * GIB, 10 * GIB, 2);
        assert_eq!(calibration.factor_permille("m", false), 1050);
        // A busy one takes the factor straight to it.
        calibration.record("m", Lane::Gpu, 10 * GIB, 13 * GIB, 3);
        assert_eq!(calibration.factor_permille("m", false), 1300);
        assert_eq!(
            calibration.entry("m", Lane::Gpu).map(|e| e.samples),
            Some(3)
        );
    }

    /// A file as saved before entries carried the estimate version: weights and overhead only.
    fn old_file(dir: &Path, factor_permille: u32) {
        let text = serde_json::json!({
            "version": VERSION,
            "fingerprint": "fp1",
            "entries": {
                key("m", Lane::Gpu): {
                    "factor_permille": factor_permille,
                    "planned_bytes": 1,
                    "measured_bytes": 1,
                    "samples": 2,
                    "updated_at": 5
                }
            }
        });
        fs::write(dir.join("fp1.json"), text.to_string()).expect("write");
    }

    /// The factor a model with a vision projector is planned with.
    fn projector_factor(calibration: &Calibration) -> u32 {
        calibration
            .correction("m", Lane::Gpu, COUNTS_PROJECTOR)
            .map_or(NEUTRAL_PERMILLE, |correction| correction.factor_permille)
    }

    #[test]
    fn a_factor_measured_before_the_estimate_counted_the_projector_is_not_counted_twice() {
        use crate::planner::Footprint;
        let dir = tempfile::tempdir().expect("temp dir");
        // A vision model: the old estimate left the 1 GiB projector out, so the measured ratio
        // carries it.
        let old = Footprint::estimate(10 * GIB);
        let projector = GIB;
        let base = old.weights_bytes + old.overhead_bytes;
        let factor = u32::try_from(u128::from(base + projector) * 1000 / u128::from(base)).unwrap();
        old_file(dir.path(), factor);
        let calibration = Calibration::open(dir.path(), "fp1");
        assert_eq!(calibration.factor_permille("m", false), factor);

        let before = old.calibrated(factor);
        let counting = Footprint {
            overhead_bytes: old.overhead_bytes + projector,
            ..old
        };
        let after = counting.calibrated(projector_factor(&calibration));
        // The same plan as before, give or take the rounding of the ratio.
        let (a, b) = (before.overhead_bytes, after.overhead_bytes);
        assert!(a.abs_diff(b) <= base / 1000, "{a} vs {b}");
        // Without a projector the old factor still applies.
        assert_eq!(calibration.factor_permille("m", false), factor);
        assert_eq!(
            calibration.correction("m", Lane::Gpu, COUNTS_PROJECTOR),
            None
        );
    }

    #[test]
    fn a_factor_from_an_older_version_is_kept_only_where_the_estimate_did_not_change() {
        let dir = tempfile::tempdir().expect("temp dir");
        old_file(dir.path(), 1100);
        let calibration = Calibration::open(dir.path(), "fp1");
        let kept = calibration.correction("m", Lane::Gpu, 0).unwrap();
        // It is a factor of what it was measured against then.
        assert_eq!((kept.factor_permille, kept.base_bytes), (1100, Some(1)));
        // A model with tables in RAM was measured against an estimate that counted them.
        let host =
            |calibration: &Calibration| calibration.correction("m", Lane::Gpu, COUNTS_HOST_TENSORS);
        assert_eq!(host(&calibration), None);
        calibration.record("m", Lane::Gpu, 10 * GIB, 12 * GIB, 6);
        let fresh = host(&calibration).unwrap();
        assert_eq!(
            (fresh.factor_permille, fresh.base_bytes),
            (1200, Some(10 * GIB))
        );
    }

    #[test]
    fn a_new_measurement_replaces_an_old_factor_instead_of_averaging_with_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        old_file(dir.path(), 1400);
        let calibration = Calibration::open(dir.path(), "fp1");
        assert_eq!(
            calibration.record("m", Lane::Gpu, 10 * GIB, 11 * GIB, 9),
            Some(1100)
        );
        assert_eq!(projector_factor(&calibration), 1100);
        let entry = calibration.entry("m", Lane::Gpu).unwrap();
        assert_eq!((entry.samples, entry.estimate), (1, ESTIMATE_VERSION));
        // And it survives a restart as a current one.
        let reopened = Calibration::open(dir.path(), "fp1");
        assert_eq!(projector_factor(&reopened), 1100);
    }

    #[test]
    fn corrections_survive_a_restart_and_belong_to_one_fingerprint() {
        let dir = tempfile::tempdir().expect("temp dir");
        let calibration = Calibration::open(dir.path(), "fp1");
        calibration.record("m", Lane::Gpu, 10 * GIB, 12 * GIB, 7);
        let reopened = Calibration::open(dir.path(), "fp1");
        assert_eq!(reopened.factor_permille("m", false), 1200);
        // Another machine (another fingerprint) has its own file and starts empty.
        assert_eq!(
            Calibration::open(dir.path(), "fp2").factor_permille("m", false),
            NEUTRAL_PERMILLE
        );
    }

    #[test]
    fn a_foreign_or_corrupt_file_is_ignored_and_a_wide_factor_is_clamped() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join("fp1.json"), "not json").expect("write");
        assert_eq!(
            Calibration::open(dir.path(), "fp1").factor_permille("m", false),
            NEUTRAL_PERMILLE
        );
        let entry = |factor_permille| Entry {
            factor_permille,
            planned_bytes: 1,
            measured_bytes: 1,
            samples: 1,
            updated_at: 1,
            estimate: ESTIMATE_VERSION,
        };
        let wide = File {
            version: VERSION,
            fingerprint: "fp1".into(),
            entries: BTreeMap::from([
                (key("m", Lane::Gpu), entry(9000)),
                (key("l", Lane::Gpu), entry(10)),
            ]),
        };
        fs::write(
            dir.path().join("fp1.json"),
            serde_json::to_string(&wide).expect("json"),
        )
        .expect("write");
        let calibration = Calibration::open(dir.path(), "fp1");
        assert_eq!(calibration.factor_permille("m", false), MAX_FACTOR_PERMILLE);
        assert_eq!(calibration.factor_permille("l", false), MIN_FACTOR_PERMILLE);
    }

    #[test]
    fn the_oldest_entries_are_dropped_past_the_limit() {
        let calibration = Calibration::in_memory("abc");
        let limit = u64::try_from(MAX_ENTRIES).unwrap_or(0);
        for i in 0..(limit + 5) {
            calibration.record(&format!("m{i}"), Lane::Gpu, GIB, GIB, i);
        }
        assert!(calibration.entry("m0", Lane::Gpu).is_none());
        assert!(
            calibration
                .entry(&format!("m{}", limit + 4), Lane::Gpu)
                .is_some()
        );
    }
}
