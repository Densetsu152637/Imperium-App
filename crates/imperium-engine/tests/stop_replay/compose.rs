//! One versioned event sequence, keyed by task, event, revision, candidate and attempt, composed
//! from the H-STOP-REVIEW observations and the H-STOP-METER attempt records.
//!
//! The pinned R-STOP verdict vectors are not in this folder, so no verdict source exists here and
//! a composed sequence is never a live candidate.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::digest;

pub(super) const SCHEMA: &str = "app-stop-replay/1";
const METER_SCHEMA: &str = "app-stop-meter/1";
const METER_COMMIT: &str = "a698bd30";
const METER_SUMS: &str = include_str!("../stop_meter/SHA256SUMS");
const OUTCOMES: &str = include_str!("../stop_review/outcomes.json");
const INPUTS: &str = include_str!("../stop_review/inputs.json");
const BASELINE: &str = include_str!("../stop_review/baseline.json");

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    pub task: String,
    pub event: String,
    pub revision: String,
    pub candidate: String,
    pub attempt: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Source {
    Review,
    Meter,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Reject {
    Schema,
    Digest,
    MixedRevision,
    Malformed,
}

#[derive(Default, Debug)]
pub(super) struct Sequence {
    revisions: BTreeMap<(String, String), String>,
    /// Every entry comes from a scripted source. No host capability is verified anywhere here.
    pub simulated: BTreeMap<Key, BTreeSet<Source>>,
}

impl Sequence {
    pub(super) fn add(&mut self, key: Key, source: Source) -> Result<(), Reject> {
        let revision = self
            .revisions
            .entry((key.task.clone(), key.event.clone()))
            .or_insert_with(|| key.revision.clone());
        if *revision != key.revision {
            return Err(Reject::MixedRevision);
        }
        self.simulated.entry(key).or_default().insert(source);
        Ok(())
    }

    /// Why this sequence cannot justify a live route. It is never empty.
    pub(super) fn live_blockers(&self) -> Vec<&'static str> {
        vec![
            "no pinned R-STOP verdict vectors",
            "no verified host capability",
            "no verified receiver parity",
        ]
    }
}

fn text(value: &Value, field: &str) -> Result<String, Reject> {
    value[field]
        .as_str()
        .map(str::to_owned)
        .ok_or(Reject::Malformed)
}

pub(super) fn add_review(
    sequence: &mut Sequence,
    outcomes: &str,
    inputs: &str,
    baseline: &str,
) -> Result<(), Reject> {
    let file: Value = serde_json::from_str(outcomes).map_err(|_| Reject::Malformed)?;
    if file["schema"] != "stop-review-outcomes/1" {
        return Err(Reject::Schema);
    }
    if file["input_sha256"] != digest(inputs.as_bytes())
        || file["baseline_sha256"] != digest(baseline.as_bytes())
    {
        return Err(Reject::Digest);
    }
    let task = text(&file, "task")?;
    for outcome in file["outcomes"].as_array().ok_or(Reject::Malformed)? {
        for attempt in outcome["attempts"].as_array().ok_or(Reject::Malformed)? {
            let key = Key {
                task: task.clone(),
                event: text(outcome, "event")?,
                revision: text(outcome, "revision")?,
                candidate: text(outcome, "subject")?,
                attempt: attempt.as_str().ok_or(Reject::Malformed)?.to_owned(),
            };
            sequence.add(key, Source::Review)?;
        }
    }
    Ok(())
}

/// Reads one H-STOP-METER export: a header, records and a trailer digest over the lines before it.
pub(super) fn add_meter(sequence: &mut Sequence, export: &str) -> Result<(), Reject> {
    let (body, trailer) = export
        .trim_end()
        .rsplit_once('\n')
        .ok_or(Reject::Malformed)?;
    let trailer: Value = serde_json::from_str(trailer).map_err(|_| Reject::Malformed)?;
    if trailer["records_sha256"] != digest(format!("{body}\n").as_bytes()) {
        return Err(Reject::Digest);
    }
    let mut lines = body
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).map_err(|_| Reject::Malformed));
    let header = lines.next().ok_or(Reject::Malformed)??;
    if header["schema"] != METER_SCHEMA || header["source_commit"] != METER_COMMIT {
        return Err(Reject::Schema);
    }
    if header["vectors_sha256"] != digest(METER_SUMS.as_bytes()) {
        return Err(Reject::Digest);
    }
    let scenario = text(&header, "scenario")?;
    for record in lines {
        let record = record?;
        // A record without a send (an unsupported path) has no attempt to join.
        let Some(attempt) = record["physical_attempt"].as_u64() else {
            continue;
        };
        let key = Key {
            task: "H-STOP-METER".into(),
            event: text(&record, "path")?,
            revision: METER_COMMIT.into(),
            candidate: scenario.clone(),
            attempt: attempt.to_string(),
        };
        sequence.add(key, Source::Meter)?;
    }
    Ok(())
}

/// A scripted export in the meter's format.
fn meter_export(commit: &str) -> String {
    let header = json!({"schema": METER_SCHEMA, "scenario": "chat", "source_commit": commit,
        "vectors_sha256": digest(METER_SUMS.as_bytes())});
    let record = json!({"path": "chat", "physical_attempt": 0, "measured": 4});
    let unsupported = json!({"path": "continuation", "disposition": "unsupported"});
    let body = format!("{header}\n{record}\n{unsupported}\n");
    let trailer = json!({"records_sha256": digest(body.as_bytes())});
    format!("{body}{trailer}\n")
}

#[test]
fn review_and_meter_records_compose_into_one_keyed_sequence() {
    assert_eq!(SCHEMA, "app-stop-replay/1");
    let mut sequence = Sequence::default();
    add_review(&mut sequence, OUTCOMES, INPUTS, BASELINE).unwrap();
    add_meter(&mut sequence, &meter_export(METER_COMMIT)).unwrap();
    for source in [Source::Review, Source::Meter] {
        assert!(sequence.simulated.values().any(|s| s.contains(&source)));
    }
    assert!(!sequence.live_blockers().is_empty());
}

#[test]
fn incompatible_digests_schemas_and_revisions_are_rejected() {
    let mut sequence = Sequence::default();
    let changed = format!("{INPUTS} ");
    assert_eq!(
        add_review(&mut sequence, OUTCOMES, &changed, BASELINE),
        Err(Reject::Digest)
    );
    let changed = meter_export(METER_COMMIT).replace("\"measured\":4", "\"measured\":5");
    assert_eq!(add_meter(&mut sequence, &changed), Err(Reject::Digest));
    assert_eq!(
        add_meter(&mut sequence, &meter_export("00000000")),
        Err(Reject::Schema)
    );
    assert!(sequence.simulated.is_empty());

    let key = |revision: &str| Key {
        task: "t".into(),
        event: "e".into(),
        revision: revision.into(),
        candidate: "c".into(),
        attempt: "a".into(),
    };
    sequence.add(key("1"), Source::Review).unwrap();
    assert_eq!(
        sequence.add(key("2"), Source::Meter),
        Err(Reject::MixedRevision)
    );
}
