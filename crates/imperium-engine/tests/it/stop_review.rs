//! Offline counterexamples for review stopping and evidence retention.

use std::collections::BTreeSet;

use serde_json::Value;

#[path = "stop_review/current.rs"]
mod current;
#[path = "stop_review/records.rs"]
mod records;
#[path = "stop_review/replay.rs"]
mod replay;
#[path = "stop_review/schedule.rs"]
mod schedule;

const INPUT: &[u8] = include_bytes!("stop_review/inputs.json");
const BASELINE: &[u8] = include_bytes!("stop_review/baseline.json");
const GOLDEN: &[u8] = include_bytes!("stop_review/outcomes.json");

#[test]
fn replay_vectors() {
    let vectors: records::Vectors = serde_json::from_slice(INPUT).expect("versioned input records");
    let golden: Value = serde_json::from_slice(GOLDEN).expect("static outcomes");
    assert_eq!(vectors.schema, "stop-review-input/1");
    assert_eq!(golden["schema"], "stop-review-outcomes/1");
    assert_eq!(vectors.task, "H-STOP-REVIEW");
    assert_eq!(golden["task"].as_str(), Some(vectors.task.as_str()));
    assert_eq!(
        golden["input_sha256"].as_str(),
        Some(current::sha256(INPUT).as_str()),
    );
    assert_eq!(
        golden["baseline_sha256"].as_str(),
        Some(current::sha256(BASELINE).as_str()),
    );

    let expected = golden["outcomes"].as_array().expect("one row per replay");
    let mut actual = Vec::new();
    for case in &vectors.cases {
        check_fixture_integrity(case);
        for &variant in &case.variants {
            for &order in &case.orders {
                actual.extend(replay::replay(case, variant, order));
            }
        }
    }
    assert_eq!(actual.len(), expected.len());
    for (row, expected) in actual.iter().zip(expected) {
        assert_eq!(
            row, expected,
            "case {}, event {}, variant {}, order {}",
            expected["case"], expected["event"], expected["variant"], expected["order"],
        );
    }
}

fn check_fixture_integrity(case: &records::Case) {
    let mut event_ids = BTreeSet::new();
    let mut revision_ids = BTreeSet::new();
    let mut witness_ids = BTreeSet::new();
    let mut defect_keys = BTreeSet::new();
    for defect in case.defects.values() {
        assert!(defect_keys.insert((&defect.input, &defect.deduction)));
        assert!(!defect.location.is_empty());
        assert!(!defect.impact.is_empty());
    }
    for event in &case.events {
        assert!(event_ids.insert(&event.event));
        assert!(revision_ids.insert(&event.revision));
        assert_eq!(
            current::sha256(event.artifact.as_bytes()),
            event.artifact_sha256,
            "fixture bytes for {}",
            event.event,
        );
        for observation in &event.observations {
            assert!(witness_ids.insert(&observation.id));
        }
    }
}

#[test]
fn both_display_cuts_leave_the_complete_verdict_intact() {
    let input: Value = serde_json::from_slice(INPUT).expect("input fixture");
    let mut display = input["cases"]
        .as_array()
        .expect("fixture cases")
        .iter()
        .find(|case| case["id"] == "display")
        .expect("display fixture")
        .clone();
    let events = display["events"].as_array().expect("display events");
    let [first, next, ..] = events.as_slice() else {
        panic!("expected twelve standing blockers and a fresh thirteenth");
    };
    let mut same_round = first.clone();
    // Move the thirteenth independently checked objection into the initial round
    // so that each display cut omits it. Keep its identity and confidence.
    same_round["artifact"] = next["artifact"].clone();
    same_round["artifact_sha256"] = next["artifact_sha256"].clone();
    let mut last = next["checks"][0].clone();
    last["revision"] = first["revision"].clone();
    let checks = same_round["checks"].as_array_mut().expect("initial checks");
    for check in checks.iter_mut() {
        check["artifact_sha256"] = next["artifact_sha256"].clone();
    }
    checks.push(last);
    display["events"] = serde_json::json!([same_round]);

    let case = serde_json::from_value(display).expect("all-fresh display fixture");
    let outcome = &replay::replay(&case, records::Variant::Ordinary, records::Order::Forward)[0];
    assert_eq!(outcome["verdict"], "reject");
    let open = outcome["open"].as_array().expect("complete findings");
    assert_eq!(open.len(), 13);
    assert!(open.iter().any(|id| id == "b13"));
    for field in ["fresh_displayed", "displayed"] {
        let shown = outcome[field].as_array().expect("display findings");
        assert_eq!(shown.len(), 12);
        assert!(!shown.iter().any(|id| id == "b13"));
    }
}
