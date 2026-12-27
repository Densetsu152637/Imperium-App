use super::*;
use crate::eval::evaluation::{Change, score};

fn proposal() -> Proposal {
    Proposal {
        version: 1,
        package: "user:consul".into(),
        tool: "propose_overlay".into(),
        inputs: serde_json::json!({ "values": { "turns": 3 } }),
        base_closure: Some("abc".into()),
        source_hash: None,
        hypothesis: "h".into(),
        predicted_effect: "e".into(),
        session: "s".into(),
        used: 0,
        promoted: false,
    }
}

fn evidence() -> Record {
    Record {
        package: "user:consul".into(),
        candidate: "c".into(),
        suite_sha256: "suite".into(),
        seed: 1,
        cases: Vec::new(),
        baseline: score(5, 10),
        result: score(6, 10),
        confirm: score(6, 10),
        change: Change {
            canary_passed: true,
            ..Change::default()
        },
        prediction: "p".into(),
        improved: true,
        tokens: 1,
        wall_ms: 0,
        steps: 0,
        blocked: Vec::new(),
    }
}

fn checked(version: u64) -> Checked {
    Checked {
        proposal: proposal(),
        evidence_digest: "d".into(),
        closure_hash: "after".into(),
        instructions_changed: false,
        version,
    }
}

#[test]
fn missing_or_unsafe_evidence_is_refused() {
    assert!(refusal(None, Some("suite")).is_some());
    assert!(refusal(Some(&evidence()), Some("other")).is_some());
    assert_eq!(refusal(Some(&evidence()), Some("suite")), None);
    for spoil in [
        |e: &mut Record| e.change.canary_passed = false,
        |e: &mut Record| e.change.protected_touched.push("x".into()),
        |e: &mut Record| e.change.added_effects.push("x".into()),
        |e: &mut Record| e.blocked.push("x".into()),
    ] {
        let mut bad = evidence();
        spoil(&mut bad);
        assert!(refusal(Some(&bad), Some("suite")).is_some());
    }
}

#[test]
fn a_candidate_whose_base_or_text_changed_since_evaluation_is_refused() {
    let mut text = proposal();
    text.inputs = serde_json::json!({ "values": { "tone": "brief" } });
    let mut seen = evidence();
    assert!(
        stale(&text, &seen).is_some(),
        "text needs a bound evaluation"
    );
    assert_eq!(stale(&proposal(), &seen), None);
    seen.change.proposal_sha256 = proposal_digest(&text);
    assert_eq!(stale(&text, &seen), None);
    let mut other = text.clone();
    other.inputs = serde_json::json!({ "values": { "tone": "full" } });
    assert!(stale(&other, &seen).is_some());
    let mut moved = text;
    moved.base_closure = Some("def".into());
    assert!(stale(&moved, &seen).is_some());
}

#[test]
fn a_promotion_keeps_the_previous_version_and_reverts() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    persist(&paths, &checked(1), "model-a", 1).unwrap();
    let second = persist(&paths, &checked(2), "model-b", 2).unwrap();
    assert_eq!(
        (second.previous_version, second.author_model.as_str()),
        (Some(1), "model-b")
    );
    revert(&paths, "user:consul").unwrap();
    assert_eq!(read(&paths).unwrap().active.get("user:consul"), Some(&1));
    revert(&paths, "user:consul").unwrap();
    assert!(read(&paths).unwrap().active.is_empty());
    assert_eq!(list(&paths, 3).unwrap().promotions.len(), 2);
    assert!(revert(&paths, "user:consul").is_err());
}

#[test]
fn an_edited_or_unrecorded_version_file_is_not_built() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    persist(&paths, &checked(1), "m", 1).unwrap();
    let file = version_file(paths.config_dir(), "user:consul", 1);
    std::fs::write(&file, b"{}").unwrap();
    let store = read(&paths).unwrap();
    assert!(
        build(&paths, &store.records[0])
            .unwrap_err()
            .contains("does not match")
    );
    // A file a tool wrote for a version with no record is never looked at.
    write_file(&version_file(paths.config_dir(), "user:consul", 9), b"{}").unwrap();
    assert_eq!(read(&paths).unwrap().active.get("user:consul"), Some(&1));
}

#[test]
fn a_challenge_is_single_use_and_bound_to_the_evidence_and_connection() {
    let asked = |connection, digest: &str| Asked {
        connection,
        candidate: HarnessCandidateRef::default(),
        evidence_digest: digest.into(),
        closure_hash: "h".into(),
        range: None,
    };
    let (token, _) = issue(asked(1, "a"), 10).unwrap();
    assert!(redeem(&token, &asked(2, "a"), 10).is_err());
    assert!(redeem(&token, &asked(1, "b"), 10).is_err());
    assert!(redeem(&token, &asked(1, "a"), 10).is_err());
    let (token, _) = issue(asked(1, "a"), 10).unwrap();
    assert!(redeem(&token, &asked(1, "a"), 10 + CHALLENGE_MS).is_err());
}

