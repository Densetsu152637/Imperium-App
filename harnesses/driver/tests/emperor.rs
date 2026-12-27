//! Emperor's gates, run on Ratio's scripted host. Its loop needs conversation `model.chat`, which
//! arrives with RatioHost; the gates' decisions are pure and run now, and the final-diff gate runs
//! on a real Consul.

use harness_driver::{Ran, run, run_when};

/// Runs a scenario that returns a list of booleans and names every case that came out wrong.
fn cases(func: &str, names: &[&str]) -> Ran {
    let ran = run(func, &[]);
    let text = ran
        .outcome
        .as_ref()
        .unwrap_or_else(|e| panic!("raised: {e}"));
    let got: Vec<bool> = serde_json::from_str(text).expect("a list of booleans");
    assert_eq!(got.len(), names.len());
    let wrong: Vec<&str> = names
        .iter()
        .zip(&got)
        .filter(|(_, ok)| !**ok)
        .map(|(n, _)| *n)
        .collect();
    assert!(wrong.is_empty(), "wrong: {wrong:?}");
    ran
}

#[test]
fn the_plan_gate_decides_as_designed() {
    let names = [
        "a status tick is not a plan change",
        "a new goal is a plan change",
        "a changed check is a plan change",
        "an update dropping the goal and checks is a change (replace semantics)",
        "undecodable update_plan arguments count as a change",
        "a reply with no update_plan changes nothing",
        "the last update_plan of a reply decides",
        "a write is held while the plan changes",
        "a read runs while the plan changes",
        "update_plan itself runs",
        "a brief over the limit is refused",
        "the first review round holds",
        "at the round budget nothing is held",
    ];
    let ran = cases("gate_cases", &names);
    assert!(
        ran.systems.is_empty(),
        "the gate's decisions make no model call"
    );
}

#[test]
fn the_gates_stop_as_the_workflow_does() {
    let names = [
        "a review with no acceptance-changing finding converges",
        "a converged gate leaves nothing open",
        "a converged gate still reviews a later change",
        "the improvement round is due after convergence",
        "no improvement round while findings are open",
        "the improvement round runs only once",
        "a later convergence brings no second improvement round",
        "an open first round keeps reviewing",
        "a delta round that resolves nothing and adds nothing stops on no progress",
        "after no progress the gate is open and holds nothing",
        "no improvement round after no progress",
        "no progress leaves its finding open as a risk",
        "a new improvement-only finding is not progress",
        "resolving one finding and raising another is progress",
        "the gate counts raised and resolved findings",
        "a resolved finding coming back is oscillation, so no progress",
        "a gate that keeps moving stops at the round budget",
        "at the budget the gate is open and holds nothing",
        "no improvement round at the budget",
        "at the budget the last finding is left open as a risk",
        "a failed review keeps the gate open and reviewing",
        "a failed review counts as a round and keeps the earlier findings open",
        "a converged gate reopens when a later change brings a finding",
        "a progress line on round 3",
        "a progress line on round 6",
        "no progress line on round 4 or before any round",
        "the improvement round runs while two rounds are left",
        "no improvement round when only the revision's review round is left",
        "a converged gate with its rounds spent is exhausted",
        "a change after the rounds are spent opens the gate at the budget",
        "that change is an open risk, not a silent pass",
        "an open finding at the budget is a risk with id, location and impact",
        "an open finding after no progress is a risk with id, location and impact",
        "a converged gate has no risks",
        "a reply with no risks is unchanged",
        "the harness appends the open risks to the reply",
        "an incomplete review lists its findings and says it was incomplete",
        "a standing finding reworded is no progress, and both stay open",
        "a resolved finding that returns reworded is oscillation",
        "near-equal words at another place are progress",
    ];
    let ran = cases("stop_cases", &names);
    assert!(
        ran.systems.is_empty(),
        "the gate's stops make no model call"
    );
}

