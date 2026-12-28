//! The Consul harness, run on Ratio's scripted host (stage 12, spec draft 0.21).
//!
//! Model calls are answered in call order. Each test first asserts that order through each call's
//! system prompt, then gives the replies in that order.

use harness_driver::{Ran, run, run_denied, run_when};
use serde_json::Value;

const EMPTY: &str = r#"{"findings": []}"#;
const NO_CLAIMS: &str = r#"{"claims": []}"#;

/// The method each call belongs to, from a phrase of its frozen system prompt.
fn method_of(system: &str) -> &'static str {
    let table = [
        ("small enough to check", "granularity"),
        ("what kind of", "critical_questions"),
        ("does a rule actually license", "warrant"),
        ("what defeats", "defeaters"),
        ("in what concrete situation", "counter_model"),
        ("rest only on other", "coherence"),
        ("Copy out each claim", "grounding"),
        ("Copy out what can be re-checked", "reproduce"),
        ("Name the strongest alternative", "rivals"),
        ("given your earlier critique", "delta"),
        ("has passed review", "improve"),
        ("careful assistant called by a program", "think"),
    ];
    table
        .iter()
        .find(|(phrase, _)| system.contains(phrase))
        .map_or("?", |(_, m)| m)
}

fn order(ran: &Ran) -> Vec<&'static str> {
    ran.systems.iter().map(|s| method_of(s)).collect()
}

fn findings(c: &Value) -> &Vec<Value> {
    c["findings"].as_array().expect("findings")
}

/// The methods that called the model, sorted: they run side by side, so their order is no contract.
fn called(ran: &Ran) -> Vec<&'static str> {
    let mut methods = order(ran);
    methods.sort_unstable();
    methods
}

/// The methods that call the model for the clean plan. It cites no URL, so grounding asks nothing.
const PLAN_METHODS: [&str; 6] =
    ["counter_model", "critical_questions", "defeaters", "granularity", "rivals", "warrant"];

/// Phrases of the delta review's and the improvement pass's frozen system prompts.
const DELTA: &str = "given your earlier critique";
const IMPROVE: &str = "has passed review";
/// A phrase of the verify pass's frozen system prompt (`think.verify`).
const VERIFY: &str = "careful assistant called by a program";
const SUPPORTED: &str = r#"{"status": "supported", "citations": [1], "reasons": "The quote says so."}"#;
const REFUTED: &str = r#"{"status": "refuted", "citations": [1], "reasons": "The quote says the opposite."}"#;
const UNKNOWN: &str = r#"{"status": "unknown", "citations": [], "reasons": "The quote does not say."}"#;

/// The replies of a report review: `first`, then one for each method that calls the model whatever
/// the report says.
fn report_replies<'a>(first: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut all = first.to_vec();
    all.extend([
        ("does a rule actually license", EMPTY),
        ("rest only on other", EMPTY),
        ("what defeats", EMPTY),
    ]);
    all
}

/// The replies of a clean plan review, each named by the phrase of its method's prompt, after
/// `first`. A reply that names its call does not depend on the order the methods run in, which
/// matters once a method makes a verify call of its own.
fn plan_replies<'a>(first: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut all = first.to_vec();
    all.extend([
        ("small enough to check", EMPTY),
        ("what kind of", EMPTY),
        ("does a rule actually license", EMPTY),
        ("what defeats", EMPTY),
        ("in what concrete situation", EMPTY),
        ("Name the strongest alternative", "none"),
    ]);
    all
}

/// One finding of a model-pass method, with the extra fields `extra` (a quote, or `absent`).
fn finding_json(location: &str, impact: &str, extra: &str) -> String {
    format!(
        r#"{{"findings": [{{"severity": "acceptance_changing", "location": "{location}", "impact": "{impact}",
            "confidence": "high", "basis": "check", "fix_or_check": "Fix it.", {extra}}}]}}"#
    )
}

fn verify_calls(ran: &Ran) -> usize {
    order(ran).iter().filter(|m| **m == "think").count()
}

#[test]
fn a_clean_plan_is_accepted_by_seven_separate_methods() {
    // Six of the seven ask the model: grounding finds no cited URL and asks nothing.
    let ran = run_when("clean_plan", &plan_replies(&[]));
    assert_eq!(called(&ran), PLAN_METHODS);
    let c = ran.json();
    assert_eq!(c["verdict"], "accept");
    assert!(findings(&c).is_empty());
    assert_eq!(c["failed"], serde_json::json!([]));
    assert_eq!(c["methods"].as_array().unwrap().len(), 7, "precedent is skipped headless");
}

#[test]
fn each_method_prompt_holds_only_its_own_question() {
    let ran = run_when("clean_plan", &plan_replies(&[]));
    for s in &ran.systems {
        let others = ["small enough to check", "what defeats", "does a rule actually license"];
        let n = others.iter().filter(|p| s.contains(*p)).count();
        assert!(n <= 1, "a method's prompt holds another method's question: {s}");
    }
}

#[test]
fn the_persona_slot_reaches_the_model_pass_methods_only_when_on() {
    let on = run_when("clean_plan", &plan_replies(&[]));
    let off = run_when("clean_plan_no_persona", &plan_replies(&[]));
    let with = |r: &Ran| r.systems.iter().filter(|s| s.contains("after Machiavelli")).count();
    assert_eq!(with(&on), 5, "granularity, critical questions, warrant, defeaters, counter-model");
    assert_eq!(with(&off), 0);
    assert_eq!(on.json()["findings"], off.json()["findings"]);
}

#[test]
fn a_planted_finding_reaches_the_critique_with_its_method() {
    let planted = r#"{"findings": [{"severity": "acceptance_changing", "location": "Step 2",
        "impact": "Copying while writes continue loses rows.", "confidence": "high",
        "basis": "check", "fix_or_check": "Freeze writes or dual-write first.",
        "quote": "Copy the rows to MySQL."}]}"#;
    let ran = run_when("clean_plan", &plan_replies(&[("does a rule actually license", planted), (VERIFY, SUPPORTED)]));
    assert_eq!(verify_calls(&ran), 1, "{:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["verdict"], "revise");
    let f = &findings(&c)[0];
    assert_eq!((f["id"].as_str(), f["method"].as_str()), (Some("f1"), Some("warrant")));
}

