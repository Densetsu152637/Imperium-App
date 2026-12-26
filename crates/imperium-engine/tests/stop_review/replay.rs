//! Reference behavior for the scripted variants. The shipped baseline runs in current.rs.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::records::{
    Case, Check, CheckResult, Confidence, Event, Observation, Order, Prediction, Variant,
};
use super::schedule::{Queue, schedule};

const DISPLAY_LIMIT: usize = 12;
const REJECT_CONFIDENCE_COUNT: usize = 3;

#[derive(Default)]
struct Ledger<'a> {
    active: BTreeMap<&'a str, Confidence>,
    uncertain: BTreeSet<&'a str>,
    captured: BTreeMap<&'a str, (&'a Observation, &'static str)>,
    withdrawn: BTreeSet<&'a str>,
}

fn bound(case: &Case, event: &Event, check: &Check) -> bool {
    case.defects.contains_key(&check.defect)
        && check.subject == case.subject
        && check.revision == event.revision
        && check.artifact_sha256 == event.artifact_sha256
        && event.checks.iter().filter(|row| row.id == check.id).count() == 1
}

fn apply_checks<'a>(ledger: &mut Ledger<'a>, case: &Case, event: &'a Event) {
    let mut passed = BTreeSet::new();
    let mut failed = BTreeMap::new();
    let mut lost = BTreeSet::new();
    for check in &event.checks {
        let defect = check.defect.as_str();
        if !bound(case, event, check) {
            lost.insert(defect);
            continue;
        }
        match check.result {
            CheckResult::Measured { expected, actual } if expected == actual => {
                passed.insert(defect);
            }
            CheckResult::Measured { .. } => {
                failed
                    .entry(defect)
                    .and_modify(|confidence: &mut Confidence| {
                        *confidence = (*confidence).max(check.confidence);
                    })
                    .or_insert(check.confidence);
            }
            CheckResult::Lost => {
                lost.insert(defect);
            }
        }
    }

    // An observed failure wins over a simultaneous pass. An unavailable check
    // leaves an explicit gap even if earlier rounds already raised this defect.
    for defect in passed {
        if !failed.contains_key(defect) {
            ledger.active.remove(defect);
            ledger.uncertain.remove(defect);
        }
    }
    for (defect, confidence) in failed {
        ledger.active.insert(defect, confidence);
        ledger.uncertain.remove(defect);
    }
    ledger.uncertain.extend(lost);
}

fn authenticated_origin<'a>(case: &'a Case, observation: &Observation) -> Option<&'a str> {
    case.origins
        .get(&observation.source)
        .and_then(Option::as_deref)
        .filter(|origin| Some(*origin) == observation.origin.as_deref())
}

fn disposition(case: &Case, event: &Event, observation: &Observation) -> &'static str {
    if !case.origins.contains_key(&observation.source) {
        return "unknown_identity";
    }
    if observation.revision != event.revision || !case.defects.contains_key(&observation.defect) {
        return "invalid_binding";
    }
    if let Some(check_id) = &observation.check {
        let check = event.checks.iter().find(|row| row.id == *check_id);
        return match check {
            Some(check) if check.defect == observation.defect && bound(case, event, check) => {
                match check.result {
                    CheckResult::Measured { expected, actual } if expected == actual => {
                        "verified_pass"
                    }
                    CheckResult::Measured { .. } => "verified_fail",
                    CheckResult::Lost => "lost_evidence",
                }
            }
            _ => "invalid_binding",
        };
    }
    if observation.prediction == Prediction::Fail {
        return "missing_receipt";
    }
    if authenticated_origin(case, observation).is_some() {
        "reported"
    } else {
        "untrusted_lineage"
    }
}

fn capture<'a>(ledger: &mut Ledger<'a>, case: &Case, event: &'a Event, order: Order) {
    let mut observations: Vec<_> = event.observations.iter().collect();
    if matches!(order, Order::Reverse) {
        observations.reverse();
    }
    for observation in observations {
        let disposition = disposition(case, event, observation);
        if matches!(
            disposition,
            "invalid_binding" | "unknown_identity" | "lost_evidence" | "missing_receipt"
        ) {
            ledger.uncertain.insert(&observation.defect);
        }
        // Keep the original association even if the author later withdraws it.
        match ledger.captured.entry(&observation.id) {
            Entry::Vacant(entry) => {
                entry.insert((observation, disposition));
            }
            Entry::Occupied(_) => {
                ledger.uncertain.insert(&observation.defect);
            }
        }
    }
    ledger
        .withdrawn
        .extend(event.withdrawals.iter().map(String::as_str));
}

