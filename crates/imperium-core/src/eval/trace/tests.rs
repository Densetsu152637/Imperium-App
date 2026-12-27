use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::freeze::digest;
use super::*;

const FIXTURE: &str = include_str!("fixture.json");

fn name(text: &str) -> Name {
    Name::new(text).expect("a name")
}

fn names(texts: &[&str]) -> BTreeSet<Name> {
    texts.iter().map(|t| name(t)).collect()
}

fn frozen() -> Frozen {
    Frozen {
        model: name("fixture-model"),
        checkpoint: name("fixture-checkpoint"),
        profile: name("cpu-fixture"),
        services: names(&["search"]),
        reference_index: name(&digest(b"index")),
        visual: Some(Visual {
            preprocessing: name("pre-1"),
            encoder: name("enc-1"),
            adapter: name("ada-1"),
            route: name("route-1"),
        }),
        scores: names(&["elapsed", "quality"]),
        capabilities: names(&["vision"]),
        unseen_families: names(&["held-out"]),
    }
}

fn value() -> Value {
    serde_json::from_str(FIXTURE).expect("the fixture is JSON")
}

fn run(trace: &Value) -> Result<(Trace, Accounting), Refusal> {
    check(&trace.to_string(), &frozen(), &freeze(), Mode::Fixture)
}

/// The rule that refuses the fixture after `change`.
fn refused(change: impl FnOnce(&mut Value)) -> &'static str {
    let mut trace = value();
    change(&mut trace);
    run(&trace).expect_err("refused").rule
}

#[test]
fn the_fixture_adds_up_and_is_no_live_result() {
    let (trace, accounting) = run(&value()).expect("accepted");
    assert_eq!(trace.runtime.profile.name.as_str(), "cpu-fixture");
    assert_eq!(accounting.totals.elapsed_ms, 100);
    assert_eq!(accounting.totals.settled_micro_usd, 120);
    assert_eq!(accounting.totals.child_calls, 1);
    assert_eq!(accounting.totals.errors, 1);
    assert_eq!(accounting.totals.cancellations, 1);
    assert!(!accounting.live_result);
    let again = serde_json::to_value(&trace).expect("serializes");
    assert_eq!(again, value());
}

#[test]
fn a_fixture_is_cpu_only_and_never_evaluation_evidence() {
    for (key, bad) in [
        ("gpu", json!(true)),
        ("downloads", json!(1)),
        ("live_model", json!(true)),
        ("measured", json!(true)),
        ("predicted_per_second", json!(0.0)),
    ] {
        refused(|t| t["runtime"][key] = bad);
    }
    refused(|t| t["runtime"]["profile"]["name"] = json!("other"));
    let result = check(FIXTURE, &frozen(), &freeze(), Mode::Evaluation);
    assert!(result.is_err());
}

#[test]
fn unknown_fields_and_prose_are_refused_without_echoing_them() {
    let mut trace = value();
    trace["activities"][0]["thought"] = json!("private words");
    let refusal = run(&trace).expect_err("refused");
    assert!(!refusal.to_string().contains("private"));
    refused(|t| t["activities"][0]["actor"] = json!("a sentence of thought"));
    refused(|t| t["binding"]["sampling"] = Value::Null);
}

#[test]
fn models_services_and_components_cannot_be_substituted() {
    refused(|t| t["activities"][3]["actor"] = json!("helper-model"));
    refused(|t| t["activities"][4]["actor"] = json!("captioner"));
    refused(|t| t["activities"][1]["actor"] = json!("other-encoder"));
    refused(|t| t["binding"]["model"] = json!("other-model"));
    refused(|t| t["fingerprint"]["visual"]["encoder"] = json!("enc-2"));
    refused(|t| t["fingerprint"]["visual"] = Value::Null);
    refused(|t| t["fingerprint"]["weights"] = json!(digest(b"weights")));
    refused(|t| t["task"]["workflow_digest"] = json!(digest(b"edited")));
}

#[test]
fn feature_work_is_metered_and_not_reused() {
    refused(|t| t["activities"][1]["features"]["cache_hit"] = json!(true));
    refused(|t| t["activities"][1]["charges"] = json!([]));
    refused(|t| t["task"]["images"] = json!(2));
    refused(|t| t["activities"][2]["state"] = json!("reset-0"));
}

