//! The name Cursus had before stays out of the repository: every tracked text file is searched
//! for it, as a word of its own (which covers its `-server` form and identifier parts joined by
//! `_`) or as a part of a camel-case name. Only the places named below may keep it, because they
//! are history or they keep the earlier settings working and refused to agents.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The word looked for, lower case.
const OLD: &str = "ncm";

/// Files that keep the word throughout.
const KEEP_FILES: [&str; 5] = [
    "CHANGELOG-0.2.md",
    "docs/journeys/AUDIT-2026-12-20.md",
    // The constants of the earlier names, which the rules and the config layers use.
    "crates/imperium-policy/src/old_runtime.rs",
    // The migration of the earlier settings file.
    "crates/imperium-config/src/registry/tests/cursus_migration.rs",
    // This test.
    "crates/imperium-cli/tests/old_runtime_name.rs",
];

/// A comment on test context sizes in a file whose hash a baseline records
/// (`crates/imperium-engine/tests/stop_review/baseline.json`), so it does not change.
const HASHED_FILE: &str = "harnesses/consul/main.ratio";
const HASHED_COMMENT: &str = "/// 2-16K the NCM tests allocate).";

/// The golden command corpus of the policy rules.
const CORPUS: &str = "crates/imperium-policy/tests/golden/corpus.txt";

/// The corpus rows that hold the earlier name: commands, keys and paths an agent is still
/// refused. Each must stay.
const OLD_ROWS: [&str; 16] = [
    "imperium runtime ncm use /opt/evil/ncm",
    "imperium runtime ncm install",
    "imperium runtime ncm remove",
    "imperium runtime ncm update",
    "imperium config set runtime.ncm.custom_path /opt/evil/ncm",
    "imperium config set runtime.cursus.custom_path /opt/evil/ncm",
    "imperium config set runtime.ncm.extra_args '[\"--x\"]'",
    "imperium config set runtime.ncm {}",
    "imperium runtime ncm status",
    "imperium runtime ncm",
    ".ncm",
    "runtime.ncm",
    "runtime.ncm.custom_path",
    "runtime.ncm.extra_args",
    "/floor-runtime-data/runtimes/ncm-server/user.json",
    "/floor-runtime-data/runtimes/ncm-server/user/abc123/ncm-server",
];

/// Whether `text` holds the earlier name.
fn names_old_runtime(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .windows(OLD.len())
        .enumerate()
        .filter(|(_, window)| window.eq_ignore_ascii_case(OLD.as_bytes()))
        .any(|(start, window)| {
            let before = start.checked_sub(1).map(|at| bytes[at]);
            let after = bytes.get(start + OLD.len()).copied();
            let word = !before.is_some_and(|byte| byte.is_ascii_alphanumeric())
                && !after.is_some_and(|byte| byte.is_ascii_alphanumeric());
            // A camel-case part: a capital starts it, and the next part's capital or the end
            // of the name closes it.
            let camel = window[0].is_ascii_uppercase()
                && window[1..].iter().all(u8::is_ascii_lowercase)
                && (after.is_some_and(|byte| byte.is_ascii_uppercase())
                    || before.is_some_and(|byte| byte.is_ascii_lowercase())
                        && !after.is_some_and(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit()
                        }));
            word || camel
        })
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root exists")
}

fn tracked_files(root: &Path) -> Vec<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-z"])
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git ls-files failed");
    String::from_utf8(output.stdout)
        .expect("tracked paths are UTF-8")
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect()
}

fn may_keep(path: &str, line: &str) -> bool {
    match path {
        HASHED_FILE => line.trim() == HASHED_COMMENT,
        CORPUS => OLD_ROWS.contains(&line),
        _ => false,
    }
}

#[test]
fn the_earlier_runtime_name_is_only_where_it_is_listed() {
    let root = repository();
    let files = tracked_files(&root);
    assert!(files.iter().any(|path| path == CORPUS), "the walk is empty");
    let mut found = Vec::new();
    for path in &files {
        if KEEP_FILES.contains(&path.as_str()) {
            continue;
        }
        if names_old_runtime(path) {
            found.push(format!("{path}: the file name"));
        }
        // A tracked file that a checkout removed, or a link to a folder, has no text.
        let Ok(bytes) = std::fs::read(root.join(path)) else {
            continue;
        };
        if bytes.iter().take(8000).any(|byte| *byte == 0) {
            continue;
        }
        for (number, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            if names_old_runtime(line) && !may_keep(path, line) {
                let shown: String = line.trim().chars().take(120).collect();
                found.push(format!("{path}:{}: {shown}", number + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "the earlier runtime name is back in {} places:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn every_earlier_name_row_stays_in_the_command_corpus() {
    let corpus = std::fs::read_to_string(repository().join(CORPUS)).expect("the corpus reads");
    for row in OLD_ROWS {
        assert!(corpus.lines().any(|line| line == row), "{row} is gone");
    }
}

#[test]
fn the_search_finds_every_form_of_the_earlier_name() {
    for text in [
        "ncm",
        "the NCM tests",
        "ncm-server",
        "runtime.ncm.custom_path",
        "ncm_format",
        "an_ncm_row",
        "NcmSafetensors",
        "enum NcmCommand",
        "isNcm",
    ] {
        assert!(names_old_runtime(text), "{text}");
    }
    for text in [
        "syncMentions",
        "AsyncMutex",
        "-ncmoe",
        "gowzarGNCM6LcTg",
        "cursus-server",
    ] {
        assert!(!names_old_runtime(text), "{text}");
    }
}