#[test]
fn a_citation_the_model_invents_is_dropped_and_its_finding_becomes_judgement() {
    let invented = r#"{"findings": [{"severity": "improvement", "location": "Step 1",
        "impact": "The restore test is not timed.", "confidence": "medium", "basis": "source",
        "fix_or_check": "Time the restore.", "sources": ["https://invented.example/x"],
        "quote": "Back up PostgreSQL and test a restore."}]}"#;
    let ran = run_when("clean_plan", &plan_replies(&[("what defeats", invented), (VERIFY, UNKNOWN)]));
    let c = ran.json();
    let f = &findings(&c)[0];
    assert_eq!(f["method"], "defeaters");
    assert_eq!(f["sources"], serde_json::json!([]));
    assert_eq!(f["basis"], "judgement");
    assert_eq!(c["verdict"], "accept", "an improvement never blocks");
}

#[test]
fn a_blank_finding_is_dropped() {
    let blank = r#"{"findings": [{"severity": "acceptance_changing", "location": " ",
        "impact": "Something.", "confidence": "high", "basis": "check", "fix_or_check": "x",
        "quote": "Copy the rows to MySQL."}]}"#;
    let ran = run_when("clean_plan", &plan_replies(&[("small enough to check", blank), (VERIFY, UNKNOWN)]));
    let c = ran.json();
    assert!(findings(&c).is_empty());
    assert_eq!(c["verdict"], "accept");
}

#[test]
fn a_source_outside_the_given_ones_is_found_at_its_claim_without_the_models_word() {
    let claims = r#"{"claims": [{"claim": "Set the pool size to 20", "url": "https://docs.example/a", "location": "Claim 1"}]}"#;
    let verified = r#"{"status": "supported", "citations": [1], "reasons": "10 to 50 allows 20."}"#;
    let ran = run_when("report", &report_replies(&[(CLAIMS, claims), (VERIFY, verified)]));
    assert_eq!(called(&ran), ["coherence", "defeaters", "grounding", "think", "warrant"]);
    let c = ran.json();
    assert_eq!(c["verdict"], "revise");
    let f = &findings(&c)[0];
    assert_eq!(f["method"], "grounding");
    assert_eq!(f["location"], "Claim 2");
    assert_eq!(f["basis"], "check");
}

#[test]
fn a_claim_its_own_source_refutes_is_a_source_finding() {
    let claims = r#"{"claims": [{"claim": "Set the pool size to 20", "url": "https://docs.example/a", "location": "Claim 1"}]}"#;
    let refuted = r#"{"status": "refuted", "citations": [1], "reasons": "The source says 10 to 50; 20 is fine, but the claim says 5."}"#;
    let c = run_when("report", &report_replies(&[(CLAIMS, claims), (VERIFY, refuted)])).json();
    let f = findings(&c)
        .iter()
        .find(|f| f["basis"] == "source")
        .expect("a source finding");
    assert_eq!(f["location"], "Claim 1");
    assert_eq!(f["sources"], serde_json::json!(["https://docs.example/a"]));
}

/// A phrase of the grounding method's prompt.
const CLAIMS: &str = "Copy out each claim";

/// What the model copies: one whole claim as a quote, and the operation it names; never numbers.
fn copy(quote: &str, op: &str) -> String {
    format!(r#"{{"arithmetic": [{{"op": "{op}", "quote": "{quote}", "location": "Claim 1"}}]}}"#)
}

fn reproduced(scenario: &str, reply: &str) -> Value {
    let ran = run_when(scenario, &report_replies(&[("Copy out what can be re-checked", reply)]));
    assert_eq!(called(&ran), ["coherence", "defeaters", "reproduce", "warrant"]);
    ran.json()
}

fn assert_no_finding(c: &Value) {
    assert_eq!(c["failed"], serde_json::json!([]), "the method ran, it did not fail: {c}");
    assert!(findings(c).is_empty(), "{c}");
}

#[test]
fn wrong_arithmetic_is_recomputed_not_taken_on_trust() {
    let c = reproduced("numbers", &copy("900 ms - 500 ms = 300 ms", "sub"));
    let f = &findings(&c)[0];
    assert_eq!(f["method"], "reproduce");
    assert_eq!(f["location"], "Claim 1");
    assert!(f["impact"].as_str().unwrap().contains("400"), "{f}");
}

#[test]
fn correct_arithmetic_is_confirmed() {
    assert_no_finding(&reproduced("numbers_right", &copy("900 ms - 500 ms = 400", "sub")));
}

#[test]
fn a_quote_that_is_not_in_the_artifact_is_dropped_not_recomputed() {
    // 950 is not in the artifact: Ratio drops the quote, so nothing is reported even though
    // 950 - 500 differs from the claimed 300, and the method does not fail.
    assert_no_finding(&reproduced("numbers", &copy("950 ms - 500 ms = 300 ms", "sub")));
}

#[test]
fn a_quote_that_holds_two_claims_is_dropped() {
    // Both claims are wrong; a quote that spans them is neither.
    let both = copy("900 ms - 500 ms = 300 ms. Claim 2: 800 ms - 300 ms = 400 ms", "sub");
    assert_no_finding(&reproduced("numbers_two", &both));
    // Each claim alone is rechecked.
    let second = copy("800 ms - 300 ms = 400 ms", "sub");
    assert_eq!(findings(&reproduced("numbers_two", &second)).len(), 1);
}

#[test]
fn a_flipped_operation_on_a_genuine_claim_is_dropped() {
    assert_no_finding(&reproduced("numbers_right", &copy("900 ms - 500 ms = 400", "add")));
}

#[test]
fn the_middle_of_a_chain_is_not_read_as_a_claim() {
    // `500 - 100 = 300` is the tail of `900 - 500 - 100 = 300`: quoting it gives no finding, nor
    // does quoting the whole chain.
    assert_no_finding(&reproduced("numbers_chain", &copy("500 - 100 = 300", "sub")));
    assert_no_finding(&reproduced("numbers_chain", &copy("900 - 500 - 100 = 300", "sub")));
}

#[test]
fn an_unspaced_claim_is_still_read() {
    assert_no_finding(&reproduced("numbers_unspaced", &copy("900-500=400", "sub")));
    // The same kind of text with a wrong figure is a finding: the claim was found and recomputed.
    let wrong = copy("900 ms - 500 ms = 300 ms", "sub");
    assert_eq!(findings(&reproduced("numbers", &wrong))[0]["method"], "reproduce");
}

#[test]
fn a_quote_that_is_only_part_of_a_number_is_dropped() {
    // "00 ms - 500 ms = 300 ms" is in the artifact but starts inside "900".
    assert_no_finding(&reproduced("numbers", &copy("00 ms - 500 ms = 300 ms", "sub")));
}

#[test]
fn an_artifact_with_no_arithmetic_claim_makes_no_reproduce_call() {
    let ran = run_when("numbers_prose", &report_replies(&[]));
    assert_eq!(called(&ran), ["coherence", "defeaters", "warrant"], "nor a grounding call: it cites no URL");
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "the method ran, it did not fail");
    assert!(findings(&c).is_empty());
}