#[test]
fn the_final_diff_gate_decides_as_designed() {
    let names = [
        "an edit's diff names its file",
        "an edit's diff holds the removed line",
        "an edit's diff holds the added line",
        "a replace-all edit says so",
        "a whole-file write shows its content as added",
        "a read is no change",
        "edit arguments that do not decode still enter the diff with their path",
        "changes not yet reviewed are due for review",
        "changes already reviewed are not",
        "a stopped gate reviews nothing more",
        "a review with open findings sends the turn back",
        "an accepted review does not",
        "replace_all given as the text true counts, as Imperium reads it",
        "replace_all given as the text false does not",
        "an undecoded edit with no path keeps its raw arguments under unknown",
        "an undecoded write enters the diff too",
        "a command that ran can change files the diff cannot see",
        "a brief tool that ran, even failing, can change files the diff cannot see",
        "an MCP tool that ran can change files the diff cannot see",
        "reads and the edit tools are not unseen changes",
        "a refused command changed nothing",
        "unseen changes are named once each in the open risks",
        "a diff over the limit is cut",
        "the cut diff keeps the newest changes after a note",
        "the cut diff stays within the limit, and a short one is whole",
        "a cut diff is an open risk",
        "new edits after a converged diff gate's rounds are spent are reported as unreviewed",
        "the step-limit reply lists unreviewed edits",
        "a diff finding is a risk with id, location and impact",
        "a cut diff whose edits were all reviewed whole once is no cut risk",
        "an edit only ever read in part stays below the reviewed-whole count",
        "end of turn: new changes are reviewed",
        "end of turn: new edits on a spent converged gate reopen it at the budget",
        "end of turn: open risks not yet told are notified",
        "end of turn: open risks already told end the turn",
        "end of turn: no risks end the turn",
        "end of turn: a stopped gate with new edits notifies the risks",
    ];
    let ran = cases("diff_cases", &names);
    assert!(
        ran.systems.is_empty(),
        "the diff gate's decisions make no model call"
    );
}

#[test]
fn the_final_diff_gate_reads_the_hosts_change_list() {
    let names = [
        "a change list is read",
        "the files that are not the root's own edits are listed",
        "they keep the host's order",
        "a file the host calls an edit is left to its diff",
        "a command's new file is listed",
        "a subagent's deletion is listed",
        "a file the host cannot attribute is listed",
        "no change list lists nothing",
        "text that is not JSON is no change list",
        "a change list that is not a list is none",
        "an entry with a field the host does not send is not read",
        "an unknown status is not read",
        "an unknown source is not read",
        "listed files are an open risk, named and not reviewed",
        "the risk names each file with what happened and who did it",
        "listed files notify the turn's end without holding it",
        "unseen calls stay named beside the listed files",
        "a generic risk says unlisted files may exist when calls ran",
        "without a change list the unseen calls and the generic risk are named",
        "when a command ran, the host's edit entries are listed too",
        "the masked edit is named in the risk",
        "without such a call the edit entries are left to their diffs",
        "a large file is named with its size marker",
        "the large marker stays when edit entries are listed",
        "a hostile path stays one quoted line",
        "the path's newline and quote are escaped",
        "the risk line holds no newline",
        "a long list holds every file",
        "the risk names at most the listing limit and counts the rest",
        "the last file within the limit is named",
        "a truncated change list is an open risk",
        "a change list that leaves out a folder is an open risk",
        "a whole list has no such risk",
        "pending edits stay counted as edits",
        "a stopped gate still lists the files",
    ];
    let ran = cases("changes_cases", &names);
    assert!(
        ran.systems.is_empty(),
        "reading the change list makes no model call"
    );
}

/// The method each call belongs to, from a phrase of its frozen system prompt (the diff methods
/// and delta review; `tests/consul.rs` has the whole table).
fn method_of(system: &str) -> &'static str {
    let table = [
        ("in what concrete situation", "counter_model"),
        ("what defeats", "defeaters"),
        ("Copy out each claim", "grounding"),
        ("given your earlier critique", "delta"),
    ];
    table
        .iter()
        .find(|(phrase, _)| system.contains(phrase))
        .map_or("?", |(_, m)| m)
}

