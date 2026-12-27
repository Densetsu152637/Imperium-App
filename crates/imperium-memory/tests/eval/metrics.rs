//! Per-query quality measures, their means, the seeded paired bootstrap and latency.

use std::time::{Duration, Instant};

use crate::arms::{Arm, DEPTH, Found};
use crate::data::{Query, Rng};

/// Characters an agent's recall may spend (`memory.max_recall_tokens` at four a token).
const BUDGET: usize = 6000;

pub const NAMES: [&str; 9] = [
    "recall@1",
    "recall@5",
    "MRR",
    "nDCG@10",
    "complete-recall@5",
    "budgeted-recall",
    "superseded-leak",
    "contradiction-co-retrieval",
    "null-precision",
];
pub const RECALL_5: usize = 1;
pub const NDCG: usize = 3;
pub const NULL: usize = 8;

/// The measures of one query, in [`NAMES`] order; `None` where one does not apply.
pub type Quality = [Option<f64>; 9];

pub fn quality(query: &Query, found: &[Found]) -> Quality {
    let found = &found[..found.len().min(DEPTH)];
    let mut out: Quality = [None; 9];
    let relevant = &query.relevant;
    if relevant.is_empty() {
        out[NULL] = Some(f64::from(u8::from(found.is_empty())));
        return out;
    }
    let total = relevant.len() as f64;
    let is = |hit: &Found| relevant.contains(&hit.name);
    let in_top = |k: usize| found.iter().take(k).filter(|hit| is(hit)).count() as f64;
    out[0] = Some(in_top(1) / total);
    out[RECALL_5] = Some(in_top(5) / total);
    out[2] = Some(
        found
            .iter()
            .position(&is)
            .map_or(0.0, |at| 1.0 / (at + 1) as f64),
    );
    let gain = |at: usize| 1.0 / ((at + 2) as f64).log2();
    let dcg: f64 = found
        .iter()
        .enumerate()
        .filter(|(_, hit)| is(hit))
        .map(|(at, _)| gain(at))
        .sum();
    let ideal: f64 = (0..relevant.len().min(DEPTH)).map(gain).sum();
    out[NDCG] = Some(dcg / ideal);
    out[4] = Some(f64::from(u8::from(in_top(5) == total)));
    let mut spent = 0;
    let fitting = found
        .iter()
        .take_while(|hit| {
            spent += hit.chars;
            spent <= BUDGET
        })
        .filter(|hit| is(hit))
        .count();
    out[5] = Some(fitting as f64 / total);
    if !query.superseded.is_empty() {
        let leaked = found.iter().any(|hit| query.superseded.contains(&hit.name));
        out[6] = Some(f64::from(u8::from(leaked)));
    }
    if query.kind == "contradiction" {
        out[7] = out[4];
    }
    out
}

/// Runs `queries` through `arm`: their quality, and how long each search took.
pub fn run(arm: &dyn Arm, queries: &[&Query]) -> (Vec<Quality>, Vec<Duration>) {
    queries
        .iter()
        .map(|query| {
            let start = Instant::now();
            let found = arm.search(&query.text);
            let took = start.elapsed();
            (quality(query, &found), took)
        })
        .unzip()
}

/// The mean of one measure over the queries it applies to.
pub fn mean(all: &[Quality], measure: usize) -> Option<f64> {
    let values: Vec<f64> = all.iter().filter_map(|one| one[measure]).collect();
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

/// The 95 % interval of the mean paired difference `arm - base`, by resampling queries.
pub fn bootstrap(
    base: &[Quality],
    arm: &[Quality],
    measure: usize,
    seed: u64,
    samples: usize,
) -> Option<(f64, f64)> {
    let differences: Vec<f64> = base
        .iter()
        .zip(arm)
        .filter_map(|(base, arm)| Some(arm[measure]? - base[measure]?))
        .collect();
    if differences.is_empty() || samples == 0 {
        return None;
    }
    let mut rng = Rng(seed);
    let n = differences.len();
    let mut means: Vec<f64> = (0..samples)
        .map(|_| (0..n).map(|_| differences[rng.below(n)]).sum::<f64>() / n as f64)
        .collect();
    means.sort_by(f64::total_cmp);
    let at = |share: f64| means[((samples - 1) as f64 * share).round() as usize];
    Some((at(0.025), at(0.975)))
}

/// The `share` percentile of `times`, in milliseconds.
pub fn percentile(times: &[Duration], share: f64) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort();
    let at = ((sorted.len().saturating_sub(1)) as f64 * share).round() as usize;
    sorted
        .get(at)
        .map_or(0.0, |took| took.as_secs_f64() * 1000.0)
}