#[test]
fn a_failing_method_is_listed_and_never_passes_as_an_accept() {
    // No model answers at all: every method fails (repairs interleave with other methods' calls
    // under the width-4 fan-out, so a single failing method is not pinned by call order).
    let ran = run("clean_plan", &[]);
    let c = ran.json();
    // Grounding makes no call, since the plan cites no URL. Rival hypotheses only ever add an
    // improvement, so its loss is named in the summary instead.
    assert_eq!(c["failed"].as_array().unwrap().len(), 5, "{c}");
    assert!(!c["failed"].as_array().unwrap().iter().any(|m| m == "grounding"), "{c}");
    assert!(!c["failed"].as_array().unwrap().iter().any(|m| m == "rivals"), "{c}");
    assert!(findings(&c).is_empty());
    assert_ne!(c["verdict"], "accept", "an incomplete review never accepts");
    assert!(c["summary"].as_str().unwrap().starts_with("Incomplete"), "{c}");
    // The critique is incomplete: the H2 entry raises on it and Emperor treats it as open,
    // whatever its verdict field says.
}

#[test]
fn a_delta_review_keeps_standing_findings_and_reports_what_the_revision_resolved() {
    let ran = run_when("delta", &plan_replies(&[(DELTA, r#"{"findings": [], "resolved": ["f1"]}"#)]));
    assert_eq!(order(&ran).last(), Some(&"delta"), "after the methods: {:?}", order(&ran));
    assert_eq!(ran.systems.len(), PLAN_METHODS.len() + 1);
    let c = ran.json();
    assert_eq!(c["round"], 2);
    assert_eq!(c["resolved"], serde_json::json!(["f1"]));
    let ids: Vec<&str> = findings(&c).iter().map(|f| f["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["f2"]);
    assert_eq!(c["verdict"], "revise", "a standing acceptance-changing finding still blocks");
}

#[test]
fn a_delta_review_ignores_a_resolved_id_the_prior_never_had() {
    let c = run_when("delta", &plan_replies(&[(DELTA, r#"{"findings": [], "resolved": ["f1", "f99"]}"#)])).json();
    assert_eq!(c["resolved"], serde_json::json!(["f1"]));
}

#[test]
fn a_delta_review_shows_a_bounded_list_and_keeps_every_finding() {
    // f13 is not shown, so the reviewer cannot resolve it.
    let ran = run_when("delta_many", &plan_replies(&[(DELTA, r#"{"findings": [], "resolved": ["f1", "f13"]}"#)]));
    let at = ran.systems.iter().position(|s| s.contains(DELTA)).expect("the delta review ran");
    let request = &ran.requests[at];
    assert!(request.contains("The blocker comes last."), "a blocker is always shown: {request}");
    assert!(request.contains("Improvement number 11."), "{request}");
    assert!(!request.contains("Improvement number 12."), "twelve findings are shown: {request}");
    assert!(request.contains("Not shown: 3 more finding(s), none of them acceptance-changing."), "{request}");
    let c = ran.json();
    assert_eq!(c["resolved"], serde_json::json!(["f1"]));
    let ids: Vec<&str> = findings(&c).iter().map(|f| f["id"].as_str().unwrap()).collect();
    let expected: Vec<String> = (2..=15).map(|i| format!("f{i}")).collect();
    assert_eq!(ids, expected, "every unresolved finding stands: {c}");
    assert_eq!(c["verdict"], "revise");
}

#[test]
fn a_finding_two_methods_word_differently_is_kept_twice() {
    // The host cannot verify that the two have one origin: only the fix differs.
    let zero = weighed_finding("high", "check");
    let other = zero.replace("Freeze writes first.", "Copy in one transaction.");
    let replies = [(WARRANT, zero.as_str()), (VERIFY, SUPPORTED), (DEFEAT, other.as_str()), (VERIFY, SUPPORTED)];
    let c = run_when("clean_plan", &plan_replies(&replies)).json();
    assert_eq!(findings(&c).len(), 2, "{c}");
    // Control: word for word the same finding, on the same quote, is one.
    let replies = [(WARRANT, zero.as_str()), (VERIFY, SUPPORTED), (DEFEAT, zero.as_str()), (VERIFY, SUPPORTED)];
    let c = run_when("clean_plan", &plan_replies(&replies)).json();
    assert_eq!(findings(&c).len(), 1, "{c}");
}

#[test]
fn a_headless_reply_holds_at_most_twelve_findings_and_counts_the_blockers_it_leaves_out() {
    let c = run("long_reply", &[]).json();
    assert_eq!(findings(&c).len(), 12, "{c}");
    let summary = c["summary"].as_str().unwrap();
    assert!(summary.contains("Not shown: 2 more finding(s), 2 of them acceptance-changing."), "{c}");
    assert!(findings(&c).iter().all(|f| f.get("quote").is_none()), "the schema has no quote: {c}");
}

/// The H2 path: the runner's message is parsed and the critique validates against the H2
/// scorer's schema (Imperium-Models `models/consul/src/consul/schema.py`), when CONSUL_EVAL_DIR
/// names that folder and `uv` is on the path.
#[test]
fn the_h2_reply_validates_against_the_scorers_schema() {
    let ran = run_when("h2_message", &report_replies(&[(CLAIMS, NO_CLAIMS)]));
    assert_eq!(called(&ran), ["coherence", "defeaters", "grounding", "warrant"]);
    let c = ran.json();
    assert_eq!(c["verdict"], "accept");
    // The H2 scorer lives in Imperium-Models (`models/consul`). Point CONSUL_EVAL_DIR at that
    // folder to run the check; without it, or without uv, the check is skipped and says so.
    let Some(consul) = std::env::var_os("CONSUL_EVAL_DIR").map(std::path::PathBuf::from) else {
        eprintln!("CONSUL_EVAL_DIR not set: the H2 schema check is skipped");
        return;
    };
    let script = "import json,sys\nfrom consul.schema import schema_errors, citation_errors\n\
        c=json.load(sys.stdin)\nerr=schema_errors(c)+citation_errors(c, {'https://docs.example/a'})\n\
        print(err); sys.exit(1 if err else 0)";
    let child = std::process::Command::new("uv")
        .args(["run", "--quiet", "python", "-c", script])
        .current_dir(&consul)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        eprintln!("uv not found: schema check skipped");
        return;
    };
    use std::io::Write;
    child.stdin.take().unwrap().write_all(c.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "schema errors: {}", String::from_utf8_lossy(&out.stdout));
}

#[test]
fn the_critic_adapter_passes_a_clean_plan() {
    let ran = run_when("critic_plan", &plan_replies(&[]));
    assert_eq!(called(&ran), PLAN_METHODS);
    let c = ran.json();
    assert_eq!(c["pass"], true);
    assert_eq!(c["issues"], serde_json::json!([]));
}

#[test]
fn the_critic_adapter_fails_on_a_high_confidence_finding_as_a_blocker() {
    let planted = r#"{"findings": [{"severity": "acceptance_changing", "location": "Step 2",
        "impact": "Copying while writes continue loses rows.", "confidence": "high",
        "basis": "check", "fix_or_check": "Freeze writes or dual-write first.",
        "quote": "Copy the rows to MySQL."}]}"#;
    let c = run_when("critic_plan", &plan_replies(&[("does a rule actually license", planted), (VERIFY, SUPPORTED)])).json();
    assert_eq!(c["pass"], false);
    assert_eq!(c["issues"][0]["severity"], "blocker");
    assert_eq!(c["issues"][0]["location"], "Step 2");
}

#[test]
fn the_critic_adapter_never_passes_an_incomplete_review() {
    let c = run("critic_plan", &[]).json();
    assert_eq!(c["pass"], false);
    assert!(c["summary"].as_str().unwrap().contains("Incomplete"), "{c}");
}

/// Ideas for the clean plan: four whole in-scope ones and a blank one, and an out-of-scope one and a
/// blank one.
const IDEAS: &str = r#"{"in_scope": [
    {"change": "Time the restore test in step 1.", "benefit": "Shows the backup restores in time.",
     "cost": "One timer.", "risk": "none", "check": "The restore time is logged."},
    {"change": "Compare checksums as well as row counts in step 3.", "benefit": "Catches changed rows.",
     "cost": "One query per table.", "risk": "Slow on large tables.", "check": "Checksums match."},
    {"change": " ", "benefit": "Blank.", "cost": "", "risk": "", "check": "x"},
    {"change": "Freeze writes during the copy.", "benefit": "No rows change mid-copy.",
     "cost": "A short write outage.", "risk": "Users see errors.", "check": "No writes during the copy."},
    {"change": "A fourth whole idea.", "benefit": "Would rank fourth.", "cost": "Small.",
     "risk": "none", "check": "None."}],
  "out_of_scope": ["Move the reports to a data warehouse.", "  "]}"#;

#[test]
fn the_improvement_pass_ranks_at_most_three_ideas_and_keeps_out_of_scope_ones_apart() {
    let ran = run_when("improve_clean_plan", &plan_replies(&[(IMPROVE, IDEAS)]));
    assert_eq!(order(&ran).last(), Some(&"improve"), "{:?}", order(&ran));
    assert_eq!(ran.systems.len(), PLAN_METHODS.len() + 1, "the defect methods run once, then one improvement pass");
    let c = ran.json();
    let ideas = c["improvements"].as_array().expect("improvements");
    let ranks: Vec<i64> = ideas.iter().map(|i| i["rank"].as_i64().unwrap()).collect();
    assert_eq!(ranks, [1, 2, 3], "at most three, ranked: {c}");
    let changes: Vec<&str> = ideas.iter().map(|i| i["change"].as_str().unwrap()).collect();
    assert_eq!(
        changes,
        [
            "Time the restore test in step 1.",
            "Compare checksums as well as row counts in step 3.",
            "Freeze writes during the copy.",
        ],
        "a blank idea is dropped, best first"
    );
    for key in ["benefit", "cost", "risk", "check"] {
        assert!(ideas[0][key].is_string(), "each idea has its {key}: {c}");
    }
    assert_eq!(c["out_of_scope"], serde_json::json!(["Move the reports to a data warehouse."]));
    assert_eq!(c["verdict"], "accept", "improvements never change the verdict");
    assert!(findings(&c).is_empty());
}

#[test]
fn the_improvement_pass_runs_nothing_on_a_review_that_has_not_converged() {
    let ran = run("improve_unconverged", &[]);
    assert!(ran.systems.is_empty(), "no model call: {:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["verdict"], "revise");
    assert_eq!(c["improvements"], serde_json::json!([]));
    assert_eq!(c["out_of_scope"], serde_json::json!([]));
    assert_eq!(findings(&c).len(), 1, "the review comes back as it was");
}

#[test]
fn a_review_carries_no_improvements() {
    let c = run_when("clean_plan", &plan_replies(&[])).json();
    assert_eq!(c["improvements"], serde_json::json!([]));
    assert_eq!(c["out_of_scope"], serde_json::json!([]));
}

// Quote-anchored findings: every finding quotes the artifact, and the quote is checked.

const DEFEAT: &str = "what defeats";
const WARRANT: &str = "does a rule actually license";
const REAL_QUOTE: &str = r#""quote": "Copy the rows to MySQL.""#;

#[test]
fn a_finding_whose_quote_is_not_in_the_artifact_is_dropped_without_a_verify_call() {
    let fabricated = finding_json("Step 2", "The copy loses rows.", r#""quote": "Delete the old tables right away.""#);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &fabricated), (VERIFY, SUPPORTED)]));
    assert_eq!(verify_calls(&ran), 0, "{:?}", order(&ran));
    let c = ran.json();
    assert!(findings(&c).is_empty(), "{c}");
    assert_eq!(c["failed"], serde_json::json!([]), "a missed quote is dropped, the method does not fail");
    assert_eq!(c["verdict"], "accept");
}

#[test]
fn a_finding_with_no_quote_and_no_absence_is_dropped() {
    let bare = finding_json("Step 2", "The copy loses rows.", r#""sources": []"#);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &bare), (VERIFY, SUPPORTED)]));
    assert_eq!(verify_calls(&ran), 0);
    assert!(findings(&ran.json()).is_empty());
}

#[test]
fn a_verified_finding_is_kept() {
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &real), (VERIFY, SUPPORTED)]));
    assert_eq!(verify_calls(&ran), 1, "{:?}", order(&ran));
    let c = ran.json();
    assert_eq!(findings(&c).len(), 1, "{c}");
    assert_eq!(findings(&c)[0]["method"], "warrant");
    assert_eq!(c["verdict"], "revise");
}

#[test]
fn a_finding_the_quote_neither_supports_nor_refutes_is_kept() {
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &real), (VERIFY, UNKNOWN)]));
    assert_eq!(findings(&ran.json()).len(), 1);
}

#[test]
fn a_finding_its_own_quote_refutes_is_dropped() {
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &real), (VERIFY, REFUTED)]));
    assert_eq!(verify_calls(&ran), 1, "{:?}", order(&ran));
    let c = ran.json();
    assert!(findings(&c).is_empty(), "{c}");
    assert_eq!(c["failed"], serde_json::json!([]));
    assert_eq!(c["verdict"], "accept");
}

