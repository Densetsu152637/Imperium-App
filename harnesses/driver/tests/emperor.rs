//! Emperor's gates, run on Ratio's scripted host. Its loop needs conversation `model.chat`, which
//! arrives with RatioHost; the gates' decisions are pure and run now, and the final-diff gate runs
//! on a real Consul.

use std::path::Path;
use std::sync::{Arc, Mutex};

use harness_driver::{Ran, run, run_when};
use ratio::frame::{Card, FrameOrigin, Location, Scope, Structured};
use ratio::host::{Host, Labelled, ModelCard, ToolCall, ToolClass, ToolResult, tool_calls_in};
use ratio::scripted::{Behaviour, Scripted};
use ratio::{CancelToken, Labels, Limits, Outcome, Value};

/// Runs a scenario that returns a list of booleans and names every case that came out wrong.
fn cases(func: &str, names: &[&str]) -> Ran {
    let ran = run(func, &[]);
    let text = ran.outcome.as_ref().unwrap_or_else(|e| panic!("raised: {e}"));
    let got: Vec<bool> = serde_json::from_str(text).expect("a list of booleans");
    assert_eq!(got.len(), names.len());
    let wrong: Vec<&str> = names.iter().zip(&got).filter(|(_, ok)| !**ok).map(|(n, _)| *n).collect();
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
    assert!(ran.systems.is_empty(), "the gate's decisions make no model call");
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
    assert!(ran.systems.is_empty(), "the gate's stops make no model call");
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
    assert!(ran.systems.is_empty(), "the diff gate's decisions make no model call");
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
    assert!(ran.systems.is_empty(), "reading the change list makes no model call");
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
    table.iter().find(|(phrase, _)| system.contains(phrase)).map_or("?", |(_, m)| m)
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
    assert_eq!(order.iter().filter(|m| **m == "delta").count(), 1, "{order:?}");
    assert_eq!(order.iter().filter(|m| **m == "?").count(), 1, "one verify call: {order:?}");
    let r = ran.json();
    assert_eq!(r["first"]["verdict"], "revise");
    assert_eq!(r["first"]["findings"][0]["id"], "f1");
    assert_eq!(r["sent_back"], true, "the first review's finding goes back to the model");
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
    assert!(ran.systems.is_empty(), "the size is read without a model call");
}

#[test]
fn a_review_narrowed_to_one_method_makes_one_call() {
    let ran = run_when("one_method", &[("in what concrete situation", EMPTY)]);
    let order: Vec<&str> = ran.systems.iter().map(|s| method_of(s)).collect();
    assert_eq!(order, ["counter_model"]);
    let c = ran.json();
    assert_eq!(c["verdict"], "accept");
    assert_eq!(c["failed"], serde_json::json!([]));
    assert_eq!(c["methods"].as_array().unwrap().len(), 1, "the critique says what ran: {c}");
}

#[test]
fn a_review_is_never_narrowed_to_no_method() {
    let ran = run_when("no_such_method", &[("in what concrete situation", EMPTY), ("what defeats", EMPTY)]);
    let mut order: Vec<&str> = ran.systems.iter().map(|s| method_of(s)).collect();
    order.sort_unstable();
    assert_eq!(order, ["counter_model", "defeaters"], "the change cites no URL, so grounding asks nothing");
    assert_eq!(ran.json()["verdict"], "accept");
}

// PV2-EMPEROR: the two obligations, and the gates they oblige, run on the scripted host.

/// A package's `.ratio` sources as `(file name, text)`, with Unix line ends.
fn sources(package: &str) -> Vec<(String, String)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(package);
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "ratio") {
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            out.push((file, text.replace("\r\n", "\n")));
        }
    }
    out
}

/// Loads `user:<root>` from these packages.
fn load(packages: &[(&str, Vec<(String, String)>)], root: &str) -> ratio::Loaded {
    let mut reg = ratio::MemoryRegistry::new();
    for (name, files) in packages {
        let package = ratio::PackageId::new(
            ratio::Source::User,
            ratio::names::PackageName::parse(name).unwrap(),
        );
        for (file, text) in files {
            let rel = ratio::RelPath::parse(file).unwrap();
            if file == "main.ratio" {
                reg.set_entry(&package, rel.clone());
            }
            reg.add_file(&package, rel, text.clone().into_bytes());
        }
    }
    let builtin = ratio::MemoryRegistry::new();
    let name = ratio::QualifiedName::parse(&format!("user:{root}")).unwrap();
    ratio::Loader::new(&reg, &builtin).load(&name)
}

