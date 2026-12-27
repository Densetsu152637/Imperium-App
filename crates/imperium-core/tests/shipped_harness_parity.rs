//! PV2-JOURNEYS: every harness package this build ships runs on Ratio's scripted host. Each runs
//! its `@turn` entry, else its `@task` entry, on the one fixed task of that entry kind, with no
//! model and no network. A package added to `harnesses/` is covered with no change here.

use std::sync::Arc;

use imperium_core::harnesses;
use imperium_engine::ratio::lang as ratio;
use ratio::frame::{Card, Context, Location, Scope, Structured};
use ratio::host::ModelCard;
use ratio::scripted::Scripted;
use ratio::{CancelToken, Host, Labels, Limits, Outcome, Value};

/// The fixed task of a `@turn` entry: a small plan to answer.
const TURN_TASK: &str = "\
# Plan: Move the data

Goal: Move the report data from PostgreSQL to MySQL with no data loss.

Acceptance:
- Row counts match for every table

Steps:
1. Back up PostgreSQL and test a restore.
2. Copy the rows to MySQL.
3. Compare row counts.
";

/// The fixed task of a `@task` entry. The `Tools:` line is the brief format Apparitor requires.
const TASK_BRIEF: &str = "Tools: Read\nAdd 1 and 1 and report the sum.";

/// The only tool the fixed tasks name.
const TASK_TOOLS: [&str; 1] = ["Read"];

/// A reply named by a phrase of the prompt that asks for it (concurrent calls must be named).
fn when(phrase: &str, text: &str) -> Scripted {
    Scripted {
        when: Some(phrase.to_owned()),
        ..Scripted::text(text, Labels::NONE)
    }
}

/// The replies for a turn: an empty finding list for each critique method, else a plain answer.
fn turn_replies() -> Vec<Scripted> {
    const EMPTY: &str = r#"{"findings": []}"#;
    let mut replies = Vec::new();
    for _ in 0..3 {
        for phrase in [
            "small enough to check",
            "what kind of",
            "does a rule actually license",
            "what defeats",
            "in what concrete situation",
            "rest only on other",
        ] {
            replies.push(when(phrase, EMPTY));
        }
        replies.push(when("Name the strongest alternative", "none"));
        replies.push(when("Copy out each claim", r#"{"claims": []}"#));
    }
    for _ in 0..3 {
        replies.push(Scripted::text("The plan is sound.", Labels::NONE));
    }
    replies
}

/// The replies for a task: a complete report with one checkable arithmetic step.
fn task_replies() -> Vec<Scripted> {
    let mut replies = Vec::new();
    for _ in 0..3 {
        replies.push(when(
            "Copy out every arithmetic step",
            r#"{"steps": [{"left": 1, "op": "add", "right": 1, "result": 2, "result_text": "2"}]}"#,
        ));
        replies.push(Scripted::text(
            "Done: added the numbers.\nVerified: 1 + 1 = 2.\nNot done: nothing.\nFinal answer: 2",
            Labels::NONE,
        ));
    }
    replies
}

/// Runs one shipped package and says why it did not pass.
fn run(name: &str) -> Result<(), String> {
    let home = tempfile::tempdir().map_err(|e| e.to_string())?;
    let program = harnesses::resolve(name, home.path())?.program;
    let empty = || Value::list(Vec::new()).map_err(|e| format!("{e:?}"));
    let (kind, (entry, origin), input) = if let Some(entry) = program.turn_entry() {
        let input = Value::record(vec![
            ("message", Value::text(TURN_TASK)),
            ("payloads", empty()?),
            ("attachments", empty()?),
            ("index", Value::int(0)),
            ("resumed", Value::bool(false)),
        ]);
        ("turn", entry, input)
    } else if let Some(entry) = program.task_entry() {
        let input = Value::record(vec![
            ("brief", Value::text(TASK_BRIEF)),
            ("title", Value::text("Add two numbers")),
            ("follow_up", Value::bool(false)),
        ]);
        ("task", entry, input)
    } else {
        return Err("it has neither a @turn nor a @task entry".to_owned());
    };
    let input = input.map_err(|e| format!("{e:?}"))?;

    let mut scope = Scope::session();
    scope.context = Context::Main;
    let host = Arc::new(ratio::ScriptedHost::new("turn", scope));
    for model in ["princeps", "default"] {
        host.card(ModelCard {
            name: Arc::from(model),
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
    // The user settings that would make Emperor ask the model about its own answer.
    let qualified = format!("user:{name}");
    for package in [name, qualified.as_str()] {
        for key in ["closed_book_guard", "goal_checks"] {
            host.setting(package, key, Value::text("off"));
        }
    }
    // What the engine answers besides model calls: an empty session with no tools. Anything else
    // stays unanswered and fails the run by name.
    host.operation_handler(|_, op| {
        let answer = match &*op.builtin {
            "context.main" | "context.new" | "context.fork" | "context.mark" => Value::int(1),
            "context.pending" | "context.messages" => Value::list(Vec::new()).ok()?,
            "session.plan" | "eval.task" => Value::none(),
            "session.info" => Value::record(vec![("max_steps", Value::int(8))]).ok()?,
            "model.resolve" => Value::record(vec![("local", Value::bool(true))]).ok()?,
            "model.window" => Value::int(32768),
            "tools.has" => Value::bool(false),
            "eval.is_headless" => Value::bool(true),
            "context.append_turn"
            | "context.append_task"
            | "context.append_assistant"
            | "context.notice"
            | "context.safe_point"
            | "context.rollback"
            | "eval.metric"
            | "eval.label"
            | "log.info"
            | "log.warn"
            | "log.debug"
            | "session.notify"
            | "memory.propose" => Value::unit(),
            _ => return None,
        };
        Some(Ok(answer))
    });
    for reply in if kind == "turn" {
        turn_replies()
    } else {
        task_replies()
    } {
        host.script(reply);
    }
    host.load(&program.prepared);
    host.start_entry(origin);
    let session = host.session();
    let evaluation = ratio::evaluate_with(
        Arc::clone(&program.prepared),
        entry,
        vec![input],
        Limits {
            steps: 200_000,
            ..Limits::default()
        },
        CancelToken::new(),
        &session,
        Arc::clone(&host) as Arc<dyn Host>,
    )
    .map_err(|e| format!("did not start: {e}"))?;
    let finished = ratio::block_on(evaluation);

    let outside: Vec<String> = host
        .seen()
        .into_iter()
        .map(|call| call.tool)
        .filter(|tool| !TASK_TOOLS.contains(&tool.as_str()))
        .collect();
    if !outside.is_empty() {
        return Err(format!("called tools outside its frame: {outside:?}"));
    }
    match &finished.outcome {
        Outcome::Returned(value) => {
            let text = ratio::interp::to_json_text(&program.prepared, value);
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("{e}: {text}"))?;
            if kind == "task" && value["ok"] != true {
                return Err(format!("reported not ok: {text}"));
            }
            Ok(())
        }
        Outcome::Raised(error) => Err(format!(
            "raised {} {}",
            error.kind(&program.prepared),
            error.message().unwrap_or_default()
        )),
    }
}

#[test]
fn every_shipped_package_finishes_its_fixed_task_inside_its_frame() {
    let names = harnesses::shipped();
    assert!(!names.is_empty());
    let failures: Vec<String> = names
        .into_iter()
        .filter_map(|name| run(name).err().map(|why| format!("{name}: {why}")))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