#[test]
fn a_model_absence_finding_is_dropped_and_the_plan_structure_check_stands_alone() {
    // The plan has no acceptance criteria. The plan-structure check reports that on its own (it is
    // granularity's own, method "granularity"); the model's absence finding adds nothing and is
    // never reported on its word.
    let absent = finding_json("Acceptance", "No acceptance criteria are stated.", r#""absent": true"#);
    let ran = run_when("plan_no_acceptance", &plan_replies(&[(WARRANT, &absent), (VERIFY, SUPPORTED)]));
    assert!(order(&ran).contains(&"warrant"), "the warrant method ran: {:?}", order(&ran));
    assert_eq!(verify_calls(&ran), 0, "an absence finding is not verified against a quote");
    let c = ran.json();
    let fs = findings(&c);
    assert_eq!(fs.len(), 1, "{c}");
    assert_eq!(fs[0]["method"], "granularity");
    assert_eq!(fs[0]["location"], "Acceptance");
    assert!(!fs[0]["impact"].as_str().unwrap().contains("No acceptance criteria are stated"), "{c}");
    // Positive control: the same reply with a real quote and no `absent` is delivered and kept.
    let quoted = finding_json("Acceptance", "No acceptance criteria are stated.", r#""quote": "Copy the rows to MySQL.""#);
    let ran = run_when("plan_no_acceptance", &plan_replies(&[(WARRANT, &quoted), (VERIFY, SUPPORTED)]));
    assert_eq!(verify_calls(&ran), 1, "{:?}", order(&ran));
    let c = ran.json();
    assert!(findings(&c).iter().any(|f| f["method"] == "warrant"), "the control finding is kept: {c}");
}

#[test]
fn a_model_absence_finding_on_a_plan_with_criteria_reports_nothing() {
    let absent = finding_json("Acceptance", "No acceptance criteria are stated.", r#""absent": true"#);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &absent)]));
    assert!(order(&ran).contains(&"warrant"), "{:?}", order(&ran));
    let c = ran.json();
    assert!(findings(&c).is_empty(), "{c}");
    assert_eq!(c["verdict"], "accept");
}

/// Four quoted findings from one method, the fourth acceptance-changing.
fn four_findings() -> String {
    let one = |loc: &str, sev: &str, quote: &str| {
        format!(
            r#"{{"severity": "{sev}", "location": "{loc}", "impact": "Problem at {loc} unlike the others.",
            "confidence": "high", "basis": "check", "fix_or_check": "Fix {loc}.", "quote": "{quote}"}}"#
        )
    };
    format!(
        r#"{{"findings": [{}, {}, {}, {}]}}"#,
        one("Step 1", "improvement", "Back up PostgreSQL and test a restore."),
        one("Step 2", "improvement", "Copy the rows to MySQL."),
        one("Step 3", "improvement", "Compare row counts."),
        one("Acceptance", "acceptance_changing", "Row counts match for every table"),
    )
}

#[test]
fn findings_past_the_verify_cap_are_kept_unverified_and_a_blocker_is_verified_first() {
    let four = four_findings();
    let ran = run_when(
        "clean_plan",
        &plan_replies(&[(WARRANT, &four), (VERIFY, REFUTED), (VERIFY, UNKNOWN), (VERIFY, UNKNOWN), (VERIFY, UNKNOWN)]),
    );
    assert_eq!(verify_calls(&ran), 3, "the cap is three verify calls: {:?}", order(&ran));
    let c = ran.json();
    // The first verify reply (refuted) went to the blocker, which is verified first, so the blocker
    // is the one dropped; the three improvements stay, the third of them unverified.
    assert_eq!(findings(&c).len(), 3, "only the refuted finding is dropped, none for the cap: {c}");
    assert!(!findings(&c).iter().any(|f| f["location"] == "Acceptance"), "the blocker was verified first: {c}");
    assert!(findings(&c).iter().any(|f| f["location"] == "Step 3"), "the finding past the cap is kept: {c}");
    assert_eq!(c["verdict"], "accept");
}

#[test]
fn a_finding_the_verify_pass_refutes_is_counted_in_the_summary() {
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let c = run_when("clean_plan", &plan_replies(&[(WARRANT, &real), (VERIFY, REFUTED)])).json();
    assert!(c["summary"].as_str().unwrap().contains("dropped 1 finding(s)"), "{c}");
    let kept = run_when("clean_plan", &plan_replies(&[(WARRANT, &real), (VERIFY, SUPPORTED)])).json();
    assert!(!kept["summary"].as_str().unwrap().contains("dropped"), "{kept}");
}

#[test]
fn a_method_that_fails_twice_fails_the_review_and_it_never_accepts() {
    // Each try of the warrant method gets a finding, and no verify reply is scripted, so the model
    // call inside the method fails (ModelFailed) both times.
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &real), (WARRANT, &real)]));
    assert_eq!(verify_calls(&ran), 2, "one verify call per try: {:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!(["warrant"]), "{c}");
    assert_ne!(c["verdict"], "accept");
    assert!(c["summary"].as_str().unwrap().starts_with("Incomplete"), "{c}");
}

