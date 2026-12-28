//! The pinned R-RESERVE vectors: every copied file is checked against its digest before use.

use super::{fixture, hex, sha256};

/// The Ratio commit the files under `stop_meter/` were copied from.
pub(super) const SOURCE_COMMIT: &str = "a698bd30";

pub(super) const SUMS: &str = include_str!("SHA256SUMS");
const COPIED: &str = include_str!("VENDORED.sha256");

macro_rules! files {
    ($($name:literal),+ $(,)?) => { [$(($name, include_str!($name))),+] };
}

const EVENTS: [(&str, &str); 24] = files![
    "approvals.events",
    "deadlines.events",
    "draining.events",
    "expiry.events",
    "growth-unknown.events",
    "growth.events",
    "headroom.events",
    "producer-deadline.events",
    "producer-drain-fit.events",
    "producer-drain-overdue.events",
    "producer-first.events",
    "producer-overrun.events",
    "producer-peer-first.events",
    "producer-receipt-overrun.events",
    "producer-recheck.events",
    "producer-slot.events",
    "producer-target.events",
    "receipts.events",
    "reforecast.events",
    "retry-after.events",
    "retry-before.events",
    "retry-overrun.events",
    "retry-unprotected.events",
    "withdrawal.events",
];

const SOURCES: [(&str, &str); 6] = files![
    "README.md",
    "SHA256SUMS",
    "fixture.rs",
    "model.rs",
    "model/budget.rs",
    "model/lifecycle.rs",
];

fn digest<'a>(manifest: &'a str, file: &str) -> &'a str {
    manifest
        .lines()
        .filter_map(|line| line.split_once("  "))
        .find_map(|(sum, name)| (name == file).then_some(sum))
        .unwrap_or_else(|| panic!("no checksum for {file}"))
}

#[test]
fn the_copied_files_match_their_recorded_digests() {
    assert_eq!(COPIED.lines().count(), SOURCES.len());
    for (name, text) in SOURCES {
        assert_eq!(
            hex(&sha256(text.as_bytes())),
            digest(COPIED, name),
            "{name} differs from Ratio {SOURCE_COMMIT}"
        );
    }
    assert_eq!(SUMS.lines().count(), EVENTS.len());
}

#[test]
fn the_pinned_vectors_replay_against_the_reference_model() {
    for (file, text) in EVENTS {
        let scenario = file.strip_suffix(".events").expect("an events file");
        // `replay` refuses a wrong digest or identity, then compares every expected verdict.
        fixture::replay(text, digest(SUMS, file), scenario);
    }
}
