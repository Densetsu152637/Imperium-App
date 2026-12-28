//! The shipped harnesses call only built-ins Ratio's guard can route to a host.
//!
//! Ratio v0.7.0 declared `context.safe_point` and `context.compact` as `@effect(model)`, but its
//! guard routes a model effect only when the call carries a rendered model request, so a program
//! that called either one failed with `Unsupported` ("reaches no host: the guard has no rule for
//! it"); Emperor's closed-book guard hit it (#561). Ratio v0.8.0 includes the fix in Ratio PR #72:
//! it routes both as plain host effects, so the list is empty. Add an entry to `UNROUTABLE`
//! when the pinned Ratio cannot route a built-in.

use std::path::{Path, PathBuf};

/// Built-ins a program cannot call under the pinned Ratio (`harnesses/RATIO_REV`).
const UNROUTABLE: [&str; 0] = [];

/// Every `.ratio` source under `dir`, found recursively.
fn ratio_sources(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .flat_map(|path| {
            if path.is_dir() {
                ratio_sources(&path)
            } else if path.extension().is_some_and(|e| e == "ratio") {
                vec![path]
            } else {
                Vec::new()
            }
        })
        .collect()
}

/// The calls in `source` to a built-in in `UNROUTABLE`, as `line: text`, comments skipped.
fn unroutable_calls(source: &str, unroutable: &[&str]) -> Vec<String> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim_start().starts_with("//"))
        .filter(|(_, line)| unroutable.iter().any(|b| line.contains(b)))
        .map(|(n, line)| format!("{}: {}", n + 1, line.trim()))
        .collect()
}

#[test]
fn no_shipped_harness_calls_a_builtin_ratios_guard_cannot_route() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../harnesses");
    let sources = ratio_sources(&root);
    assert!(!sources.is_empty(), "no harness sources under {root:?}");
    let found: Vec<String> = sources
        .iter()
        .flat_map(|path| {
            let source = std::fs::read_to_string(path).unwrap_or_default();
            unroutable_calls(&source, &UNROUTABLE)
                .into_iter()
                .map(|call| format!("{}:{call}", path.display()))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(found.is_empty(), "unroutable built-in calls: {found:#?}");
}

#[test]
fn the_scan_finds_a_call_and_skips_a_comment() {
    let source = "// context.safe_point(conv)\nlet a = 1\n  context.safe_point(conv)\n";
    assert_eq!(
        unroutable_calls(source, &["context.safe_point("]),
        vec!["3: context.safe_point(conv)"]
    );
}