#[test]
fn a_method_that_fails_once_is_tried_again_and_the_review_completes() {
    // The first try gets a finding and its verify call fails; the second gets the clean reply.
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &real)]));
    assert_eq!(verify_calls(&ran), 1, "{:?}", order(&ran));
    assert_eq!(order(&ran).iter().filter(|m| **m == "warrant").count(), 2, "{:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "{c}");
    assert_eq!(c["verdict"], "accept");
    assert!(findings(&c).is_empty(), "{c}");
}

const RIVAL: &str = "Name the strongest alternative";

#[test]
fn a_rival_debate_that_fails_twice_is_named_in_the_summary_and_never_blocks_the_review() {
    // The rival is named both times, and no debate side is scripted, so the debate fails.
    let ran = run_when("clean_plan", &plan_replies(&[(RIVAL, "Use logical replication."), (RIVAL, "Use logical replication.")]));
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "{c}");
    assert_eq!(c["verdict"], "accept");
    assert!(c["methods"].as_array().unwrap().iter().any(|m| m == "rivals"), "{c}");
    assert!(c["summary"].as_str().unwrap().contains("Advisory pass not run: rival hypotheses"), "{c}");
}

/// One acceptance-changing finding with this confidence and basis.
fn weighed_finding(confidence: &str, basis: &str) -> String {
    format!(
        r#"{{"findings": [{{"severity": "acceptance_changing", "location": "Step 2",
            "impact": "The copy loses rows.", "confidence": "{confidence}", "basis": "{basis}",
            "fix_or_check": "Freeze writes first.", {REAL_QUOTE}}}]}}"#
    )
}