fn agreement(
    case: &Case,
    event: &Event,
    ledger: &Ledger<'_>,
    variant: Variant,
) -> BTreeMap<String, [usize; 2]> {
    let mut votes = BTreeMap::<_, BTreeSet<_>>::new();
    for (id, (observation, disposition)) in &ledger.captured {
        if ledger.withdrawn.contains(id)
            || observation.revision != event.revision
            || !matches!(*disposition, "reported" | "verified_fail" | "verified_pass")
        {
            continue;
        }
        if let Some(origin) = authenticated_origin(case, observation) {
            let identity = if variant == Variant::DebateLineage {
                origin
            } else {
                observation.source.as_str()
            };
            votes
                .entry(observation.defect.clone())
                .or_default()
                .insert((observation.prediction, identity));
        }
    }
    votes
        .into_iter()
        .map(|(defect, entries)| (defect, agreement_counts(&entries)))
        .collect()
}

fn agreement_counts(entries: &BTreeSet<(Prediction, &str)>) -> [usize; 2] {
    // A self-contradictory origin corroborates neither prediction.
    [Prediction::Pass, Prediction::Fail].map(|prediction| {
        entries
            .iter()
            .filter(|(side, identity)| {
                let opposite = match side {
                    Prediction::Pass => Prediction::Fail,
                    Prediction::Fail => Prediction::Pass,
                };
                *side == prediction && !entries.contains(&(opposite, *identity))
            })
            .count()
    })
}

fn verdict(ledger: &Ledger<'_>, queue: &Queue<'_>) -> &'static str {
    if !queue.failed.is_empty() || !ledger.uncertain.is_empty() {
        return "incomplete";
    }
    if ledger.active.is_empty() {
        return "accept";
    }
    let high = ledger
        .active
        .values()
        .filter(|level| **level == Confidence::High)
        .count();
    if high >= REJECT_CONFIDENCE_COUNT {
        "reject"
    } else {
        "revise"
    }
}

fn write_outcome(
    ledger: &Ledger<'_>,
    case: &Case,
    event: &Event,
    variant: Variant,
    order: Order,
    queue: Queue<'_>,
) -> Value {
    let verdict = verdict(ledger, &queue);
    let open: Vec<_> = ledger.active.keys().collect();
    let displayed: Vec<_> = open.iter().take(DISPLAY_LIMIT).collect();
    let fresh: BTreeSet<_> = event
        .checks
        .iter()
        .filter(|check| {
            bound(case, event, check)
                && matches!(check.result, CheckResult::Measured { expected, actual } if expected != actual)
        })
        .map(|check| &check.defect)
        .collect();
    let fresh_displayed: Vec<_> = fresh.into_iter().take(DISPLAY_LIMIT).collect();
    let audit: BTreeMap<_, _> = ledger
        .captured
        .iter()
        .map(|(id, (_, disposition))| (*id, *disposition))
        .collect();
    json!({
        "case": case.id, "event": event.event, "revision": event.revision, "subject": case.subject,
        "variant": variant, "order": order, "verdict": verdict,
        "artifact_sha256": event.artifact_sha256, "fresh_displayed": fresh_displayed,
        "open": open, "displayed": displayed, "uncertain": ledger.uncertain,
        "audit": audit, "withdrawn": ledger.withdrawn, "agreement": agreement(case, event, ledger, variant),
        "attempts": queue.attempts, "failed_methods": queue.failed, "queue_units": queue.units,
        "advice_lost": queue.advice_lost,
    })
}

pub(super) fn replay(case: &Case, variant: Variant, order: Order) -> Vec<Value> {
    let mut ledger = Ledger::default();
    case.events
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let queue = schedule(case, event, index > 0, variant);
            apply_checks(&mut ledger, case, event);
            capture(&mut ledger, case, event, order);
            write_outcome(&ledger, case, event, variant, order, queue)
        })
        .collect()
}
