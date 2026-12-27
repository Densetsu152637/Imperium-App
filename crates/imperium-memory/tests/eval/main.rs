//! The memory retrieval evaluation. Offline; run it with
//! `cargo test -p imperium-memory --test eval -- --ignored`.
//!
//! It fails when a query type has too few queries in a split or a committed file does not match
//! the manifest, and writes a report to `IMPERIUM_EVAL_REPORT` (else into the test's temp
//! folder) naming the commit in `IMPERIUM_EVAL_COMMIT` (else `git rev-parse HEAD`).
//! Data: `data/`, with `data/manifest.json` holding each file's SHA-256. The test split is
//! frozen: do not edit it to move a result.

mod arms;
mod data;
mod metrics;

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;

use imperium_memory::Entry;
use imperium_memory::fused::Spread;

use arms::{Arm, Cached, Current, Fused, NOT_BUILT, Sessions, Term};
use data::{Query, SPLITS};
use metrics::{NAMES, NDCG, NULL, Quality, RECALL_5};

const SIZES: [usize; 2] = [600, 3000];
const BASELINE: &str = "term-only";

/// One arm over one corpus size, split and query type.
struct Row {
    arm: &'static str,
    size: usize,
    split: &'static str,
    kind: String,
    quality: Vec<Quality>,
    p50: f64,
    p95: f64,
}

struct Built {
    name: &'static str,
    arm: Box<dyn Arm>,
    seconds: f64,
    bytes: u64,
}

fn built(name: &'static str, bytes: u64, build: impl FnOnce() -> Box<dyn Arm>) -> Built {
    let start = Instant::now();
    let arm = build();
    Built {
        name,
        arm,
        seconds: start.elapsed().as_secs_f64(),
        bytes,
    }
}

fn text_bytes(pool: &[Entry]) -> u64 {
    pool.iter()
        .map(|entry| (entry.name.len() + entry.description.len() + entry.body.len()) as u64)
        .sum()
}

fn memory_arms(pool: &[Entry]) -> Vec<Built> {
    let bytes = text_bytes(pool);
    let start = Instant::now();
    let (cached, size) = Cached::new(pool);
    let cached = Built {
        name: "cache",
        arm: Box::new(cached),
        seconds: start.elapsed().as_secs_f64(),
        bytes: size,
    };
    vec![
        cached,
        built(BASELINE, bytes, || Box::new(Term(pool.to_vec()))),
        built("store", bytes, || Box::new(Current::new(pool))),
        built("fused", bytes, || {
            Box::new(Fused {
                pool: Current::new(pool).0,
                spread: Spread::OneHop,
            })
        }),
        built("fused-pagerank", bytes, || {
            Box::new(Fused {
                pool: Current::new(pool).0,
                spread: Spread::PageRank,
            })
        }),
    ]
}

fn measure(rows: &mut Vec<Row>, built: &Built, size: usize, corpus: &str) {
    for split in SPLITS {
        let queries = data::queries(split);
        let mut by_kind: BTreeMap<&str, Vec<&Query>> = BTreeMap::new();
        for query in queries.iter().filter(|query| query.corpus == corpus) {
            by_kind.entry(&query.kind).or_default().push(query);
        }
        for (kind, queries) in by_kind {
            let (quality, times) = metrics::run(built.arm.as_ref(), &queries);
            rows.push(Row {
                arm: built.name,
                size,
                split,
                kind: kind.to_string(),
                quality,
                p50: metrics::percentile(&times, 0.5),
                p95: metrics::percentile(&times, 0.95),
            });
        }
    }
}

/// Every row, and per arm and size its build time and size in bytes.
#[allow(clippy::type_complexity)]
fn evaluate(sizes: &[usize]) -> (Vec<Row>, Vec<(&'static str, usize, f64, u64)>) {
    let manifest = data::manifest();
    let curated = data::curated();
    let (mut rows, mut builds) = (Vec::new(), Vec::new());
    for &size in sizes {
        let pool = data::grown(&curated, size.max(curated.len()), manifest.distractor_seed);
        for built in memory_arms(&pool) {
            builds.push((built.name, pool.len(), built.seconds, built.bytes));
            measure(&mut rows, &built, pool.len(), "memory");
        }
    }
    let files: Vec<(String, String)> = manifest
        .files
        .keys()
        .filter(|name| name.starts_with("docs/"))
        .map(|name| (name.clone(), data::read(name)))
        .map(|(name, text)| (name.trim_start_matches("docs/").to_string(), text))
        .collect();
    let docs = arms::docs(&files);
    let count = docs.len();
    let built_docs = built(BASELINE, text_bytes(&docs), || Box::new(Term(docs)));
    builds.push((BASELINE, count, built_docs.seconds, built_docs.bytes));
    measure(&mut rows, &built_docs, count, "docs");
    let corpus = data::read("sessions.jsonl");
    let count = corpus.lines().count();
    let start = Instant::now();
    let sessions = Sessions::new(&corpus);
    let seconds = start.elapsed().as_secs_f64();
    let bytes = sessions.bytes;
    let sessions = Built {
        name: BASELINE,
        arm: Box::new(sessions),
        seconds,
        bytes,
    };
    builds.push((BASELINE, count, seconds, bytes));
    measure(&mut rows, &sessions, count, "session");
    (rows, builds)
}

fn commit() -> String {
    std::env::var("IMPERIUM_EVAL_COMMIT")
        .ok()
        .or_else(|| {
            let output = std::process::Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .output()
                .ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        })
        .unwrap_or_else(|| "unknown".into())
}

fn baseline_of<'a>(rows: &'a [Row], row: &Row) -> Option<&'a Row> {
    rows.iter().find(|base| {
        base.arm == BASELINE
            && base.size == row.size
            && base.split == row.split
            && base.kind == row.kind
    })
}