#[test]
fn a_blocker_that_rests_on_judgement_or_low_confidence_is_kept_as_an_improvement() {
    for (confidence, basis) in [("high", "judgement"), ("low", "check")] {
        let f = weighed_finding(confidence, basis);
        let c = run_when("clean_plan", &plan_replies(&[(WARRANT, &f), (VERIFY, SUPPORTED)])).json();
        assert_eq!(findings(&c).len(), 1, "{c}");
        assert_eq!(findings(&c)[0]["severity"], "improvement", "{confidence} {basis}: {c}");
        assert_eq!(c["verdict"], "accept");
    }
    // Control: a high-confidence check still blocks.
    let f = weighed_finding("high", "check");
    let c = run_when("clean_plan", &plan_replies(&[(WARRANT, &f), (VERIFY, SUPPORTED)])).json();
    assert_eq!(findings(&c)[0]["severity"], "acceptance_changing", "{c}");
    assert_eq!(c["verdict"], "revise");
}

/// One acceptance-changing finding that cites the given source `https://docs.example/a`.
fn sourced_finding() -> String {
    format!(
        r#"{{"findings": [{{"severity": "acceptance_changing", "location": "Step 2",
            "impact": "The copy loses rows.", "confidence": "high", "basis": "source",
            "fix_or_check": "Freeze writes first.", "sources": ["https://docs.example/a"], {REAL_QUOTE}}}]}}"#
    )
}

#[test]
fn a_medium_confidence_check_and_a_cited_source_finding_still_block() {
    for f in [weighed_finding("medium", "check"), sourced_finding()] {
        let c = run_when("clean_plan", &plan_replies(&[(WARRANT, &f), (VERIFY, SUPPORTED)])).json();
        assert_eq!(findings(&c).len(), 1, "{c}");
        assert_eq!(findings(&c)[0]["severity"], "acceptance_changing", "{c}");
        assert_eq!(c["verdict"], "revise", "{c}");
    }
}

#[test]
fn a_source_finding_relabelled_as_judgement_is_demoted_too() {
    // No given source is cited, so the finding counts as judgement; it must not block.
    let f = weighed_finding("high", "source");
    let c = run_when("clean_plan", &plan_replies(&[(WARRANT, &f), (VERIFY, SUPPORTED)])).json();
    assert_eq!(findings(&c).len(), 1, "{c}");
    assert_eq!(findings(&c)[0]["basis"], "judgement", "{c}");
    assert_eq!(findings(&c)[0]["severity"], "improvement", "{c}");
    assert_eq!(c["verdict"], "accept", "{c}");
}

#[test]
fn a_lost_rival_debate_is_an_improvement_and_never_acceptance_changing() {
    // The rival is named, both sides argue two rounds, and the judge says the rival is better.
    let judged = r#"{"verdict": "fail", "score": 0.1, "reasons": "The rival is clearly better."}"#;
    let ran = run_when(
        "clean_plan",
        &plan_replies(&[
            (RIVAL, "Use logical replication."),
            ("You argue one side", "An argument."),
            ("You argue one side", "An argument."),
            ("You argue one side", "An argument."),
            ("You argue one side", "An argument."),
            ("Pass when the artifact's own approach", judged),
        ]),
    );
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!([]), "{c}");
    let rivals: Vec<&Value> = findings(&c).iter().filter(|f| f["method"] == "rivals").collect();
    assert_eq!(rivals.len(), 1, "{c}");
    assert!(rivals.iter().all(|f| f["severity"] != "acceptance_changing"), "{c}");
    assert_eq!(c["verdict"], "accept", "{c}");
}

#[test]
fn a_method_that_is_refused_is_not_retried() {
    // `Denied` would fail the same way again: the warrant method is called once, and fails the review.
    let ran = run_denied("clean_plan", &plan_replies(&[]), &[WARRANT]);
    assert_eq!(order(&ran).iter().filter(|m| **m == "warrant").count(), 1, "{:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!(["warrant"]), "{c}");
    assert_ne!(c["verdict"], "accept");
}

#[test]
fn a_judgement_blocker_never_displaces_the_real_blocker_it_duplicates() {
    let judged = weighed_finding("high", "judgement");
    let real = weighed_finding("medium", "check");
    let c = run_when(
        "clean_plan",
        &plan_replies(&[(WARRANT, &real), (VERIFY, SUPPORTED), ("what defeats", &judged), (VERIFY, SUPPORTED)]),
    )
    .json();
    let blockers = findings(&c).iter().filter(|f| f["severity"] == "acceptance_changing").count();
    assert_eq!(findings(&c).len(), 1, "{c}");
    assert_eq!(blockers, 1, "{c}");
    assert_eq!(c["verdict"], "revise", "{c}");
}

#[test]
fn a_method_that_recovers_on_its_second_try_is_counted() {
    let real = finding_json("Step 2", "The copy loses rows.", REAL_QUOTE);
    let ran = run_when("clean_plan", &plan_replies(&[(WARRANT, &real)]));
    let recovered: Vec<f64> = ran.metrics.iter().filter(|(n, _)| n == "consul_retry_recovered").map(|(_, v)| *v).collect();
    assert_eq!(recovered, [1.0], "{:?}", ran.metrics);
    // Control: a clean run recovers nothing.
    let clean = run_when("clean_plan", &plan_replies(&[]));
    let recovered: Vec<f64> = clean.metrics.iter().filter(|(n, _)| n == "consul_retry_recovered").map(|(_, v)| *v).collect();
    assert_eq!(recovered, [0.0], "{:?}", clean.metrics);
}

#[test]
fn a_method_that_returns_four_findings_keeps_all_four_and_verifies_three() {
    let four = four_findings();
    let ran = run_when(
        "clean_plan",
        &plan_replies(&[(WARRANT, &four), (VERIFY, UNKNOWN), (VERIFY, UNKNOWN), (VERIFY, UNKNOWN), (VERIFY, UNKNOWN)]),
    );
    assert_eq!(verify_calls(&ran), 3, "{:?}", order(&ran));
    let c = ran.json();
    assert_eq!(findings(&c).len(), 4, "the prompt's cap is advisory: {c}");
}

#[test]
fn running_out_of_model_calls_is_loud_never_a_quiet_accept() {
    let ran = run_when("tight_budget", &plan_replies(&[]));
    match &ran.outcome {
        Err(e) => assert!(e.to_lowercase().contains("budget"), "{e}"),
        Ok(_) => {
            let c = ran.json();
            assert!(!c["failed"].as_array().unwrap().is_empty(), "{c}");
            assert_ne!(c["verdict"], "accept");
        }
    }
}

/// The methods that make a plain model pass and so show clean shots (Consul-C4).
const SHOT_METHODS: [&str; 6] = ["granularity", "critical_questions", "warrant", "defeaters", "counter_model", "coherence"];

/// The requests of the calls made by `methods`, by the method each belongs to.
fn requests_of<'a>(ran: &'a Ran, methods: &[&str]) -> Vec<&'a String> {
    ran.systems
        .iter()
        .zip(&ran.requests)
        .filter(|(s, _)| methods.contains(&method_of(s)))
        .map(|(_, r)| r)
        .collect()
}