/// The checker's diagnostics for Emperor with `from`, which `file` holds once, replaced by `to`.
fn diagnostics_with(file: &str, from: &str, to: &str) -> Vec<String> {
    let mut emperor = sources("emperor");
    let (_, text) = emperor
        .iter_mut()
        .find(|(f, _)| f == file)
        .expect("the file");
    assert_eq!(text.matches(from).count(), 1, "{file}: {from}");
    *text = text.replace(from, to);
    let loaded = load(
        &[("consul", sources("consul")), ("emperor", emperor)],
        "emperor",
    );
    assert!(loaded.is_clean(), "load: {:?}", loaded.diagnostics);
    ratio::check(&loaded)
        .diagnostics
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn refused_by_the_checker(diagnostics: &[String], obligation: &str) -> bool {
    diagnostics
        .iter()
        .any(|d| d.contains("C0062") && d.contains(obligation))
}

#[test]
fn emperor_without_the_dispatch_gate_does_not_check() {
    let diagnostics = diagnostics_with(
        "main.ratio",
        "if dispatchable(c, plan_changing) {",
        "if d is run {",
    );
    assert!(
        refused_by_the_checker(&diagnostics, "requires dispatchable(c, plan_changing)"),
        "{diagnostics:#?}"
    );
}

#[test]
fn emperor_without_a_git_probe_gate_does_not_check() {
    for gate in ["return none", "return unknown"] {
        let gate = format!("  if not git_probe(command) {{\n    {gate}\n  }}\n");
        let diagnostics = diagnostics_with("changes.ratio", &gate, "");
        assert!(
            refused_by_the_checker(&diagnostics, "requires git_probe(command)"),
            "{gate}: {diagnostics:#?}"
        );
    }
}

/// A host for a scripted run: a local model, no tool but those the caller registers, no plan.
fn scripted_host(has_tools: bool, replies: Vec<Scripted>) -> Arc<ratio::ScriptedHost> {
    let host = Arc::new(ratio::ScriptedHost::new("turn", Scope::session()));
    for name in ["princeps", "default"] {
        host.card(ModelCard {
            name: Arc::from(name),
            location: Location::Local,
            card: Card {
                max_output: Some(4000),
                window: Some(32768),
                prices: None,
                local: true,
                structured: Structured::None,
                logprobs: false,
                thinking_cap: false,
                reasoning_stream: false,
            },
        });
    }
    let session = Value::record(vec![("max_steps", Value::int(8))]).expect("a record");
    for _ in 0..50 {
        host.op("tools.has", Ok(Value::bool(has_tools)));
        host.op("model.window", Ok(Value::int(32768)));
        host.op("context.main", Ok(Value::int(1)));
        host.op("context.mark", Ok(Value::int(1)));
        host.op(
            "context.pending",
            Ok(Value::list(Vec::new()).expect("a list")),
        );
        host.op("session.info", Ok(session.clone()));
        host.op("session.plan", Ok(Value::none()));
        for op in [
            "context.append_turn",
            "context.safe_point",
            "context.notice",
            "eval.metric",
            "log.warn",
        ] {
            host.op(op, Ok(Value::unit()));
        }
    }
    for reply in replies {
        host.script(reply);
    }
    host
}

/// What Emperor's turn did with the model's calls: the ids dispatched, and those refused with
/// the reason given.
struct Turned {
    dispatched: Vec<String>,
    refused: Vec<(String, String)>,
}

/// Runs Emperor's own `@turn` entry with these model replies, in order.
fn emperor_turn(replies: Vec<Scripted>) -> Turned {
    let loaded = load(
        &[
            ("consul", sources("consul")),
            ("emperor", sources("emperor")),
        ],
        "emperor",
    );
    let checked = ratio::check(&loaded);
    assert!(checked.is_clean(), "check: {:?}", checked.diagnostics);
    let program = ratio::lower(&loaded, &checked).expect("lowers");
    let prepared = ratio::prepare(&program).expect("prepares");
    let host = scripted_host(false, replies);

    let dispatched = Arc::new(Mutex::new(Vec::new()));
    let refused = Arc::new(Mutex::new(Vec::new()));
    host.tool(
        "dispatch",
        ToolClass::abort(false),
        Behaviour::Reply(Value::unit()),
    );
    let seen = Arc::clone(&dispatched);
    host.tool_handler(move |invocation| {
        let calls = invocation.tool_calls().expect("the calls read");
        let mut seen = seen.lock().expect("not poisoned");
        seen.extend(calls.iter().map(|c| c.id.to_string()));
        let done = Labelled::plain("done".to_string());
        Some(Ok(ToolResult::ok(&calls[0], done).into_value()))
    });
    let seen = Arc::clone(&refused);
    host.operation_handler(move |_, op| {
        if &*op.builtin != "tools.refuse" {
            return None;
        }
        let calls = tool_calls_in(&op.args).expect("the calls read");
        let reason = op
            .args
            .iter()
            .find(|(n, _)| &**n == "reason")
            .and_then(|(_, v)| v.as_text())
            .map(|r| r.to_string())
            .unwrap_or_default();
        seen.lock()
            .expect("not poisoned")
            .push((calls[0].id.to_string(), reason.clone()));
        let text = Labelled::plain(reason.clone());
        Some(Ok(
            ToolResult::refused(&calls[0], &reason, text).into_value()
        ))
    });

    host.load(&prepared);
    for origin in prepared.loaded().harnesses {
        if let FrameOrigin::Harness {
            package,
            entry_hash,
            key,
        } = origin
            && package.ends_with("emperor")
            && key.ends_with("::turn")
        {
            host.start_entry(FrameOrigin::Entry {
                package,
                entry_hash,
                key,
            });
        }
    }
    let turn = Value::record(vec![
        ("message", Value::text("Fix the parser.")),
        ("payloads", Value::list(Vec::new()).expect("a list")),
        ("attachments", Value::list(Vec::new()).expect("a list")),
        ("index", Value::int(0)),
        ("resumed", Value::bool(false)),
    ])
    .expect("a turn");
    let session = host.session();
    let entry = prepared
        .find_root("main.ratio", "turn")
        .expect("Emperor's turn");
    let evaluation = ratio::evaluate_with(
        Arc::clone(&prepared),
        entry,
        vec![turn],
        Limits::default(),
        CancelToken::new(),
        &session,
        Arc::clone(&host) as Arc<dyn Host>,
    )
    .expect("starts");
    let finished = ratio::block_on(evaluation);
    if let Outcome::Raised(e) = &finished.outcome {
        panic!(
            "the turn raised: {} {}",
            e.kind(&prepared),
            e.message().unwrap_or_default()
        );
    }
    let dispatched = dispatched.lock().expect("not poisoned").clone();
    let refused = refused.lock().expect("not poisoned").clone();
    Turned {
        dispatched,
        refused,
    }
}

/// A model reply carrying these `(id, tool, arguments)` calls.
fn calls(calls: &[(&str, &str, String)]) -> Scripted {
    let calls = calls
        .iter()
        .map(|(id, name, arguments)| ToolCall::new(id, name, Labelled::plain(arguments.clone())))
        .collect();
    Scripted::text("", Labels::NONE).with_tool_calls(calls)
}

fn done() -> Scripted {
    Scripted::text("Done.", Labels::NONE)
}

#[test]
fn emperors_turn_does_not_dispatch_a_call_held_for_a_plan_review() {
    let plan = serde_json::json!({
        "goal": "Fix the parser",
        "steps": [{"title": "Fix parse_int", "status": "pending"}],
    });
    let edit = serde_json::json!({"path": "src/parser.rs", "old_string": "a", "new_string": "b"});
    let turned = emperor_turn(vec![
        calls(&[
            ("plan", "update_plan", plan.to_string()),
            ("edit", "edit_file", edit.to_string()),
        ]),
        done(),
    ]);
    assert_eq!(turned.dispatched, ["plan"]);
    assert_eq!(turned.refused.len(), 1, "{:?}", turned.refused);
    assert_eq!(turned.refused[0].0, "edit");
    assert!(
        turned.refused[0].1.starts_with("held for plan review"),
        "{:?}",
        turned.refused
    );
}

#[test]
fn emperors_turn_does_not_dispatch_a_brief_over_2400_characters() {
    let brief = |n: usize| serde_json::json!({"brief": "x".repeat(n)}).to_string();
    let turned = emperor_turn(vec![
        calls(&[
            // The brief is measured as JSON text, its two quotes included.
            ("long", "spawn_agent", brief(2399)),
            ("fits", "spawn_agent", brief(2398)),
        ]),
        // The open-risk notice (the subagent's changes are not reviewed) brings one more reply.
        done(),
        done(),
    ]);
    assert_eq!(turned.dispatched, ["fits"]);
    assert_eq!(turned.refused.len(), 1, "{:?}", turned.refused);
    assert_eq!(turned.refused[0].0, "long");
    assert!(
        turned.refused[0].1.contains("longer than 2400 characters"),
        "{:?}",
        turned.refused
    );
}

/// `changes.ratio` alone, behind a `main.ratio` that looks one commit up as `check_claims` does.
const PROBE: &str = r#"
meta { name: "probe", version: "0.1.0", description: "looks one commit up", canary: "probe" }

import "./changes.ratio" {
  check_commit
}

pub fn look(sha: Str) -> Str {
  if let found = check_commit(sha).found {
    if found { "found" } else { "missing" }
  } else {
    "unknown"
  }
}
"#;

/// The commands that run when a subagent's report names the commit `sha`.
fn commands_for(sha: &str) -> Vec<String> {
    let mut files = sources("emperor");
    files.retain(|(f, _)| f == "changes.ratio" || f == "plan.ratio");
    // The dispatch obligation is declared in Emperor's `main.ratio`, which the probe leaves out,
    // so the opt-outs that name it are dropped here.
    for (_, text) in &mut files {
        *text = text.replace("@exempt(dispatchable) ", "");
    }
    files.push(("main.ratio".to_string(), PROBE.to_string()));
    let loaded = load(&[("probe", files)], "probe");
    assert!(loaded.is_clean(), "load: {:?}", loaded.diagnostics);
    let checked = ratio::check(&loaded);
    assert!(checked.is_clean(), "check: {:?}", checked.diagnostics);
    let program = ratio::lower(&loaded, &checked).expect("lowers");
    let prepared = ratio::prepare(&program).expect("prepares");
    let host = scripted_host(true, Vec::new());
    let commands = Arc::new(Mutex::new(Vec::new()));
    host.tool(
        "run_command",
        ToolClass::abort(false),
        Behaviour::Reply(Value::unit()),
    );
    let seen = Arc::clone(&commands);
    host.tool_handler(move |invocation| {
        let command = invocation
            .args
            .iter()
            .find(|(n, _)| &**n == "command")
            .and_then(|(_, v)| v.as_text())
            .map(|c| c.to_string())
            .expect("a command");
        seen.lock().expect("not poisoned").push(command);
        let result = Value::record(vec![
            ("exit_code", Value::int(0)),
            ("stdout", Value::text("commit\n")),
            ("stderr", Value::text("")),
            ("timed_out", Value::bool(false)),
        ]);
        Some(Ok(result.expect("a record")))
    });
    host.load(&prepared);
    let session = host.session();
    let entry = prepared.find_root("main.ratio", "look").expect("the probe");
    let evaluation = ratio::evaluate_with(
        Arc::clone(&prepared),
        entry,
        vec![Value::text(sha)],
        Limits::default(),
        CancelToken::new(),
        &session,
        Arc::clone(&host) as Arc<dyn Host>,
    )
    .expect("starts");
    let finished = ratio::block_on(evaluation);
    assert!(
        matches!(finished.outcome, Outcome::Returned(_)),
        "the probe raised"
    );
    let commands = commands.lock().expect("not poisoned").clone();
    commands
}

#[test]
fn a_reports_commit_runs_only_as_the_two_fixed_git_probes() {
    assert_eq!(
        commands_for("0123abc"),
        [
            "git cat-file -t 0123abc",
            "git -c core.quotePath=false diff-tree --root --no-commit-id --name-only -r -m 0123abc",
        ]
    );
    for hostile in ["0123abc; rm -rf .", "0123abc\nrm -rf .", "HEAD", "--all"] {
        assert_eq!(commands_for(hostile), Vec::<String>::new(), "{hostile:?}");
    }
}