const EMPTY: &str = r#"{"findings": []}"#;

#[test]
fn the_final_diff_gate_sends_a_revise_back_then_accepts_the_fix() {
    let planted = r#"{"findings": [{"severity": "acceptance_changing", "location": "src/stats.py:L1",
        "impact": "An empty list divides by zero.", "confidence": "high", "basis": "check",
        "fix_or_check": "Return zero for an empty list.",
        "quote": "return sum(values) / len(values)"}]}"#;
    let resolved = r#"{"findings": [], "resolved": ["f1"]}"#;
    let verified = r#"{"status": "supported", "citations": [1], "reasons": "The quote divides by the length."}"#;
    // Replies name their call: the planted finding is verified against its quote, and each of the
    // two reviews makes one call per method.
    let ran = run_when(
        "diff_gate",
        &[
            ("in what concrete situation", planted),
            ("in what concrete situation", EMPTY),
            ("what defeats", EMPTY),
            ("what defeats", EMPTY),
            ("given your earlier critique", resolved),
            ("careful assistant called by a program", verified),
        ],
    );
    let order: Vec<&str> = ran.systems.iter().map(|s| method_of(s)).collect();
    assert_eq!(
        order.iter().filter(|m| **m == "delta").count(),
        1,
        "{order:?}"
    );
    assert_eq!(
        order.iter().filter(|m| **m == "?").count(),
        1,
        "one verify call: {order:?}"
    );
    let r = ran.json();
    assert_eq!(r["first"]["verdict"], "revise");
    assert_eq!(r["first"]["findings"][0]["id"], "f1");
    assert_eq!(
        r["sent_back"], true,
        "the first review's finding goes back to the model"
    );
    assert_eq!(r["second"]["resolved"], serde_json::json!(["f1"]));
    assert_eq!(r["second"]["verdict"], "accept");
    assert_eq!(r["converged"], true);
    assert_eq!(r["sent_back_again"], false, "the fixed change is accepted");
    assert_eq!(r["open"], false, "nothing is left open as a risk");
    assert_eq!(r["rounds"], 2);
}

#[test]
fn a_change_is_small_by_its_files_and_changed_lines() {
    let names = [
        "one edit is small",
        "three files and 150 lines are small",
        "four files are not",
        "151 changed lines are not",
        "a file edited five times is one file",
        "text inside a file cannot pass for a file line",
        "a change cut to fit the review is not small",
        "a file written in full is not",
        "an edit whose arguments did not decode is not",
        "an edit of every occurrence is not",
        "no edit of a sensitive path is",
        "a path that breaks the file line is not",
        "one large part makes the whole change large",
        "only a local model's review is narrowed",
    ];
    let ran = cases("small_cases", &names);
    assert!(
        ran.systems.is_empty(),
        "the size is read without a model call"
    );
}

#[test]
fn a_review_narrowed_to_one_method_makes_one_call() {
    let ran = run_when("one_method", &[("in what concrete situation", EMPTY)]);
    let order: Vec<&str> = ran.systems.iter().map(|s| method_of(s)).collect();
    assert_eq!(order, ["counter_model"]);
    let c = ran.json();
    assert_eq!(c["verdict"], "accept");
    assert_eq!(c["failed"], serde_json::json!([]));
    assert_eq!(
        c["methods"].as_array().unwrap().len(),
        1,
        "the critique says what ran: {c}"
    );
}

#[test]
fn a_review_is_never_narrowed_to_no_method() {
    let ran = run_when(
        "no_such_method",
        &[
            ("in what concrete situation", EMPTY),
            ("what defeats", EMPTY),
        ],
    );
    let mut order: Vec<&str> = ran.systems.iter().map(|s| method_of(s)).collect();
    order.sort_unstable();
    assert_eq!(
        order,
        ["counter_model", "defeaters"],
        "the change cites no URL, so grounding asks nothing"
    );
    assert_eq!(ran.json()["verdict"], "accept");
}