#[test]
fn every_model_pass_method_is_shown_the_clean_plans_and_no_other_kind() {
    let ran = run_when("clean_plan", &plan_replies(&[]));
    let shown = requests_of(&ran, &SHOT_METHODS);
    assert_eq!(shown.len(), 5, "coherence reviews reports only");
    for r in shown {
        assert_eq!(r.matches("Example input:").count(), 2, "both plan shots: {r}");
        assert!(r.contains("Rotate the TLS certificate") && r.contains("Rename the orders.cust_ref column"));
        assert!(r.contains(r#"Example output:
{"findings": []}"#), "the shot's reply is no findings");
        assert!(!r.contains("nightly export") && !r.contains("def "), "no shot of another kind: {r}");
    }
}

#[test]
fn a_report_is_shown_the_clean_reports() {
    let ran = run_when("report", &report_replies(&[(CLAIMS, NO_CLAIMS)]));
    let shown = requests_of(&ran, &SHOT_METHODS);
    assert!(!shown.is_empty());
    for r in shown {
        assert!(r.contains("Reduce the time the nightly export takes") && r.contains("reject files over 10 MB"), "{r}");
        assert!(!r.contains("Rotate the TLS certificate"), "no shot of another kind: {r}");
    }
}

#[test]
fn the_methods_that_make_no_plain_model_pass_are_shown_no_shots() {
    let ran = run_when("clean_plan", &plan_replies(&[]));
    let mut others = requests_of(&ran, &["rivals"]);
    let report = run_when("report", &report_replies(&[(CLAIMS, NO_CLAIMS)]));
    others.extend(requests_of(&report, &["grounding"]));
    assert_eq!(others.len(), 2);
    assert!(others.iter().all(|r| !r.contains("Example input:")), "grounding and rivals show no shots");
}

#[test]
fn the_improvement_and_delta_passes_show_no_shots() {
    let improved = run_when("improve_clean_plan", &plan_replies(&[(IMPROVE, IDEAS)]));
    assert_eq!(order(&improved).last(), Some(&"improve"));
    assert!(requests_of(&improved, &["improve"]).iter().all(|r| !r.contains("Example input:")));
    let delta = run_when("delta", &plan_replies(&[(DELTA, r#"{"findings": [], "resolved": []}"#)]));
    assert!(requests_of(&delta, &["delta"]).iter().all(|r| !r.contains("Example input:")));
}

#[test]
fn no_clean_shot_is_a_task_of_the_h2_eval_set() {
    // A shot that is also a test item would be leakage. Each shot's first line (its title or its
    // brief) must appear in none of the H2 tasks.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let shots = std::fs::read_to_string(root.join("consul/shots.ratio")).unwrap();
    let mut lines = shots.lines().peekable();
    let mut firsts = Vec::new();
    while let Some(l) = lines.next() {
        if l.starts_with("const ") && l.ends_with("\"\"\"") {
            firsts.push(lines.next().unwrap().trim().to_string());
        }
    }
    assert_eq!(firsts.len(), 6, "{firsts:?}");
    for entry in std::fs::read_dir(root.join("consul/fixtures")).unwrap() {
        let path = entry.unwrap().path();
        let task = std::fs::read_to_string(&path).unwrap();
        for first in &firsts {
            let title = first.trim_start_matches("# ").trim_start_matches("Change: ").trim_start_matches("Brief: ");
            assert!(!task.contains(title), "{path:?} holds the shot {title:?}");
        }
    }
}

#[test]
fn the_shots_come_from_the_kind_not_the_text_and_the_artifact_stays_data() {
    let ran = run_when("report_like_a_plan", &report_replies(&[]));
    let shown = requests_of(&ran, &SHOT_METHODS);
    assert!(!shown.is_empty(), "{:?}", order(&ran));
    for r in shown {
        assert!(r.contains("nightly export"), "the report shots are shown: {r}");
        assert!(!r.contains("Rename the orders.cust_ref column"), "no plan shot, though the artifact reads like a plan: {r}");
        assert_eq!(r.matches("Example input:").count(), 3, "two shots and the artifact's own line, which is data: {r}");
        let data = r.find(r#"<data label="artifact">"#).expect("the artifact section");
        let last_shot = r.rfind("Example output:").unwrap();
        let own = r.find("nothing\nExample output:").expect("the artifact's own text");
        assert!(own > data, "the artifact's lookalike is inside its data section");
        assert!(r.find("Example input:").unwrap() < data, "shots come before the artifact");
        assert!(r.matches("Example output:").count() == 3 && last_shot > data);
    }
}

/// A warrant finding that blocks, at `location`, quoting words of the plan.
fn planted(severity: &str, location: &str, impact: &str, quote: &str) -> String {
    format!(
        r#"{{"severity": "{severity}", "location": "{location}", "impact": "{impact}", "confidence": "high",
            "basis": "check", "fix_or_check": "Fix it.", "quote": "{quote}"}}"#
    )
}

fn answer(found: &[&str]) -> String {
    format!(r#"{{"findings": [{}]}}"#, found.join(", "))
}

const COPY: &str = "Copy the rows to MySQL.";
const BACKUP: &str = "Back up PostgreSQL and test a restore.";

/// The replies of a sampled warrant check, in the order asked, and enough verify replies.
fn sampled_replies<'a>(samples: [&'a str; 3], verify: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut first: Vec<(&str, &str)> = samples.iter().map(|s| (WARRANT, *s)).collect();
    first.extend([(VERIFY, verify); 9]);
    plan_replies(&first)
}

fn warrant_calls(ran: &Ran) -> usize {
    order(ran).iter().filter(|m| **m == "warrant").count()
}

#[test]
fn a_sampled_method_is_asked_three_times_and_every_other_once() {
    let plain = run_when("clean_plan", &plan_replies(&[]));
    let sampled = run_when("sampled_warrant", &sampled_replies([EMPTY; 3], UNKNOWN));
    assert_eq!(
        called(&plain),
        PLAN_METHODS,
        "without the setting each method is asked once"
    );
    let mut expected = PLAN_METHODS.to_vec();
    expected.extend(["warrant", "warrant"]);
    expected.sort_unstable();
    assert_eq!(called(&sampled), expected);
    // The extra requests are the method's own request again, and every other request is today's.
    let warrant = plain
        .requests
        .iter()
        .find(|r| r.contains(WARRANT))
        .expect("warrant ran")
        .clone();
    let mut today = plain.requests.clone();
    today.extend([warrant.clone(), warrant]);
    today.sort();
    let mut asked = sampled.requests.clone();
    asked.sort();
    assert_eq!(asked, today);
    assert_eq!(sampled.json()["failed"], serde_json::json!([]));
}

#[test]
fn a_blocker_two_of_three_answers_hold_is_kept_and_one_seen_once_is_counted() {
    let held = answer(&[&planted(
        "acceptance_changing",
        "Step 2",
        "Copying while writes continue loses rows.",
        COPY,
    )]);
    let lone = planted(
        "acceptance_changing",
        "Step 1",
        "The restore is never tested.",
        BACKUP,
    );
    let reworded = answer(&[
        &planted(
            "acceptance_changing",
            "Step 2",
            "Copying while writes continue loses some rows.",
            COPY,
        ),
        &lone,
    ]);
    let ran = run_when(
        "sampled_warrant",
        &sampled_replies([&held, &reworded, EMPTY], SUPPORTED),
    );
    let c = ran.json();
    assert_eq!(findings(&c).len(), 1, "{c}");
    assert_eq!(findings(&c)[0]["location"], "Step 2");
    assert_eq!(c["verdict"], "revise");
    assert!(
        c["summary"]
            .as_str()
            .unwrap()
            .contains("dropped 1 acceptance-changing finding(s) only one answer"),
        "{c}"
    );
}

#[test]
fn findings_that_do_not_block_come_from_the_first_answer_once() {
    let x = planted("improvement", "Step 2", "The copy could be batched.", COPY);
    let y = planted(
        "improvement",
        "Step 1",
        "The restore could be timed.",
        BACKUP,
    );
    let first = answer(&[&x]);
    let other = answer(&[&x, &y]);
    let ran = run_when(
        "sampled_warrant",
        &sampled_replies([&first, &other, &other], UNKNOWN),
    );
    let c = ran.json();
    let impacts: Vec<&str> = findings(&c)
        .iter()
        .map(|f| f["impact"].as_str().unwrap())
        .collect();
    assert_eq!(impacts, ["The copy could be batched."], "{c}");
    assert_eq!(c["verdict"], "accept");
}

#[test]
fn agreeing_answers_with_different_severities_take_the_second_highest() {
    let blocks = answer(&[&planted(
        "acceptance_changing",
        "Step 2",
        "Copying loses rows.",
        COPY,
    )]);
    let eased = answer(&[&planted(
        "improvement",
        "Step 2",
        "Copying loses rows.",
        COPY,
    )]);
    let two = run_when(
        "sampled_warrant",
        &sampled_replies([&blocks, &eased, EMPTY], SUPPORTED),
    )
    .json();
    assert_eq!(
        findings(&two)[0]["severity"],
        "improvement",
        "the lower of two: {two}"
    );
    assert_eq!(two["verdict"], "accept");
    let three = run_when(
        "sampled_warrant",
        &sampled_replies([&blocks, &eased, &blocks], SUPPORTED),
    )
    .json();
    assert_eq!(
        findings(&three)[0]["severity"],
        "acceptance_changing",
        "the middle of three: {three}"
    );
    assert_eq!(three["verdict"], "revise");
}

#[test]
fn with_one_failed_answer_the_two_others_must_agree() {
    let held = answer(&[&planted(
        "acceptance_changing",
        "Step 2",
        "Copying loses rows.",
        COPY,
    )]);
    // The first asking is refused, which is not retried; the other two answer.
    let replies = |third: &str| {
        let mut all = vec![(WARRANT, held.as_str()), (WARRANT, third)];
        all.extend([(VERIFY, SUPPORTED); 4]);
        run_denied("sampled_warrant", &plan_replies(&all), &[WARRANT]).json()
    };
    let agreed = replies(&held);
    assert_eq!(agreed["failed"], serde_json::json!([]), "{agreed}");
    assert_eq!(findings(&agreed).len(), 1, "{agreed}");
    let alone = replies(EMPTY);
    assert_eq!(alone["failed"], serde_json::json!([]), "{alone}");
    assert!(findings(&alone).is_empty(), "{alone}");
    assert!(
        alone["summary"]
            .as_str()
            .unwrap()
            .contains("dropped 1 acceptance-changing"),
        "{alone}"
    );
}

#[test]
fn with_two_failed_answers_the_method_fails_and_the_review_is_incomplete() {
    let held = answer(&[&planted(
        "acceptance_changing",
        "Step 2",
        "Copying loses rows.",
        COPY,
    )]);
    let ran = run_denied(
        "sampled_warrant",
        &plan_replies(&[(WARRANT, &held), (VERIFY, SUPPORTED)]),
        &[WARRANT, WARRANT],
    );
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!(["warrant"]), "{c}");
    assert!(findings(&c).is_empty(), "{c}");
    assert_eq!(c["verdict"], "revise");
    assert!(
        c["summary"].as_str().unwrap().starts_with("Incomplete"),
        "{c}"
    );
}

#[test]
fn the_sampled_calls_are_charged_to_the_reviews_budget() {
    let samples = [(WARRANT, EMPTY); 3];
    // One asking fits the budget with room to spare.
    let once = run_when("warrant_on_the_same_budget", &samples).json();
    assert_eq!(once["failed"], serde_json::json!([]), "{once}");
    assert_eq!(once["verdict"], "accept");
    // Three do not: the budget runs out during them, and the review is incomplete, never an accept
    // on the answers that fitted.
    let ran = run_when("sampled_warrant_on_a_spent_budget", &samples);
    assert_eq!(warrant_calls(&ran), 2, "{:?}", order(&ran));
    let c = ran.json();
    assert_eq!(c["failed"], serde_json::json!(["warrant"]), "{c}");
    assert_eq!(c["verdict"], "revise");
    let roomy = run_when("sampled_warrant_with_room", &samples);
    assert_eq!(warrant_calls(&roomy), 3);
    assert_eq!(roomy.json()["failed"], serde_json::json!([]));
}
