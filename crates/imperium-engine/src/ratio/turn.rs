//! Running a package's `@turn` entry for one turn on a [`RatioHost`]: the turn as Ratio's `Turn` value, the entry started once at the session's path, the
//! evaluation with the host, and the `Reply` (or the raised error) and notices it ended with.
//! A subagent's harness starts its `@task` entry instead, with the brief as Ratio's `TaskInput`.

use std::sync::Arc;

use ::ratio::frame::Session;
use ::ratio::host::Host;
use ::ratio::{CancelToken, Labels, Limits, Outcome, SessionStore, Value};

use super::replay::{TapeReport, Taped};
use super::{Program, RatioHost};

/// What the user sent this turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnInput {
    pub message: String,
    /// The turn's index in the session (0 for the first).
    pub index: i64,
    /// Whether the session was resumed before this turn.
    pub resumed: bool,
}

/// A subagent's task, as a `@task` entry takes it (Ratio's `TaskInput`): the brief its delegator
/// wrote, the task's title, the agent file it runs as, and whether it is a follow-up.
///
/// Ratio v0.7.0 has no way for a host to build an enum value, so `access` is left out of the
/// record: a program that reads it reads `none`. A subagent's write authority is its frame's
/// and its folders', never this field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskStart {
    pub brief: String,
    pub title: String,
    /// The agent file's name (`TaskInput.profile.name`), when the subagent runs as one.
    pub profile: Option<String>,
    pub follow_up: bool,
    /// The labels the brief carries (a brief written from a labelled conversation).
    pub labels: Labels,
}

/// What an entry is started with: a turn for `@turn`, a task for `@task`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryInput {
    Turn(TurnInput),
    Task(TaskStart),
}

/// The entry's `Reply` (a `@task` entry's `Report`, read as one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    /// `done`, `step_limit`, `question` or `stopped`; a `Report` is `done` when `ok`, `failed`
    /// when not, and `question` when it asks one.
    pub status: String,
    /// The returned value's labels and the main conversation's at the end of the turn: the
    /// reply is stored with them, so a later turn never sends what depends on a secret to a
    /// hosted model.
    pub labels: Labels,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnOutcome {
    /// The reply, or the raised error's kind and message.
    pub reply: Result<Reply, (String, String)>,
    /// `Finished::notices` and the host's own, for the session.
    pub notices: Vec<String>,
    pub steps: u64,
    /// The turn's tape, when it was recorded.
    pub tape: Option<String>,
    /// What the turn did with its tape, recorded or replayed.
    pub tape_report: Option<TapeReport>,
}

/// Whether a turn records its effects, or replays them from a tape, and the session's tape key (redaction digests of labelled data are keyed with it).
#[derive(Debug, Clone)]
pub enum TapeMode {
    /// A workflow run's turn, streamed to its journal or continued from it.
    Journal {
        key: [u8; 32],
        journal: crate::workflow_run::RunJournal,
        guard: std::sync::Arc<crate::workflow_run::WorkflowGuard>,
    },
    Record {
        key: [u8; 32],
    },
    /// As `Record`, with a digest-only entry for every output-only effect, which a replay checks
    /// where it happens.
    RecordFull {
        key: [u8; 32],
    },
    /// Every effect answered from `tape`, verified against it: no model is called.
    Replay {
        tape: String,
        key: [u8; 32],
    },
    /// As `Replay`, but an effect whose request differs from the tape's is made live and listed
    /// ([`TapeReport::diverged`]).
    Lenient {
        tape: String,
        key: [u8; 32],
    },
}

/// What a turn runs with beyond its host and program.
#[derive(Debug, Clone, Default)]
pub struct TurnExtras {
    /// The agent's persistent store (`Evaluation::with_store`).
    pub store: Option<Arc<SessionStore>>,
    pub tape: Option<TapeMode>,
}

fn task_value(task: &TaskStart) -> Result<Value, String> {
    let mut fields = vec![
        ("brief", Value::text(&task.brief).with_labels(task.labels)),
        ("title", Value::text(&task.title)),
        ("follow_up", Value::bool(task.follow_up)),
    ];
    if let Some(name) = &task.profile {
        fields.push((
            "profile",
            Value::record(vec![("name", Value::text(name))]).map_err(|e| format!("{e:?}"))?,
        ));
    }
    Value::record(fields).map_err(|e| format!("{e:?}"))
}

fn turn_value(input: &TurnInput) -> Result<Value, String> {
    let empty = || Value::list(Vec::new()).map_err(|e| format!("{e:?}"));
    Value::record(vec![
        ("message", Value::text(&input.message)),
        ("payloads", empty()?),
        ("attachments", empty()?),
        ("index", Value::int(input.index)),
        ("resumed", Value::bool(input.resumed)),
    ])
    .map_err(|e| format!("{e:?}"))
}

/// Runs `program`'s `@turn` entry once on `host`, in a session of the host's own scope
/// ([`super::HostConfig::scope`], whose `context` must be `main` for an entry that uses the main
/// conversation).
///
/// # Errors
///
/// When the package has no `@turn` entry or the evaluation cannot start (the turn did not run);
/// an error the program raised is a [`TurnOutcome`] with `reply: Err`.
pub async fn run_turn(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &TurnInput,
    limits: Limits,
    cancel: CancelToken,
) -> Result<TurnOutcome, String> {
    run_turn_with(host, program, input, limits, cancel, TurnExtras::default()).await
}

