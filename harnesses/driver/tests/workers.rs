//! The worker harnesses' decisions (Aedile, Apparitor, Quaestor), run on Ratio's scripted host.
//! Their loops need conversation `model.chat` and `model.loop`, which arrive with RatioHost
//!.

use harness_driver::{run, run_apparitor};

#[test]
fn apparitor_refuses_a_tool_outside_the_briefs_list() {
    let brief = "Tools: read_file\n1. Read a.txt.";
    let (ran, dispatched) = run_apparitor(brief, &["write_file", "read_file"], "the text");
    ran.outcome.as_ref().unwrap_or_else(|e| panic!("raised: {e}"));
    assert_eq!(dispatched, ["read_file"]);
    assert!(ran.metrics.contains(&("apparitor_refused_calls".to_string(), 1.0)), "{:?}", ran.metrics);
}

#[test]
fn the_worker_harnesses_decide_as_designed() {
    decide(
        "worker_cases",
        &[
            "apparitor: the Tools: line names the only tools",
            "apparitor: the Output: line declares the format",
            "apparitor: numbered lines are the steps",
            "apparitor: JSON output meets a json contract",
            "apparitor: prose does not meet a json contract",
            "apparitor: a named tool is allowed",
            "apparitor: an unnamed tool is refused",
            "apparitor: a brief with no Tools: line allows none",
            "quaestor: a right step holds",
            "quaestor: a wrong step does not",
            "quaestor: only the wrong steps are reported",
            "quaestor: a final answer with separators is read",
            "quaestor: a bold final answer is read",
            "quaestor: no final answer reads as none",
            "quaestor: 10/3 = 3.3 holds at its stated precision",
            "quaestor: 2,000,000 + 1,000 = 2,000,000 does not hold",
            "quaestor: 100/3 = 33.33 holds",
            "quaestor: the final answer is the last step's result",
            "quaestor: a final answer that no step computes is not ok",
            "quaestor: with no steps the answer is not computed",
            "apparitor: JSON followed by prose fails a json contract",
            "apparitor: two JSON values with prose between fail a json contract",
            "apparitor: a BLOCKED: reply gives the reason",
            "apparitor: an ordinary reply is not blocked",
            "apparitor: a blocked failure reports status blocked and what was not done",
            "apparitor: a format failure reports partial with the last reply",
            "quaestor: a QUESTION: reply is read as a question",
            "quaestor: a final answer is not a question",
            "quaestor: a clean run has no notes",
            "quaestor: unresolved arithmetic is one note",
            "quaestor: an answer no step computes is stated as not verified",
            "quaestor: the step limit is a note",
            "quaestor: a clean report is ready",
            "quaestor: a report with notes is partial",
        ],
    );
}

#[test]
fn the_aedile_harness_decides_as_designed() {
    decide(
        "aedile_cases",
        &[
            "aedile: a brief naming a test command is code work",
            "aedile: a writing brief is general work",
            "aedile: an aedile-code profile chooses code",
            "aedile: the Check: line's command is the test command",
            "aedile: no Check: line, no command",
            "aedile: a report with Done, Verified and Not done is complete",
            "aedile: a report without them is not",
            "aedile: a QUESTION: reply is read as a question",
            "aedile: a normal report is not a question",
            "aedile: a passed check is stated with its command",
            "aedile: a failing check says it still fails after the rounds",
            "aedile: a code brief with no check says it is not verified",
            "aedile: a general brief with no check has no check line",
            "aedile: a verified report is ready",
            "aedile: an unverified report at the step limit is partial and says what was not done",
            "aedile: a check that fails before any fix round does not claim fix rounds",
            "aedile: the first failed check gets a fix round",
            "aedile: the second failed check starts the candidates",
            "aedile: a third candidate is allowed",
            "aedile: a fourth candidate is not",
            "aedile: a check that cannot run ends the sampling",
        ],
    );
}

/// Runs the scenario `func` and names each case that came out false.
fn decide(func: &str, names: &[&str]) {
    let ran = run(func, &[]);
    let text = ran.outcome.unwrap_or_else(|e| panic!("raised: {e}"));
    let got: Vec<bool> = serde_json::from_str(&text).expect("a list of booleans");
    assert_eq!(got.len(), names.len());
    let wrong: Vec<&str> = names.iter().zip(&got).filter(|(_, ok)| !**ok).map(|(n, _)| *n).collect();
    assert!(wrong.is_empty(), "wrong: {wrong:?}");
}