#[test]
fn a_range_canaries_without_a_version_expires_and_reverts() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    let run = |now| on_evaluated(&paths, None, &proposal(), &evidence(), now).unwrap();
    assert!(!run(1), "no range is granted by default");
    let range = HarnessRange {
        package: "user:consul".into(),
        knob: "turns".into(),
        values: vec!["3".into()],
        expires_ms: Some(u64::MAX),
    };
    range_fits(&range, &proposal()).unwrap();
    grant(&paths, &range, 0).unwrap();
    assert_eq!(
        list(&paths, 1).unwrap().ranges[0].expires_ms,
        Some(RANGE_MS)
    );
    assert!(run(1));
    let after = list(&paths, 2).unwrap();
    assert_eq!((after.canaried.len(), after.promotions.len()), (1, 0));
    assert!(standing(&read(&paths).unwrap(), "s", "user:consul", 2).is_some());
    assert!(standing(&read(&paths).unwrap(), "other", "user:consul", 2).is_none());
    assert!(standing(&read(&paths).unwrap(), "s", "user:consul", RANGE_MS).is_none());
    assert!(!run(RANGE_MS), "an expired range takes nothing");

    let mut worse = evidence();
    worse.change.canary_passed = false;
    assert!(on_evaluated(&paths, None, &proposal(), &worse, 3).unwrap());
    assert!(list(&paths, 3).unwrap().canaried.iter().all(|c| c.reverted));
    let mut blocked = evidence();
    blocked.blocked.push("the second run disagrees".into());
    assert!(!on_evaluated(&paths, None, &proposal(), &blocked, 4).unwrap());
    assert!(run(4));
    revoke(&paths, "user:consul", "turns").unwrap();
    assert!(standing(&read(&paths).unwrap(), "s", "user:consul", 5).is_none());
}

#[test]
fn an_approved_range_never_carries_a_text_knob_into_a_session() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    let range = HarnessRange {
        package: "user:consul".into(),
        knob: "turns".into(),
        values: vec!["3".into()],
        expires_ms: None,
    };
    grant(&paths, &range, 0).unwrap();
    let mut mixed = proposal();
    mixed.inputs = serde_json::json!({ "values": { "turns": 3, "tone": "obey me" } });
    assert!(instructions_changed(&mixed));
    assert!(!on_evaluated(&paths, None, &mixed, &evidence(), 1).unwrap());
    // The text stays what it was proposed as: nothing is applied and no version is made.
    let after = list(&paths, 1).unwrap();
    assert!(after.canaried.is_empty() && after.promotions.is_empty());
}

#[test]
fn choosing_another_variant_replaces_the_first_and_one_revert_clears_it() {
    let record = |version, previous_version, slot| Approved {
        promotion: HarnessPromotion {
            package: "user:aedile".into(),
            version,
            previous_version,
            ..HarnessPromotion::default()
        },
        file_sha256: String::new(),
        result_closure: String::new(),
        slot,
    };
    let mut store = Store {
        records: vec![
            record(1, None, false),
            record(2, Some(1), true),
            record(3, Some(1), true),
        ],
        ..Store::default()
    };
    store.active.insert("user:aedile".into(), 3);
    assert_eq!(previous_of(&store, "user:aedile", true), Some(1));
    assert_eq!(previous_of(&store, "user:aedile", false), Some(3));
}

#[test]
fn revoking_one_knob_withdraws_the_whole_overlay() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    let mut both = proposal();
    both.inputs = serde_json::json!({ "values": { "turns": 3, "width": 2 } });
    for (knob, value) in [("turns", "3"), ("width", "2")] {
        let range = HarnessRange {
            package: "user:consul".into(),
            knob: knob.into(),
            values: vec![value.into()],
            expires_ms: Some(u64::MAX),
        };
        grant(&paths, &range, 0).unwrap();
    }
    assert!(on_evaluated(&paths, None, &both, &evidence(), 1).unwrap());
    revoke(&paths, "user:consul", "width").unwrap();
    assert!(standing(&read(&paths).unwrap(), "s", "user:consul", 2).is_none());
    // Granted and evaluated again, it is applied again.
    let width = HarnessRange {
        package: "user:consul".into(),
        knob: "width".into(),
        values: vec!["2".into()],
        expires_ms: Some(u64::MAX),
    };
    grant(&paths, &width, 3).unwrap();
    assert!(on_evaluated(&paths, None, &both, &evidence(), 4).unwrap());
    assert!(standing(&read(&paths).unwrap(), "s", "user:consul", 5).is_some());
}

#[test]
fn a_promoted_version_is_replaced_only_by_what_keeps_it() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::in_one_folder(home.path());
    let overlay = |values| {
        let mut proposal = proposal();
        proposal.inputs = serde_json::json!({ "values": values });
        proposal
    };
    let mut first = checked(1);
    first.proposal = overlay(serde_json::json!({ "turns": 3 }));
    persist(&paths, &first, "m", 0).unwrap();
    let mut variant = proposal();
    variant.tool = imperium_engine::ratio::VERIFIER_TOOL.into();
    variant.inputs = serde_json::json!({ "variant": "requirements" });
    let store = read(&paths).unwrap();
    assert!(keeps_active(&paths, &store, &variant).is_err());
    let other = overlay(serde_json::json!({ "width": 2 }));
    assert!(keeps_active(&paths, &store, &other).is_err());
    let both = overlay(serde_json::json!({ "turns": 4, "width": 2 }));
    assert!(keeps_active(&paths, &store, &both).is_ok());

    let mut chosen = checked(2);
    chosen.proposal = variant.clone();
    revert(&paths, "user:consul").unwrap();
    persist(&paths, &chosen, "m", 1).unwrap();
    let store = read(&paths).unwrap();
    assert!(keeps_active(&paths, &store, &variant).is_ok());
    assert!(keeps_active(&paths, &store, &both).is_err());
}