/// [`run_turn`] with the agent's store and a tape to record or replay.
///
/// # Errors
///
/// As [`run_turn`], and a tape Ratio refuses (malformed, over a bound, another version, a blob
/// that does not match its digest).
pub async fn run_turn_with(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &TurnInput,
    limits: Limits,
    cancel: CancelToken,
    extras: TurnExtras,
) -> Result<TurnOutcome, String> {
    run_entry(
        host,
        program,
        &EntryInput::Turn(input.clone()),
        limits,
        cancel,
        extras,
    )
    .await
}

/// Runs `program`'s `@turn` entry with a turn, or its `@task` entry with a task, as
/// [`run_turn_with`] does.
///
/// # Errors
///
/// As [`run_turn_with`]; a task for a package without a `@task` entry does not start.
pub async fn run_entry(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &EntryInput,
    limits: Limits,
    cancel: CancelToken,
    extras: TurnExtras,
) -> Result<TurnOutcome, String> {
    let taped = extras
        .tape
        .as_ref()
        .map(|mode| Taped::new(host, mode))
        .transpose()?;
    run_taped(host, program, input, limits, cancel, extras.store, taped).await
}

/// [`run_entry`] on a tape already opened for the turn.
pub(super) async fn run_taped(
    host: &Arc<RatioHost>,
    program: &Program,
    input: &EntryInput,
    limits: Limits,
    cancel: CancelToken,
    store: Option<Arc<SessionStore>>,
    taped: Option<Taped>,
) -> Result<TurnOutcome, String> {
    let ((entry, origin), value) = match input {
        EntryInput::Turn(turn) => (
            program
                .turn_entry()
                .ok_or_else(|| format!("{} has no `@turn` entry", program.name))?,
            turn_value(turn)?,
        ),
        EntryInput::Task(task) => (
            program
                .task_entry()
                .ok_or_else(|| format!("{} has no `@task` entry", program.name))?,
            task_value(task)?,
        ),
    };
    host.load(&program.prepared);
    host.new_turn();
    if let EntryInput::Turn(_) = input {
        host.note_turn_input(value.clone());
    }
    host.start_entry(origin);
    let session = Session {
        scope: host.session_scope(),
        root: Arc::from(host.root()),
    };
    let evaluated: Arc<dyn Host> = match &taped {
        Some(taped) => taped.host(),
        None => Arc::clone(host) as Arc<dyn Host>,
    };
    let prepared = Arc::clone(&program.prepared);
    let started = match &program.overlay {
        Some(overlay) => ::ratio::evaluate_with_overlay(
            prepared,
            entry,
            vec![value],
            limits,
            cancel,
            &session,
            evaluated,
            overlay,
        ),
        None => ::ratio::evaluate_with(
            prepared,
            entry,
            vec![value],
            limits,
            cancel,
            &session,
            evaluated,
        ),
    };
    let mut evaluation =
        started.map_err(|e| format!("{}: the turn could not start: {e}", program.name))?;
    if let Some(store) = store {
        evaluation = evaluation.with_store(store);
    }
    if let Some(taped) = &taped {
        evaluation = evaluation.with_tape(taped.tape());
    }
    let finished = evaluation.await;
    let (recorded, tape_report) = match &taped {
        Some(taped) => {
            let (tape, report) = taped.finish();
            (tape, Some(report))
        }
        None => (None, None),
    };
    let mut notices = finished.notices.clone();
    notices.extend(host.take_notices());
    let reply = match &finished.outcome {
        Outcome::Returned(v) => {
            let json = ::ratio::interp::to_json_text(&program.prepared, v);
            let parsed: serde_json::Value = serde_json::from_str(&json)
                .map_err(|e| format!("{}: the reply is not JSON: {e}", program.name))?;
            let text = parsed["text"].as_str().unwrap_or_default().to_owned();
            let labels = v.scan() | host.main_labels();
            Ok(match input {
                EntryInput::Turn(_) => Reply {
                    text,
                    status: parsed["status"].as_str().unwrap_or("done").to_owned(),
                    labels,
                },
                EntryInput::Task(_) => report(&parsed, text, labels),
            })
        }
        Outcome::Raised(e) => Err((e.kind(&program.prepared), e.message().unwrap_or_default())),
    };
    Ok(TurnOutcome {
        reply,
        notices,
        steps: finished.steps,
        tape: recorded,
        tape_report,
    })
}

/// A `@task` entry's `Report` (`{ text, ok, question? }`) as a reply: a question it asks
/// follows its text.
fn report(parsed: &serde_json::Value, text: String, labels: Labels) -> Reply {
    let ok = parsed["ok"].as_bool().unwrap_or(false);
    match parsed["question"].as_str().filter(|q| !q.trim().is_empty()) {
        Some(question) => Reply {
            text: if text.trim().is_empty() {
                question.to_owned()
            } else {
                format!("{text}\n\nQuestion: {question}")
            },
            status: "question".to_owned(),
            labels,
        },
        None => Reply {
            text,
            status: if ok { "done" } else { "failed" }.to_owned(),
            labels,
        },
    }
}