/// The quality tables: everything in them is the same from run to run.
fn quality_report(rows: &[Row]) -> String {
    let manifest = data::manifest();
    let mut out = format!(
        "| arm | entries | split | type | {} | nDCG@10 vs {BASELINE}, 95 % |\n",
        NAMES.join(" | ")
    );
    out.push_str(&"|---".repeat(NAMES.len() + 5));
    out.push_str("|\n");
    for row in rows {
        let cells: Vec<String> = (0..NAMES.len())
            .map(|at| {
                metrics::mean(&row.quality, at)
                    .map_or_else(|| "-".into(), |value| format!("{value:.4}"))
            })
            .collect();
        let interval = baseline_of(rows, row)
            .filter(|_| row.arm != BASELINE)
            .and_then(|base| {
                metrics::bootstrap(
                    &base.quality,
                    &row.quality,
                    NDCG,
                    manifest.bootstrap_seed,
                    manifest.bootstrap_samples,
                )
            })
            .map_or_else(
                || "-".into(),
                |(low, high)| format!("{low:+.4} to {high:+.4}"),
            );
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {interval} |",
            row.arm,
            row.size,
            row.split,
            row.kind,
            cells.join(" | ")
        );
    }
    out
}

fn report(rows: &[Row], builds: &[(&'static str, usize, f64, u64)]) -> String {
    let mut out = format!(
        "# Memory retrieval evaluation\n\nApp commit: {}\n\n## Quality\n\n{}\n## Latency (not compared between runs)\n\n| arm | entries | split | type | p50 ms | p95 ms |\n|---|---|---|---|---|---|\n",
        commit(),
        quality_report(rows)
    );
    for row in rows {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {:.3} | {:.3} |",
            row.arm, row.size, row.split, row.kind, row.p50, row.p95
        );
    }
    out.push_str("\n## Index (not compared between runs)\n\n| arm | entries | build s | bytes |\n|---|---|---|---|\n");
    for (arm, size, seconds, bytes) in builds {
        let _ = writeln!(out, "| {arm} | {size} | {seconds:.3} | {bytes} |");
    }
    out.push_str("\n## Not built\n\n");
    for arm in NOT_BUILT {
        let _ = writeln!(out, "- {arm}: not built");
    }
    out
}

fn query_types() -> HashSet<String> {
    SPLITS
        .iter()
        .flat_map(|split| data::queries(split))
        .map(|query| query.kind)
        .collect()
}

fn check_inputs() {
    let manifest = data::manifest();
    assert!(manifest.test_frozen, "the test split must be marked frozen");
    for split in SPLITS {
        let name = format!("queries-{split}.jsonl");
        assert!(manifest.files.contains_key(&name), "{name} has no hash");
    }
    let changed = data::changed_files(&manifest, data::file_bytes);
    assert!(changed.is_empty(), "differ from the manifest: {changed:?}");
    let types = query_types();
    for split in SPLITS {
        let thin = data::thin_types(&data::queries(split), &types);
        assert!(
            thin.is_empty(),
            "{split}: fewer than {} queries: {thin:?}",
            data::MIN_QUERIES
        );
    }
}

#[test]
#[ignore = "the evaluation: run with --ignored"]
fn report_is_written() {
    check_inputs();
    let (rows, builds) = evaluate(&SIZES);
    let report = report(&rows, &builds);
    let path = std::env::var_os("IMPERIUM_EVAL_REPORT").map_or_else(
        || PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("memory-retrieval-baseline.md"),
        PathBuf::from,
    );
    std::fs::write(&path, &report).expect("write the report");
    println!("{report}\nwritten to {}", path.display());
}

#[test]
#[ignore = "the evaluation: run with --ignored"]
fn two_runs_give_the_same_quality() {
    check_inputs();
    let first = quality_report(&evaluate(&SIZES[..1]).0);
    let second = quality_report(&evaluate(&SIZES[..1]).0);
    assert_eq!(first, second);
}

/// The bar `memory.search_cache` has to clear before it may be on by default.
#[test]
#[ignore = "the evaluation: run with --ignored"]
fn the_cache_is_no_worse_than_the_baseline() {
    check_inputs();
    let rows = evaluate(&SIZES).0;
    let mut worse = Vec::new();
    for row in rows
        .iter()
        .filter(|row| row.arm == "cache" && row.split == "dev")
    {
        let base = baseline_of(&rows, row).expect("the baseline");
        for (measure, slack) in [(NDCG, 0.02), (RECALL_5, 0.02), (NULL, 0.0)] {
            let mean = |row: &Row| metrics::mean(&row.quality, measure);
            if let (Some(had), Some(has)) = (mean(base), mean(row))
                && has < had - slack - 1e-9
            {
                worse.push((row.size, row.kind.clone(), NAMES[measure], had, has));
            }
        }
    }
    assert!(worse.is_empty(), "{worse:?}");
}

#[test]
fn a_thin_type_and_a_changed_file_are_caught() {
    let queries = data::queries("dev");
    let types = query_types();
    let short: Vec<Query> = queries.iter().take(3).cloned().collect();
    assert!(!data::thin_types(&short, &types).is_empty());
    let manifest = data::manifest();
    let changed = data::changed_files(&manifest, |name| {
        let mut bytes = data::file_bytes(name);
        bytes.push(b' ');
        bytes
    });
    assert_eq!(changed.len(), manifest.files.len());
}