#[test]
fn double_charges_missing_costs_and_lost_evidence_fail() {
    refused(|t| t["charges"][1]["transaction"] = json!("tx-alloc"));
    refused(|t| t["activities"][6]["charges"] = json!([]));
    refused(|t| t["activities"][3]["child_calls"] = json!(2));
    refused(|t| t["activities"][4]["charges"] = json!(["gone"]));
    refused(|t| t["charges"][0]["settled_micro_usd"] = json!(1000));
    refused(|t| {
        t["activities"].as_array_mut().expect("list").remove(0);
    });
    assert_eq!(
        refused(|t| t["totals"]["retries"] = json!(2)),
        "stated totals differ from the trace (lost or twice counted work)"
    );
}

#[test]
fn cancellation_lost_receipts_and_stale_delivery_are_replayed_as_failures() {
    refused(|t| t["attempts"][1]["status"] = json!("cancelled"));
    refused(|t| {
        t["deliveries"][1]["delivered"]
            .as_object_mut()
            .expect("object")
            .remove("receipt");
    });
    refused(|t| t["deliveries"][1]["delivered"]["revision"] = json!(1));
    refused(|t| t["deliveries"][1]["delivered"]["digest"] = json!(digest(b"other")));
    refused(|t| t["deliveries"][1]["effects"][0]["seq"] = json!(1));
    refused(|t| t["deliveries"][1]["offered"] = json!(false));
    refused(|t| t["deliveries"][1]["task_id"] = json!("task-2"));
}

#[test]
fn absence_is_explicit() {
    refused(|t| {
        t["scores"].as_object_mut().expect("map").remove("quality");
    });
    refused(|t| t["capabilities"]["app"] = json!({}));
    let mut trace = value();
    trace["scores"]["quality"] = json!({ "status": "redacted" });
    assert!(run(&trace).is_ok());
}

#[test]
fn a_set_covers_every_workflow_and_an_unseen_family_without_reuse() {
    let traces: Vec<String> = freeze()
        .workflows
        .iter()
        .enumerate()
        .map(|(index, workflow)| {
            let mut t = value();
            let receipt = format!("reset-{index}-x");
            t["task"]["root_outcome_id"] = json!(format!("root-{index}"));
            t["task"]["workflow"] = json!(workflow.name);
            t["task"]["workflow_digest"] = json!(workflow.digest);
            t["reset"]["receipt"] = json!(receipt);
            for activity in t["activities"].as_array_mut().expect("list") {
                activity["state"] = json!(receipt);
            }
            for charge in t["charges"].as_array_mut().expect("list") {
                charge["transaction"] =
                    json!(format!("{index}-{}", charge["id"].as_str().unwrap()));
            }
            t.to_string()
        })
        .collect();
    let all: Vec<&str> = traces.iter().map(String::as_str).collect();
    let set = |traces: &[&str], frozen: &Frozen| {
        check_set(traces, frozen, &freeze(), Mode::Fixture).map(|a| a.len())
    };
    assert_eq!(set(&all, &frozen()), Ok(5));
    assert!(set(&all[1..], &frozen()).is_err());
    assert!(set(&[all[0], all[0]], &frozen()).is_err());
    let mut seen = frozen();
    seen.unseen_families = names(&["other"]);
    assert!(set(&all, &seen).is_err());
}

#[test]
fn the_freeze_covers_the_five_workflows_and_detects_changes() {
    let freeze = freeze();
    let listed: Vec<&str> = freeze.workflows.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(
        listed,
        ["emperor", "consul", "aedile", "apparitor", "quaestor"]
    );
    for workflow in &freeze.workflows {
        assert_eq!(
            FrozenWorkflow::package_digest(&workflow.files),
            workflow.digest
        );
    }
    let one = FrozenWorkflow {
        name: "x".into(),
        digest: String::new(),
        files: BTreeMap::from([("a".to_owned(), digest(b"line\n"))]),
    };
    let files = |content: &[u8]| BTreeMap::from([("a".to_owned(), content.to_vec())]);
    assert!(one.matches(&files(b"line\r\n")));
    assert!(!one.matches(&files(b"lines\n")));
}
