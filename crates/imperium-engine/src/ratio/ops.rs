//! The engine operations a Ratio program makes (`Host::operate`), by family. Stage 1 answers every operation in Consul's prepared program: the main
//! conversation (`context.main`, `context.append_turn`, `context.append_assistant`), the run
//! (`eval.task`, `eval.label`, `eval.metric`, `eval.is_headless`), `tools.has`, `model.window`, `model.current`
//! and `meta.setting`; stage 3 adds `tools.refuse`, `session.info`, `session.plan` and
//! `context.pending`. Any other built-in is `Unsupported`, naming it. Tool calls are not
//! operations: they reach `call_tool` (`gate.rs`).
//!
//! Stage 7 adds `memory.*` and `session.*`. A built-in that is one of the agent's tools runs as
//! that tool; one that reads memory or acts on the session's files is decided under its tool's or
//! pseudo-tool's name and run here ([`HostTool`](super::HostTool)). Ratio gives a host no way to
//! build an enum value, so a memory's `scope`, `kind` and `confidence` are their names as text.
//!
//! Stage 8 adds the engine reads of `tools.*` and `eval.run_tests` (`typed/mod.rs`), and to
//! `context.*` pins (`conv.rs`) and artefacts: a session's artefacts are its own, so what a
//! program stores can be given to `delegate_chunks`, and it is lost when the daemon restarts.
//!
//! `commitments.*` is answered from the session's [`CommitmentStore`](super::CommitmentStore). The
//! keys a request carries are met with those Imperium recorded for the frame, the author is the
//! host's own record of the agent and frame, and every entry is answered as untrusted.
//!
//! `context.scope_open`, `context.scope_close` and `context.recall` are answered by
//! [`ProgramScopes`](super::ProgramScopes) (`program_scopes.rs`), with `harness.task_scope` on.
//!
//! **Private memories.** While `ratio.secrets` is on, what is read from an entry the user marked
//! private is labelled ([`PRIVATE_MEMORY`]), and the session's record of the call does not hold
//! it. The entry is in no index and no recalled block, and a tool call that would read it as
//! plain text is refused: early in `gate.rs`, and by the agent's memory tools themselves for the
//! calls of a program or a subagent.

use std::collections::BTreeMap;
use std::sync::Arc;

use ::ratio::frame::{FrameCtx, Mode};
use ::ratio::host::{
    DeniedBy, EffectCtx, HostError, HostFuture, Operation, SinkRule, operation_rule,
};
use ::ratio::interp::commitments::KeySet;
use ::ratio::{Labels, Value};
use imperium_api::framing::ratio::frame_data;
use imperium_memory::{Confidence, Entry, Scope as MemoryScope, Share, environment};
use serde_json::json;

use super::{
    Commitment, CommitmentKind, CommitmentStatus, ConvMessage, HostToolKind, MAIN_CONVERSATION,
    ModelEntry, Proposal, RatioHost, ready,
};
use crate::{CheckpointError, SessionMemory, TurnCheckpoints};

/// The label source of a memory the user marked private.
pub(super) const PRIVATE_MEMORY: Labels = Labels::source(1);

/// The label source of an answer the program asked for as a secret (`session.ask`).
const SECRET_ANSWER: Labels = Labels::source(2);

/// The most hits a memory search answers with.
const MAX_HITS: usize = 50;

/// The most characters of a memory's body a hit carries.
const SNIPPET_CHARS: usize = 240;

/// The most characters of a checkpoint's label or a branch's title.
const MAX_LABEL_CHARS: usize = 200;

/// What a checkpoint's handle starts with, before its number.
const CHECKPOINT: &str = "checkpoint:";

/// The longest a `meta.setting` value may be (Ratio chapter 06): a longer one is refused when
/// it is read.
pub const MAX_SETTING_BYTES: usize = 4096;

/// The most chunks `context.chunks` makes of one artefact.
const MAX_CHUNKS: usize = 64;

/// The most artefacts one turn stores, and the most characters they hold together: the session
/// keeps them in memory until it ends.
const MAX_ARTEFACTS: usize = 256;
const MAX_ARTEFACT_CHARS: usize = 64 * 1024 * 1024;

/// The prefix of an authored package's qualified name: `meta.setting` answers none for one.
const AUTHORED: &str = "authored:";

fn arg<'a>(op: &'a Operation, name: &str) -> Option<&'a Value> {
    op.args.iter().find(|(n, _)| &**n == name).map(|(_, v)| v)
}

fn text_arg(op: &Operation, name: &str) -> Option<String> {
    arg(op, name).and_then(Value::as_text).map(str::to_owned)
}

fn int_arg(op: &Operation, name: &str) -> Result<i64, HostError> {
    arg(op, name)
        .and_then(Value::as_int)
        .ok_or_else(|| invalid(&format!("`{name}` is missing")))
}

fn labelled(op: &Operation) -> bool {
    op.secret || op.args.iter().any(|(_, v)| !v.scan().is_empty())
}

/// Refuses an operation that would take a labelled value to a sink, whatever Ratio's own guard
/// did.
///
/// # Errors
///
/// `Denied { by: secrecy }`.
pub(super) fn refuse_secret(op: &Operation) -> Result<(), HostError> {
    if labelled(op) && operation_rule(&op.builtin) == SinkRule::Refuse {
        return Err(HostError::secrecy(format!(
            "Imperium refuses a secret to `{}`",
            op.builtin
        )));
    }
    Ok(())
}

/// An error's message, for the session's record of the call.
pub(super) fn message_of(error: &HostError) -> String {
    match error {
        HostError::Denied { message, .. }
        | HostError::Timeout { message }
        | HostError::NotFound { message }
        | HostError::Unsupported { message }
        | HostError::Invalid { message }
        | HostError::RateLimited { message } => message.clone(),
        HostError::ToolFailed { message, .. } | HostError::ModelFailed { message } => {
            message.value.clone()
        }
        HostError::Cancelled(_) => "the call was cancelled".to_owned(),
    }
}

/// A message of the main conversation, as stage 1 keeps it (append-only; the engine owns
/// conversations with handles, forks and digests from stage 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainMessage {
    pub role: &'static str,
    pub text: String,
}

/// What the run recorded through `eval.*`: the headless JSON's `ratio` block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunRecord {
    /// `eval.metric`: name, value and tags.
    pub metrics: Vec<(String, f64, BTreeMap<String, String>)>,
    /// `eval.label`: key and value (a later value for a key replaces the earlier one).
    pub labels: BTreeMap<String, String>,
    /// `eval.score`: name, value from 0 to 1 and the reason, when the program gave one.
    pub scores: Vec<(String, f64, Option<String>)>,
    /// `eval.expect`: name and whether it held.
    pub expectations: Vec<(String, bool)>,
}

/// A plan step's status by its name in Ratio's `StepStatus`.
fn step_status(status: &imperium_protocol::session::StepStatus) -> &'static str {
    use imperium_protocol::session::StepStatus;
    match status {
        StepStatus::Pending => "pending",
        StepStatus::InProgress => "in_progress",
        StepStatus::Done => "done",
        StepStatus::Blocked => "blocked",
        StepStatus::Skipped => "skipped",
    }
}

/// The most metrics, and the most scores and expectations, one turn records.
const MAX_METRICS: usize = 10_000;

impl RatioHost {
    pub(super) fn answer(&self, frame: &FrameCtx, op: &Operation) -> Result<Value, HostError> {
        match &*op.builtin {
            "context.scope_open" | "context.scope_close" | "context.recall" => {
                self.scope_operation(frame, op)
            }
            "context.main" => Ok(Value::int(MAIN_CONVERSATION)),
            "context.current" => Ok(Value::int(self.current_conversation(frame)?.0 as i64)),
            "context.new" => {
                let system = op
                    .prompt("system")
                    .map(|r| super::models::rendered_text(r))
                    .unwrap_or_default();
                Ok(Value::int(
                    self.convs.create(&self.convs.owner(&frame.path), system),
                ))
            }
            "context.fork" => {
                let id = self.conv_arg(op)?;
                Ok(Value::int(self.convs.fork(
                    &self.convs.owner(&frame.path),
                    id,
                    None,
                )?))
            }
            "context.fork_at" => {
                let id = self.conv_arg(op)?;
                let mark = int_arg(op, "mark")?;
                let upto = usize::try_from(mark).map_err(|_| invalid("a negative mark"))?;
                Ok(Value::int(self.convs.fork(
                    &self.convs.owner(&frame.path),
                    id,
                    Some(upto),
                )?))
            }
            "context.mark" => Ok(Value::int(self.convs.mark(self.conv_arg(op)?)?)),
            "context.rollback" => {
                let id = self.conv_arg(op)?;
                let owner = self.owner_of(frame, id);
                Ok(Value::int(self.convs.rollback(
                    &owner,
                    id,
                    int_arg(op, "mark")?,
                )?))
            }
            "context.labelled" => Ok(Value::bool(
                !self.convs.labels(self.conv_arg(op)?)?.is_empty(),
            )),
            "context.append_turn" => {
                let id = self.main_arg(op)?;
                let turn = arg(op, "turn").ok_or_else(|| invalid("`turn` is missing"))?;
                self.once_per_turn(op)?;
                let (message, data) = turn_parts(turn);
                let (text, spans) = self.preamble.message_with_data(message, &data);
                self.convs.append_turn_message(
                    ConvMessage::new("user", text, turn.scan())
                        .with_images(self.preamble.images.clone()),
                    spans,
                )?;
                self.note_labelled(id);
                debug_assert_eq!(id, MAIN_CONVERSATION);
                Ok(Value::unit())
            }
            "context.append_task" => {
                let id = self.main_arg(op)?;
                let task = arg(op, "task").ok_or_else(|| invalid("`task` is missing"))?;
                self.once_per_turn(op)?;
                let brief = task
                    .field("brief")
                    .and_then(|b| b.as_text().map(str::to_owned))
                    .unwrap_or_default();
                let (text, spans) = self
                    .preamble
                    .message(imperium_api::framing::ratio::frame_task(&brief));
                self.convs.append_turn_message(
                    ConvMessage::new("user", text, task.scan())
                        .with_images(self.preamble.images.clone()),
                    spans,
                )?;
                self.note_labelled(id);
                Ok(Value::unit())
            }
            "context.append_assistant" => {
                let id = self.conv_arg(op)?;
                let owner = self.owner_of(frame, id);
                let value = arg(op, "text");
                let text = value
                    .and_then(Value::as_text)
                    .map(str::to_owned)
                    .unwrap_or_default();
                // A reply written by the program after a secret is labelled like any other.
                let labels = value.map_or(Labels::NONE, Value::scan);
                self.convs
                    .append_reply(&owner, id, text, Vec::new(), labels)?;
                self.note_labelled(id);
                Ok(Value::unit())
            }
            "context.notice" => {
                let id = self.conv_arg(op)?;
                let owner = self.owner_of(frame, id);
                let text = text_arg(op, "text").unwrap_or_default();
                let data = arg(op, "data").filter(|d| !d.is_none());
                let framed = data
                    .and_then(Value::as_text)
                    .map(|data| frame_data("notice", data));
                let labels = data.map_or(Labels::NONE, Value::scan);
                self.convs
                    .append_notice(&owner, id, text, framed.as_deref(), labels)?;
                self.note_labelled(id);
                Ok(Value::unit())
            }
            "context.safe_point" => {
                let id = self.conv_arg(op)?;
                if id != MAIN_CONVERSATION {
                    return Err(HostError::unsupported(
                        "`context.safe_point` is answered for the main conversation only",
                    ));
                }
                let (steered, notices) = self.take_safe_point();
                let steered: Vec<Value> = steered.iter().map(|t| Value::text(t)).collect();
                Value::record(vec![
                    (
                        "steered",
                        Value::list(steered).map_err(|e| invalid(&format!("{e:?}")))?,
                    ),
                    (
                        "notices",
                        Value::int(i64::try_from(notices).unwrap_or(i64::MAX)),
                    ),
                    ("compacted", Value::bool(false)),
                    (
                        "paused_agents",
                        Value::list(Vec::new()).map_err(|e| invalid(&format!("{e:?}")))?,
                    ),
                ])
                .map_err(|e| invalid(&format!("{e:?}")))
            }
            "context.append_user" => Err(HostError::unsupported(
                "`context.append_user` renders a prompt, which needs Ratio's render function; it \
                 is not in this release's pin, and the conversation is unchanged",
            )),
            "context.system"
            | "context.system_default"
            | "context.messages"
            | "context.last"
            | "context.excerpt"
            | "context.snapshot"
            | "context.tokens"
            | "context.fits" => Err(HostError::unsupported(format!(
                "`{}` returns a value Imperium cannot build before Ratio's public API gives \
                     it a constructor (a prompt, a transcript or a count)",
                op.builtin
            ))),
            "context.window" => Ok(self
                .window_of(frame, op)
                .and_then(|w| i64::try_from(w).ok())
                .map_or_else(Value::none, Value::int)),
            "context.remaining" => {
                let id = self.conv_arg(op)?;
                let view = self.convs.peek(id)?;
                let used: u64 = view
                    .messages
                    .iter()
                    .map(|m| super::estimate_tokens(&m.text))
                    .sum::<u64>()
                    + super::estimate_tokens(&view.system);
                Ok(self
                    .window_of(frame, op)
                    // The reply reserve is 15 % of the window.
                    .map(|w| i64::try_from(w - w / 100 * 15).unwrap_or(i64::MAX) - used as i64)
                    .map_or_else(Value::none, Value::int))
            }
            "context.pin" => {
                let id = self.conv_arg(op)?;
                let to = arg(op, "to").filter(|v| !v.is_none());
                let to = to.map(|_| int_arg(op, "to")).transpose()?;
                // A pin is held through a compaction, which a conversation of unknown window has
                // none of: such a one has no budget either.
                let budget = self.window_of(frame, op).map(|window| window / 4);
                self.convs
                    .pin(
                        &self.owner_of(frame, id),
                        id,
                        (int_arg(op, "from")?, to),
                        required_text(op, "reason")?,
                        budget,
                    )
                    .map(Value::int)
            }
            "context.unpin" => {
                let owner = self.convs.owner(&frame.path);
                self.convs.unpin(&owner, int_arg(op, "pin")?)?;
                Ok(Value::unit())
            }
            "context.pins" => {
                let count = |n: u64| Value::int(i64::try_from(n).unwrap_or(i64::MAX));
                let pins: Result<Vec<Value>, HostError> = self
                    .convs
                    .pins(self.conv_arg(op)?)?
                    .into_iter()
                    .map(|pin| {
                        Value::record(vec![
                            ("reason", Value::text(&pin.reason)),
                            ("messages", count(pin.messages.len() as u64)),
                            ("tokens", count(pin.tokens)),
                        ])
                        .map_err(too_large)
                    })
                    .collect();
                Value::list(pins?).map_err(too_large)
            }
            "context.store" => self.store_artefact(op),
            "context.read_artefact" => {
                let text = self.artefact_arg(op)?;
                let count = |name: &str, default: usize| match arg(op, name) {
                    None => Ok(default),
                    Some(_) => usize::try_from(int_arg(op, name)?)
                        .map_err(|_| invalid(&format!("a negative `{name}`"))),
                };
                let (offset, limit) = (count("offset", 0)?, count("limit", 32_000)?);
                let read: String = text.chars().skip(offset).take(limit).collect();
                Ok(Value::text(&read))
            }
            "context.chunks" => {
                let text = self.artefact_arg(op)?;
                let tokens = u64::try_from(int_arg(op, "chunk_tokens")?)
                    .ok()
                    .filter(|tokens| *tokens > 0)
                    .ok_or_else(|| invalid("`chunk_tokens` must be at least 1"))?;
                let chunks = crate::artefacts::split(&text, tokens);
                if chunks.len() > MAX_CHUNKS {
                    return Err(invalid(&format!(
                        "that would make {} chunks, more than {MAX_CHUNKS}; raise `chunk_tokens`",
                        chunks.len()
                    )));
                }
                texts(&chunks)
            }
            // A task's `raw` is a `Json` value, which a host cannot build through Ratio's public
            // API at the pin: the run's task is not given (Consul then takes its defaults).
            "eval.task" => Ok(Value::none()),
            // Fixtures, scripted models and tools are the testing host's alone: no session acts on them.
            "eval.fixture" | "eval.script_model" | "eval.script_tool" => Err(HostError::Invalid {
                message: format!(
                    "`{}` is for Ratio's testing host only; a session never scripts a model or a                      tool",
                    op.builtin
                ),
            }),
            "tools.refuse" => self.refuse(frame, op),
            "session.info" => self.session_info(frame),
            "session.plan" => Ok(self.session_plan()),
            // What the next safe point would take. Ratio gives a host no way to build the
            // `PendingKind` its records hold, so nothing is reported pending: steering that
            // arrives while the model writes its last reply joins at the next turn's first
            // safe point, never lost.
            "context.pending" => Value::list(Vec::new())
                .map_err(|fault| invalid(&format!("`context.pending`: {fault:?}"))),
            "eval.is_headless" => Ok(Value::bool(self.headless)),
            "eval.label" => {
                let key = text_arg(op, "key").unwrap_or_default();
                let value = text_arg(op, "value").unwrap_or_default();
                self.record().labels.insert(key, value);
                Ok(Value::unit())
            }
            "eval.metric" => {
                let name = text_arg(op, "name").unwrap_or_default();
                let value = arg(op, "value")
                    .and_then(|v| v.as_float().or_else(|| v.as_int().map(|i| i as f64)))
                    .unwrap_or(0.0);
                let tags = arg(op, "tags")
                    .and_then(Value::entries)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k.as_text().unwrap_or_default().to_owned(),
                            v.as_text().unwrap_or_default().to_owned(),
                        )
                    })
                    .collect();
                let mut record = self.record();
                if record.metrics.len() < MAX_METRICS {
                    record.metrics.push((name, value, tags));
                }
                Ok(Value::unit())
            }
            "eval.score" => {
                let name = text_arg(op, "name").unwrap_or_default();
                let value = arg(op, "value")
                    .and_then(|v| v.as_float().or_else(|| v.as_int().map(|i| i as f64)))
                    .filter(|v| (0.0..=1.0).contains(v))
                    .ok_or_else(|| invalid("a score is a number from 0 to 1"))?;
                let mut record = self.record();
                if record.scores.len() < MAX_METRICS {
                    record.scores.push((name, value, text_arg(op, "reason")));
                }
                Ok(Value::unit())
            }
            "eval.expect" => {
                let held = arg(op, "cond")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| invalid("`cond` is missing"))?;
                let mut record = self.record();
                if record.expectations.len() < MAX_METRICS {
                    let name = text_arg(op, "name").unwrap_or_default();
                    record.expectations.push((name, held));
                }
                Ok(Value::bool(held))
            }
            // A tool the agent has (or the turn's change set, when the session has one) that
            // the frame's scope, as Imperium recorded it, allows. A call to it may still be
            // asked or refused.
            "tools.has" => {
                let named = text_arg(op, "name").unwrap_or_default();
                let allowed = self
                    .frames
                    .scope_of(&frame.path)
                    .is_some_and(|scope| scope.tools.allows(&named));
                let had = if named == crate::turn_changes::TOOL {
                    self.has_changes()
                } else {
                    self.dispatcher.is_some() && self.tool_specs.iter().any(|t| t.name == named)
                };
                Ok(Value::bool(allowed && had))
            }
            "model.window" => {
                let named = arg(op, "model")
                    .filter(|v| !v.is_none())
                    .and_then(|v| self.model_name(v))
                    .or_else(|| {
                        frame
                            .settings
                            .model
                            .as_ref()
                            .and_then(|v| self.model_name(v))
                    })
                    .unwrap_or_else(|| "default".to_owned());
                Ok(self
                    .model(&named)
                    .ok()
                    .and_then(|e| e.card.window)
                    .and_then(|w| i64::try_from(w).ok())
                    .map_or_else(Value::none, Value::int))
            }
            // The frame's model: the one a `model.chat` naming none calls.
            "model.current" => {
                model_card(self.frame_model(frame).ok_or_else(|| HostError::NotFound {
                    message: "no model in this session".to_owned(),
                })?)
            }
            "model.resolve" => {
                let named = arg(op, "m")
                    .and_then(|v| self.model_name(v))
                    .ok_or_else(|| invalid("`model.resolve`: no model named"))?;
                model_card(self.model(&named)?)
            }
            "meta.setting" => self.setting(op),
            "meta.harness" => self.declared_harness(op),
            "meta.has_harness" => Ok(Value::bool(
                self.frames
                    .declared(&text_arg(op, "name").unwrap_or_default())
                    .is_some(),
            )),
            "tools.offered" | "tools.spec" | "tools.skills" | "tools.mcp_servers"
            | "tools.plugins" => self.tools_read(frame, op),
            name if name.starts_with("commitments.") => self.commitments_operation(frame, op),
            other => Err(HostError::unsupported(format!(
                "`{other}` is not answered by RatioHost yet"
            ))),
        }
    }

    /// `meta.harness(name)`: the declared package and public harness it names. Ratio checks the
    /// trust rules and the signature, and builds the value.
    fn declared_harness(&self, op: &Operation) -> Result<Value, HostError> {
        let name = text_arg(op, "name").unwrap_or_default();
        let not_found = || HostError::NotFound {
            message: "no package of that name was declared when this turn was prepared".to_owned(),
        };
        let (package, harness) = self.frames.declared(&name).ok_or_else(not_found)?;
        Value::record(vec![
            ("package", Value::text(&package)),
            ("harness", Value::text(&harness)),
        ])
        .map_err(|_| invalid("a `meta.harness` answer could not be built"))
    }

    /// `meta.setting(key)`: `[harness.settings."<package>"]` of the user's configuration only,
    /// for the call site's package (never an authored one), at most 4 KiB.
    fn setting(&self, op: &Operation) -> Result<Value, HostError> {
        let package = text_arg(op, "package").unwrap_or_default();
        let key = text_arg(op, "key").unwrap_or_default();
        if package.is_empty() || package.starts_with(AUTHORED) {
            return Ok(Value::none());
        }
        let Some(value) = self.settings.get(&package).and_then(|s| s.get(&key)) else {
            return Ok(Value::none());
        };
        if value.len() > MAX_SETTING_BYTES {
            return Err(HostError::Invalid {
                message: format!(
                    "`[harness.settings.\"{package}\"] {key}` is longer than \
                     {MAX_SETTING_BYTES} bytes"
                ),
            });
        }
        Ok(Value::text(value))
    }

    /// `context.store`: the handle holds what a program may ask of the artefact without reading
    /// it. A labelled text never comes here ([`refuse_secret`]): the store keeps no labels.
    fn store_artefact(&self, op: &Operation) -> Result<Value, HostError> {
        let text = required_text(op, "text")?;
        let chars = text.chars().count();
        let session = self.reads(op)?;
        let mut stored = super::lock(&self.stored);
        if stored.0 >= MAX_ARTEFACTS || stored.1 + chars > MAX_ARTEFACT_CHARS {
            return Err(invalid(&format!(
                "a turn stores at most {MAX_ARTEFACTS} artefacts and {MAX_ARTEFACT_CHARS} \
                 characters"
            )));
        }
        *stored = (stored.0 + 1, stored.1 + chars);
        drop(stored);
        let id = session.store(&text);
        let count = |n: usize| Value::int(i64::try_from(n).unwrap_or(i64::MAX));
        let name = text_arg(op, "name").map(|name| short(&name));
        Value::record(vec![
            ("id", Value::text(&id)),
            (
                "name",
                name.as_deref().map_or_else(Value::none, Value::text),
            ),
            ("chars", count(chars)),
            ("lines", count(text.lines().count())),
            (
                "outline",
                Value::text(&crate::artefacts::outline(&text).join("\n")),
            ),
        ])
        .map_err(too_large)
    }

    /// The text of the artefact an operation names.
    fn artefact_arg(&self, op: &Operation) -> Result<Arc<str>, HostError> {
        let id = arg(op, "a").and_then(|artefact| artefact.field("id"));
        let id = id
            .as_ref()
            .and_then(Value::as_text)
            .ok_or_else(|| invalid("`a` is no artefact"))?;
        self.reads(op)?.artefact(id).ok_or_else(|| {
            not_found(&format!(
                "no artefact {id} (artefacts are lost when the daemon restarts)"
            ))
        })
    }

    /// The conversation an operation names.
    fn conv_arg(&self, op: &Operation) -> Result<i64, HostError> {
        arg(op, "conv")
            .and_then(Value::as_int)
            .ok_or_else(|| invalid("`conv` is missing"))
    }

    /// The main conversation, for the operations that write only there.
    fn main_arg(&self, op: &Operation) -> Result<i64, HostError> {
        match self.conv_arg(op)? {
            MAIN_CONVERSATION => Ok(MAIN_CONVERSATION),
            _ => Err(invalid(&format!(
                "`{}` writes to the main conversation only",
                op.builtin
            ))),
        }
    }

    /// `tools.refuse`: answers a pending call without running it. The model is shown
    /// `Not run: <reason>`, the program a result whose outcome is `refused { reason }`.
    fn refuse(&self, frame: &FrameCtx, op: &Operation) -> Result<Value, HostError> {
        let id = self.conv_arg(op)?;
        let call = ::ratio::host::tool_calls_in(&op.args)?
            .pop()
            .ok_or_else(|| invalid("`call` is missing"))?;
        let reason = arg(op, "reason").cloned().unwrap_or_default();
        let labels = reason.scan();
        let reason = reason.as_text().unwrap_or_default().to_owned();
        let text = format!("Not run: {reason}");
        let owner = self.owner_of(frame, id);
        if !self
            .convs
            .pending_calls(id)?
            .iter()
            .any(|p| *p.id == *call.id && *p.name == *call.name)
        {
            return Err(invalid(&format!(
                "the call `{}` to `{}` is not pending on conversation {id}",
                call.id, call.name
            )));
        }
        self.convs
            .answer_call(&owner, id, &call.id, text.clone(), labels)?;
        self.note_labelled(id);
        Ok(::ratio::host::ToolResult::refused(
            &call,
            &reason,
            ::ratio::host::Labelled::new(text, labels),
        )
        .into_value())
    }

    /// `session.info`. Ratio gives a host no way to build an enum value, so `mode` is the
    /// mode's name as text and `effort` is none; every other field is as the type says.
    fn session_info(&self, frame: &FrameCtx) -> Result<Value, HostError> {
        let info = &self.info;
        let texts = |items: &[String]| {
            Value::list(items.iter().map(|t| Value::text(t)).collect())
                .map_err(|fault| invalid(&format!("`session.info`: {fault:?}")))
        };
        let mode = self.frame_mode(frame);
        Value::record(vec![
            ("id", Value::text(&info.id)),
            ("title", Value::text(&info.title)),
            ("environment", Value::text(&info.environment)),
            ("folders", texts(&info.folders)?),
            ("model", Value::text(&info.model)),
            ("effort", Value::none()),
            ("mode", Value::text(mode.name())),
            ("attended", Value::bool(self.scope.attended)),
            ("package", Value::text(&self.entry_package)),
            ("turn_index", Value::int(info.turn_index)),
            ("max_steps", Value::int(i64::from(info.max_steps))),
        ])
        .map_err(|fault| invalid(&format!("`session.info`: {fault:?}")))
    }

    /// `session.plan`: the agent's latest plan, or none. A step's `status` is its name as text
    /// (Ratio gives a host no way to build a `StepStatus`).
    fn session_plan(&self) -> Value {
        let Some(plan) = self.plan.as_ref().and_then(|p| super::lock(p).clone()) else {
            return Value::none();
        };
        let texts = |items: &[String]| {
            Value::list(items.iter().map(|t| Value::text(t)).collect()).unwrap_or_default()
        };
        let steps = plan
            .steps
            .iter()
            .filter_map(|step| {
                let mut fields = vec![
                    ("title", Value::text(&step.title)),
                    ("status", Value::text(step_status(&step.status))),
                    ("depends_on", texts(&step.depends_on)),
                    (
                        "owner",
                        step.owner.as_deref().map_or_else(Value::none, Value::text),
                    ),
                    (
                        "acceptance",
                        step.acceptance
                            .as_deref()
                            .map_or_else(Value::none, Value::text),
                    ),
                ];
                fields.sort_by(|a, b| a.0.cmp(b.0));
                Value::record(fields).ok()
            })
            .collect();
        Value::record(vec![
            ("goal", Value::text(&plan.goal)),
            ("steps", Value::list(steps).unwrap_or_default()),
            ("assumptions", texts(&plan.assumptions)),
            ("open_questions", texts(&plan.open_questions)),
        ])
        .unwrap_or_default()
    }

    /// The frame that writes to `id`: the main conversation is written by the entry, any
    /// other by the frame's owner (a block's nearest non-block ancestor).
    pub(super) fn owner_of(&self, frame: &FrameCtx, id: i64) -> String {
        if id == MAIN_CONVERSATION {
            String::new()
        } else {
            self.convs.owner(&frame.path)
        }
    }

    /// `append_turn` and `append_task` run once a turn.
    fn once_per_turn(&self, op: &Operation) -> Result<(), HostError> {
        let mut done = super::lock(&self.turn_appended);
        if *done {
            return Err(invalid(&format!("`{}` twice in one turn", op.builtin)));
        }
        *done = true;
        Ok(())
    }

    /// The window of the conversation's model (the frame's), when known.
    fn window_of(&self, frame: &FrameCtx, _op: &Operation) -> Option<u64> {
        self.frame_model(frame).and_then(|e| e.card.window)
    }
}

/// `commitments.*`.
impl RatioHost {
    fn commitments_operation(&self, frame: &FrameCtx, op: &Operation) -> Result<Value, HostError> {
        let Some(commitments) = &self.commitments else {
            return Err(HostError::unsupported(format!(
                "`{}`: this session has no commitments",
                op.builtin
            )));
        };
        // The interpreter checked the frame's keys; Imperium's own record of the frame decides.
        let Some(scope) = self.frames.scope_of(&frame.path) else {
            return Err(HostError::Denied {
                by: DeniedBy::Attenuation,
                message: format!("Imperium has no record of the frame `{}`", frame.path),
            });
        };
        let caps = &scope.commitments;
        let author = commitments.author(&frame.path);
        let store = &commitments.store;
        match &*op.builtin {
            "commitments.read" => {
                let named = keys_arg(op, "derived_keys")?;
                let outside: Option<Arc<str>> = match &named {
                    KeySet::All if caps.reads.is_empty() => Some(Arc::from("*")),
                    KeySet::All => None,
                    KeySet::Keys(_) => named.first_outside(&caps.reads),
                };
                if let Some(key) = outside {
                    return Err(HostError::Denied {
                        by: DeniedBy::Sees,
                        message: format!("this frame does not see the commitment key `{key}`"),
                    });
                }
                let entries = store.read(&keys_in_both(&named, &caps.reads));
                let entries: Result<Vec<Value>, HostError> =
                    entries.iter().map(commitment_value).collect();
                Value::list(entries?).map_err(too_large)
            }
            "commitments.propose" => {
                let key = required_text(op, "key")?;
                if !caps.writes.has(&key) {
                    return Err(HostError::Denied {
                        by: DeniedBy::Attenuation,
                        message: format!("this frame may not write the commitment key `{key}`"),
                    });
                }
                let kind = required_text(op, "kind_name")?;
                let kind = CommitmentKind::parse(&kind)
                    .ok_or_else(|| invalid(&format!("`{kind}` is no commitment kind")))?;
                commitment_value(&store.propose(
                    &author,
                    Proposal {
                        key: Arc::from(key),
                        kind,
                        statement: required_text(op, "statement")?,
                        basis: texts_arg(op, "basis")?.unwrap_or_default(),
                    },
                )?)
            }
            "commitments.cas" => {
                let status = required_text(op, "status_name")?;
                let status = CommitmentStatus::parse(&status)
                    .ok_or_else(|| invalid(&format!("`{status}` is no commitment status")))?;
                commitment_value(&store.cas(
                    &author,
                    &required_text(op, "id")?,
                    int_arg(op, "expect_epoch")?,
                    status,
                    &keys_in_both(&keys_arg(op, "writable")?, &caps.writes),
                )?)
            }
            "commitments.supersede" => commitment_value(&store.supersede(
                &author,
                &required_text(op, "id")?,
                required_text(op, "new")?,
                &keys_in_both(&keys_arg(op, "writable")?, &caps.writes),
            )?),
            other => Err(HostError::unsupported(format!(
                "`{other}` is not answered by RatioHost yet"
            ))),
        }
    }
}

fn required_text(op: &Operation, name: &str) -> Result<String, HostError> {
    text_arg(op, name).ok_or_else(|| invalid(&format!("`{name}` is missing")))
}

/// A list of texts by its name; `None` when it is absent or none.
fn texts_arg(op: &Operation, name: &str) -> Result<Option<Vec<String>>, HostError> {
    let Some(value) = arg(op, name).filter(|v| !v.is_none()) else {
        return Ok(None);
    };
    value
        .elements()
        .and_then(|items| {
            items
                .iter()
                .map(|item| item.as_text().map(str::to_owned))
                .collect()
        })
        .map(Some)
        .ok_or_else(|| invalid(&format!("`{name}` is not a list of texts")))
}

/// The commitment keys a request names: `none` is every key, which the caller meets with the
/// frame's own.
fn keys_arg(op: &Operation, name: &str) -> Result<KeySet, HostError> {
    Ok(texts_arg(op, name)?.map_or(KeySet::All, |keys| {
        KeySet::of(keys.into_iter().map(Arc::from))
    }))
}

fn keys_in_both(a: &KeySet, b: &KeySet) -> KeySet {
    match (a, b) {
        (KeySet::All, keys) | (keys, KeySet::All) => keys.clone(),
        (KeySet::Keys(a), KeySet::Keys(b)) => KeySet::of(a.intersection(b).cloned()),
    }
}

/// A commitment as the interpreter reads it. No entry is an authoritative result, so every one is
/// `untrusted`, whatever taint a request carries.
fn commitment_value(commitment: &Commitment) -> Result<Value, HostError> {
    let entry = &commitment.entry;
    let basis = entry.basis.iter().map(|b| Value::text(b)).collect();
    Value::record(vec![
        ("id", Value::text(&entry.id)),
        ("key", Value::text(&entry.key)),
        ("kind", Value::text(entry.kind.name())),
        ("statement", Value::text(&entry.statement)),
        ("basis", Value::list(basis).map_err(too_large)?),
        ("author", Value::text(&entry.author)),
        ("epoch", Value::int(commitment.epoch)),
        ("status", Value::text(commitment.status.name())),
        (
            "supersedes",
            entry
                .supersedes
                .as_deref()
                .map_or_else(Value::none, Value::text),
        ),
        ("taint", Value::text("untrusted")),
    ])
    .map_err(too_large)
}

/// `memory.*`.
impl RatioHost {
    /// What holds for the frame's next call: the session's mode now, within the frame's own
    /// limit. An unknown mode name falls to the strictest.
    fn frame_mode(&self, frame: &FrameCtx) -> Mode {
        let limit = self
            .frames
            .scope_of(&frame.path)
            .map_or(self.scope.mode, |s| s.mode);
        self.mode.as_ref().map_or(limit, |now| {
            Mode::named(now().as_str())
                .unwrap_or(Mode::Plan)
                .meet(limit)
        })
    }

    pub(super) fn memory_operation(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        match &*op.builtin {
            "memory.links" => return ready(links(op)),
            "memory.used" => return ready(texts(&super::lock(&self.memories_used))),
            "memory.search_sessions" => {
                return ready(Err(HostError::unsupported(
                    "`memory.search_sessions`: the search answers with text, not records; call it \
                     through `tools.call_tool(\"search_sessions\", arguments)`",
                )));
            }
            _ => {}
        }
        let Some(memory) = self.memory.clone() else {
            return ready(Err(HostError::unsupported(format!(
                "`{}`: this session has no memory (`memory.enabled`)",
                op.builtin
            ))));
        };
        match &*op.builtin {
            "memory.search" => self.search_memory(frame, cx, memory, op, false),
            "memory.recall" => self.search_memory(frame, cx, memory, op, true),
            "memory.read" => self.read_memory(frame, cx, memory, op),
            "memory.remember" => {
                let entry = arg(op, "entry").map(|entry| self.json_of(entry));
                let arguments = memory_arguments(&entry.unwrap_or_default());
                // What the tool refuses is the entry's own fault: a limit, a name, a secret.
                self.memory_write(frame, cx, "memory_remember", arguments, |message| {
                    HostError::Invalid { message }
                })
            }
            "memory.edit" => self.change_memory(frame, cx, &memory, op, "memory_edit"),
            "memory.forget" => self.change_memory(frame, cx, &memory, op, "memory_forget"),
            "memory.propose" => ready(self.propose_memory(op)),
            "memory.index" => ready(self.memory_index(&memory, op)),
            "memory.environment" => ready(match &memory.environment {
                Some(environment) => Ok(Value::text(&self.environment_memory(&environment.read()))),
                None => Err(not_found("this session is not in an environment")),
            }),
            other => ready(Err(HostError::unsupported(format!(
                "`{other}` is not answered by RatioHost yet"
            )))),
        }
    }

    /// A value as JSON, enum values by their names.
    pub(super) fn json_of(&self, value: &Value) -> serde_json::Value {
        let prepared = super::lock(&self.prepared).clone();
        match prepared {
            Some(prepared) => {
                serde_json::from_str(&::ratio::interp::to_json_text(&prepared, value))
                    .unwrap_or_default()
            }
            None => value.as_text().map(Into::into).unwrap_or_default(),
        }
    }

    /// An optional enum or text argument by its name.
    fn name_arg(&self, op: &Operation, name: &str) -> Option<String> {
        arg(op, name)
            .filter(|v| !v.is_none())
            .and_then(|v| self.json_of(v).as_str().map(str::to_owned))
    }

    fn scope_arg(&self, op: &Operation) -> Result<Option<MemoryScope>, HostError> {
        self.name_arg(op, "scope")
            .map(|name| {
                MemoryScope::parse(&name)
                    .ok_or_else(|| invalid(&format!("no memory scope `{name}`")))
            })
            .transpose()
    }

    /// The label of what is read from `entry`.
    fn memory_label(&self, entry: &Entry) -> Labels {
        if entry.stays_here() && self.secrecy.is_some() {
            PRIVATE_MEMORY
        } else {
            Labels::NONE
        }
    }

    /// Whether the harness is not given `entry`: the user keeps it on this computer, no label
    /// would keep the program from sending it, and the program can call a model elsewhere.
    fn held_back(&self, entry: &Entry) -> bool {
        entry.stays_here() && self.secrecy.is_none() && self.reaches_hosted()
    }

    /// Tells the user, once, that the harness was not given all of their memory.
    fn note_held_back(&self) {
        if super::lock(&self.dropped).insert("memory kept on this computer") {
            self.notice(format!(
                "{}: {}",
                self.entry_package,
                crate::hosted::KEPT_FROM_HARNESS
            ));
        }
    }

    /// The environment's `Memory.md` for `memory.environment`, which carries no label.
    fn environment_memory(&self, text: &str) -> String {
        let shown = environment::for_context(text);
        if !self.reaches_hosted() {
            return shown;
        }
        let marked = crate::hosted::withhold_sections(&shown, text);
        if crate::hosted::holds_kept(&marked) {
            self.note_held_back();
        }
        crate::hosted::strip(&marked)
    }

    /// `memory.search` and `memory.recall`, decided as `memory_search`.
    fn search_memory(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        memory: SessionMemory,
        op: &Operation,
        recall: bool,
    ) -> HostFuture<Result<Value, HostError>> {
        let (query, most) = if recall { ("text", 5) } else { ("query", 8) };
        let query = text_arg(op, query).unwrap_or_default();
        let limit = arg(op, "limit").and_then(Value::as_int).unwrap_or(most);
        let limit = usize::try_from(limit).unwrap_or(0).min(MAX_HITS);
        let scope = match self.scope_arg(op) {
            Ok(scope) => scope,
            Err(e) => return ready(Err(e)),
        };
        let kind = self.name_arg(op, "kind");
        let budget = recall.then_some(memory.settings.max_recall_tokens);
        let arguments = json!({ "query": query });
        let host = Arc::clone(self);
        self.host_tool(
            frame,
            cx,
            "memory_search",
            &arguments,
            HostToolKind::Read,
            "search memory".to_owned(),
            move || {
                let mut hits = memory_hits(&memory, &query, scope, kind.as_deref(), limit);
                let all = hits.len();
                hits.retain(|(_, entry)| !host.held_back(entry));
                let held_back = hits.len() < all;
                if held_back {
                    host.note_held_back();
                }
                if let Some(budget) = budget {
                    let mut left = u64::try_from(budget).unwrap_or(u64::MAX);
                    hits.retain(|(_, entry)| {
                        let tokens = super::estimate_tokens(&entry.body);
                        let fits = tokens <= left;
                        left = if fits { left - tokens } else { 0 };
                        fits
                    });
                    host.note_memories(hits.iter().map(|(_, entry)| entry));
                }
                let shown: Vec<String> = hits
                    .iter()
                    .map(|(_, entry)| {
                        if host.memory_label(entry).is_empty() {
                            format!("- {}: {}", entry.name, entry.description)
                        } else {
                            "- a private memory".to_owned()
                        }
                    })
                    .collect();
                let values = hits
                    .iter()
                    .map(|(score, entry)| {
                        hit_value(*score, entry, &query, host.memory_label(entry))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut shown = if shown.is_empty() {
                    "No memories match.".to_owned()
                } else {
                    shown.join("\n")
                };
                if held_back {
                    shown.push_str(&format!("\n({})", crate::hosted::KEPT_FROM_HARNESS));
                }
                Ok((Value::list(values).map_err(too_large)?, shown))
            },
        )
    }

    /// `memory.read`, decided as `memory_read`.
    fn read_memory(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        memory: SessionMemory,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let name = text_arg(op, "name").unwrap_or_default();
        let scope = match self.scope_arg(op) {
            Ok(scope) => scope,
            Err(e) => return ready(Err(e)),
        };
        let arguments = json!({ "name": name });
        let host = Arc::clone(self);
        self.host_tool(
            frame,
            cx,
            "memory_read",
            &arguments,
            HostToolKind::Read,
            "read a memory".to_owned(),
            move || {
                let entry = named_memory(&memory, &name, scope)
                    .ok_or_else(|| not_found(&format!("no memory named {name:?}")))?;
                if host.held_back(&entry) {
                    return Err(HostError::secrecy(format!(
                        "{name:?} was not read: {}",
                        crate::hosted::KEPT_FROM_HARNESS
                    )));
                }
                host.note_memories([&entry]);
                let labels = host.memory_label(&entry);
                let shown = if labels.is_empty() {
                    format!("{}: {}\n\n{}", entry.name, entry.description, entry.body)
                } else {
                    super::redacted(&host.redact_key, &entry.body)
                };
                Ok((entry_value(&entry, labels)?, shown))
            },
        )
    }

    fn note_memories<'a>(&self, entries: impl IntoIterator<Item = &'a Entry>) {
        let mut used = super::lock(&self.memories_used);
        for entry in entries {
            // A private memory's name is as private as the rest of it.
            if self.memory_label(entry).is_empty() && !used.contains(&entry.name) {
                used.push(entry.name.clone());
            }
        }
    }

    /// `memory.edit` and `memory.forget`, as the agent's own tools of those names.
    fn change_memory(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        memory: &SessionMemory,
        op: &Operation,
        tool: &str,
    ) -> HostFuture<Result<Value, HostError>> {
        let name = text_arg(op, "name").unwrap_or_default();
        let scope = match self.scope_arg(op) {
            Ok(scope) => scope,
            Err(e) => return ready(Err(e)),
        };
        if named_memory(memory, &name, scope).is_none() {
            return ready(Err(not_found(&format!("no memory named {name:?}"))));
        }
        let mut arguments = json!({ "name": name });
        if let Some(scope) = scope {
            arguments["scope"] = scope.as_str().into();
        }
        if tool == "memory_edit" {
            arguments["old_string"] = text_arg(op, "old").unwrap_or_default().into();
            arguments["new_string"] = text_arg(op, "new").unwrap_or_default().into();
        }
        self.memory_write(frame, cx, tool, arguments, |message| {
            HostError::ToolFailed {
                message: ::ratio::host::Labelled::plain(message),
                data: Value::none(),
            }
        })
    }

    /// Runs a memory tool of the agent's that writes, its own failure as `failed` makes it.
    fn memory_write(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        tool: &str,
        arguments: serde_json::Value,
        failed: fn(String) -> HostError,
    ) -> HostFuture<Result<Value, HostError>> {
        let done = self.agent_tool(frame, cx, tool, &arguments);
        Box::pin(async move {
            match done.await {
                Ok(_) => Ok(Value::unit()),
                Err(HostError::ToolFailed { message, .. }) => Err(failed(message.value)),
                Err(e) => Err(e),
            }
        })
    }

    /// `memory.propose`: the user is shown what the harness would save, and nothing is saved.
    fn propose_memory(&self, op: &Operation) -> Result<Value, HostError> {
        let entry = arg(op, "entry").map(|entry| self.json_of(entry));
        let entry = memory_arguments(&entry.unwrap_or_default());
        let field = |name: &str| entry[name].as_str().unwrap_or_default();
        let (name, description, body) = (field("name"), field("description"), field("body"));
        environment::EnvironmentMemory::check(name, description, field("type"), body)
            .map_err(|e| invalid(&e.to_string()))?;
        self.notice(format!(
            "The harness {} proposes a memory ({}, {}), which is not saved: {name}: \
             {description}\n{body}",
            self.entry_package,
            field("scope"),
            field("type"),
        ));
        Ok(Value::unit())
    }

    /// `memory.index`: the entries of a scope that are not private.
    fn memory_index(&self, memory: &SessionMemory, op: &Operation) -> Result<Value, HostError> {
        let scope = self.scope_arg(op)?.unwrap_or(MemoryScope::Global);
        let mut entries = entries_of(memory, Some(scope));
        entries.retain(|entry| !entry.private);
        // An index carries no label, whatever the user's setting.
        if self.reaches_hosted() && entries.iter().any(Entry::stays_here) {
            entries.retain(|entry| !entry.stays_here());
            self.note_held_back();
        }
        let lines = entries
            .iter()
            .map(|entry| {
                Value::record(vec![
                    ("name", Value::text(&entry.name)),
                    ("description", Value::text(&entry.description)),
                    ("kind", Value::text(&entry.kind)),
                ])
                .map_err(too_large)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Value::list(lines).map_err(too_large)
    }

    /// Whether the tool call would put a private memory into a plain result while secrecy labels
    /// are on, or read by name one the harness is not given ([`Self::held_back`]; a search leaves
    /// those out): an early refusal that names the built-ins to use instead. A wrapped call is read as
    /// the one it stands for. What it does not see (a program's own calls, a subagent's) the
    /// agent's memory tools refuse themselves (`agent/memory.rs`).
    pub(super) fn reads_private_memory(&self, tool: &str, arguments: &str) -> bool {
        let labels = self.secrecy.is_some();
        let Some(memory) = self
            .memory
            .as_ref()
            .filter(|_| labels || self.reaches_hosted())
        else {
            return false;
        };
        let call = imperium_api::ToolCall {
            id: String::new(),
            kind: "function".to_owned(),
            function: imperium_api::FunctionCall {
                name: tool.to_owned(),
                arguments: arguments.to_owned(),
            },
        };
        let call = crate::agent::effective_call(&call);
        let given: serde_json::Value =
            serde_json::from_str(&call.function.arguments).unwrap_or_default();
        let given = |name: &str| given[name].as_str().unwrap_or_default();
        match call.function.name.as_str() {
            "memory_read" if labels => private_named(memory, given("name")),
            "memory_read" => named_memory(memory, given("name"), None)
                .is_some_and(|entry| self.held_back(&entry)),
            "memory_search" if labels => memory_hits(memory, given("query"), None, None, MAX_HITS)
                .iter()
                .any(|(_, entry)| entry.private),
            _ => false,
        }
    }

    /// The labels of what a memory built-in read, for a replay of its result.
    pub(super) fn memory_labels(&self, builtin: &str, args: &[(Arc<str>, Value)]) -> Labels {
        let Some(memory) = self.memory.as_ref().filter(|_| self.secrecy.is_some()) else {
            return Labels::NONE;
        };
        let given = |name: &str| {
            args.iter()
                .find(|(n, _)| &**n == name)
                .and_then(|(_, v)| v.as_text())
                .unwrap_or_default()
        };
        let hits = |query: &str| {
            memory_hits(memory, query, None, None, MAX_HITS)
                .iter()
                .any(|(_, entry)| entry.stays_here())
        };
        let private = match builtin {
            "memory.read" => kept_named(memory, given("name")),
            "memory.search" => hits(given("query")),
            "memory.recall" => hits(given("text")),
            _ => false,
        };
        if private {
            PRIVATE_MEMORY
        } else {
            Labels::NONE
        }
    }
}

/// `session.*`.
impl RatioHost {
    pub(super) fn session_operation(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        match &*op.builtin {
            "session.id" => ready(Ok(Value::text(&self.info.id))),
            "session.turn" => ready(
                super::lock(&self.turn_input)
                    .clone()
                    .ok_or_else(|| not_found("this entry was started with a task, not a turn")),
            ),
            "session.attended" => ready(Ok(Value::bool(self.attended(frame)))),
            "session.mode" => ready(Ok(Value::text(self.frame_mode(frame).name()))),
            "session.folders" => ready(texts(&self.info.folders)),
            "session.scratch_folder" => ready(Ok(self
                .info
                .scratch
                .as_deref()
                .map_or_else(Value::none, Value::text))),
            "session.queued" => {
                let waiting: Vec<String> = self
                    .queued
                    .iter()
                    .flat_map(|inbox| inbox.list())
                    .filter(|message| !message.steer)
                    .map(|message| message.text)
                    .collect();
                ready(texts(&waiting))
            }
            "session.state" => ready(self.aid_state()),
            "session.update_state" => self.update_state(frame, cx, op),
            "session.update_plan" => {
                let plan = arg(op, "plan").map(|plan| self.json_of(plan));
                let done = self.agent_tool(frame, cx, "update_plan", &plan.unwrap_or_default());
                Box::pin(async move { done.await.map(|_| Value::unit()) })
            }
            "session.ask" => self.ask_person(frame, cx, op),
            "session.start" => self.start_session(frame, cx, op),
            "session.checkpoint" => self.checkpoint(frame, cx, op),
            "session.rewind_files" => self.rewind_files(frame, cx, op),
            "session.branch" => self.branch(frame, cx, op),
            _ => ready(self.answer(frame, op)),
        }
    }

    /// The harness aids' state as `AidState`: an entity is its name.
    fn aid_state(&self) -> Result<Value, HostError> {
        let state = super::lock(&self.aid_state).clone();
        let list = |name: &str, item: fn(&serde_json::Value) -> Option<&str>| {
            let items = state[name].as_array().cloned().unwrap_or_default();
            texts(
                &items
                    .iter()
                    .filter_map(item)
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )
        };
        Value::record(vec![
            ("entities", list("entities", |e| e["name"].as_str())?),
            ("goals", list("goals", serde_json::Value::as_str)?),
            (
                "constraints",
                list("constraints", serde_json::Value::as_str)?,
            ),
        ])
        .map_err(too_large)
    }

    /// Takes in the state an `update_state` call answered with.
    pub(super) fn note_state(&self, result: &str) {
        if let Some(state) = result
            .strip_prefix(crate::harness::STATE_RESULT_PREFIX)
            .and_then(|json| serde_json::from_str(json.trim()).ok())
        {
            *super::lock(&self.aid_state) = state;
        }
    }

    /// `session.update_state`: each list the change gives replaces the current one, which the
    /// agent's tool does by dropping what is not in it.
    fn update_state(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let change = arg(op, "change").map(|change| self.json_of(change));
        let change = change.unwrap_or_default();
        let given = |name: &str| -> Option<Vec<String>> {
            Some(
                change[name]
                    .as_array()?
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect(),
            )
        };
        let now = super::lock(&self.aid_state).clone();
        let gone = |name: &str, field: Option<&str>, kept: &[String]| -> Vec<String> {
            now[name]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| field.map_or(item, |field| &item[field]).as_str())
                .filter(|item| !kept.iter().any(|kept| kept == item))
                .map(str::to_owned)
                .collect()
        };
        let mut arguments = json!({});
        if let Some(entities) = given("entities") {
            arguments["forget"] = json!(gone("entities", Some("name"), &entities));
            // One that is there keeps its kind and note.
            let there = gone("entities", Some("name"), &[]);
            let added: Vec<_> = entities
                .iter()
                .filter(|name| !there.contains(name))
                .map(|name| json!({ "kind": "item", "name": name }))
                .collect();
            arguments["entities"] = json!(added);
        }
        if let Some(goals) = given("goals") {
            arguments["goals"] = json!(goals);
        }
        if let Some(constraints) = given("constraints") {
            arguments["drop_constraints"] = json!(gone("constraints", None, &constraints));
            arguments["constraints"] = json!(constraints);
        }
        let done = self.agent_tool(frame, cx, crate::harness::UPDATE_STATE_TOOL, &arguments);
        let host = Arc::clone(self);
        Box::pin(async move {
            host.note_state(&done.await?);
            host.aid_state()
        })
    }

    /// `session.ask`: asked by the agent as `ask_user` asks, or answered with the recommendations
    /// at once where nobody attends. An answer the program asked for as a secret is labelled while
    /// `ratio.secrets` is on, and no answer goes into the session's record.
    fn ask_person(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let given = arg(op, "questions").map(|questions| self.json_of(questions));
        let given = given.unwrap_or_default();
        let given = given.as_array().map(Vec::as_slice).unwrap_or_default();
        if given.is_empty() {
            return ready(Err(invalid("`session.ask`: ask at least one question")));
        }
        let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();
        // Each question's recommendation, and its answer's label.
        let otherwise: Vec<(String, Labels)> = given
            .iter()
            .map(|question| {
                let secret = question["secret"].as_bool() == Some(true) && self.secrecy.is_some();
                let labels = if secret { SECRET_ANSWER } else { Labels::NONE };
                (text(&question["recommended"]), labels)
            })
            .collect();
        let answered = move |answers: &[String]| {
            let values = otherwise
                .iter()
                .enumerate()
                .map(|(index, (recommended, labels))| {
                    let given = answers.get(index).map_or("", |answer| answer.trim());
                    let answer = if given.is_empty() {
                        recommended.as_str()
                    } else {
                        given
                    };
                    Value::text(answer).with_labels(*labels)
                })
                .collect();
            Value::list(values).map_err(too_large)
        };
        if !self.attended(frame) {
            return ready(answered(&[]));
        }
        let questions = given
            .iter()
            .map(|question| imperium_protocol::session::Question {
                question: text(&question["question"]),
                options: question["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(text)
                    .collect(),
                recommended: text(&question["recommended"]),
            })
            .collect();
        let asked = self.host_questions(frame, cx, questions);
        Box::pin(async move { answered(&asked.await?) })
    }

    /// `session.start`, as the agent's `start_session`.
    fn start_session(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        for name in ["environment", "package"] {
            if arg(op, name).is_some_and(|v| !v.is_none()) {
                return ready(Err(HostError::unsupported(format!(
                    "`session.start`: `{name}` is not taken yet; the new session starts as \
                     `start_session` starts one"
                ))));
            }
        }
        let brief = text_arg(op, "prompt").or_else(|| text_arg(op, "prompt_"));
        let mut arguments = json!({ "brief": brief.unwrap_or_default() });
        if let Some(model) = arg(op, "model")
            .filter(|v| !v.is_none())
            .and_then(|v| self.model_name(v))
        {
            arguments["model"] = model.into();
        }
        let done = self.agent_tool(frame, cx, "start_session", &arguments);
        Box::pin(async move {
            let text = done.await?;
            let id = text
                .strip_prefix("started session ")
                .and_then(|rest| rest.split(';').next())
                .ok_or_else(|| invalid("`session.start`: the new session's id was not given"))?;
            session_ref(id, None)
        })
    }

    /// What checkpoints, rewinds and branches this session. A headless run's harness only ever
    /// touches a throwaway copy of the files: without one it is refused.
    fn own_files(&self, builtin: &str) -> Result<Arc<dyn TurnCheckpoints>, HostError> {
        match &self.checkpoints {
            Some(checkpoints) if !self.headless || checkpoints.throwaway() => {
                Ok(Arc::clone(checkpoints))
            }
            _ if self.headless => Err(HostError::Denied {
                by: DeniedBy::Unattended,
                message: format!(
                    "`{builtin}`: this evaluation session does not work on a throwaway copy of its \
                     files"
                ),
            }),
            _ => Err(HostError::unsupported(format!(
                "`{builtin}`: this session keeps no checkpoints of its files"
            ))),
        }
    }

    /// `session.checkpoint`, decided as `session_checkpoint`.
    fn checkpoint(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let files = match self.own_files(&op.builtin) {
            Ok(files) => files,
            Err(e) => return ready(Err(e)),
        };
        let label = text_arg(op, "label").map(|label| short(&label));
        let arguments = json!({ "label": label });
        self.host_tool(
            frame,
            cx,
            "session_checkpoint",
            &arguments,
            HostToolKind::Checkpoint,
            "keep a checkpoint of the session's files".to_owned(),
            move || {
                let number = files
                    .checkpoint_now(label.as_deref())
                    .map_err(checkpoint_error)?;
                Ok((
                    Value::text(&format!("{CHECKPOINT}{number}")),
                    format!("kept checkpoint {number}"),
                ))
            },
        )
    }

    /// `session.rewind_files`, decided as `session_rewind_files`: the user is asked every time.
    fn rewind_files(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let files = match self.own_files(&op.builtin) {
            Ok(files) => files,
            Err(e) => return ready(Err(e)),
        };
        let Some(number) = text_arg(op, "cp")
            .and_then(|cp| cp.strip_prefix(CHECKPOINT).map(str::to_owned))
            .and_then(|number| number.parse::<u32>().ok())
        else {
            return ready(Err(not_found("`cp` is not a checkpoint of this session")));
        };
        self.host_tool(
            frame,
            cx,
            "session_rewind_files",
            &json!({ "checkpoint": number }),
            HostToolKind::Rewind,
            format!(
                "put the session's files back to checkpoint {number}, discarding what changed since"
            ),
            move || {
                files.rewind_now(number).map_err(checkpoint_error)?;
                Ok((
                    Value::unit(),
                    format!("put the files back to checkpoint {number}"),
                ))
            },
        )
    }

    /// `session.branch`, decided as `session_branch`.
    fn branch(
        self: &Arc<Self>,
        frame: &FrameCtx,
        cx: &EffectCtx,
        op: &Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        let files = match self.own_files(&op.builtin) {
            Ok(files) => files,
            Err(e) => return ready(Err(e)),
        };
        let at_turn = match arg(op, "at_turn").and_then(Value::as_int) {
            None => None,
            Some(turn) => match usize::try_from(turn) {
                Ok(turn) => Some(turn),
                Err(_) => return ready(Err(invalid("`at_turn` is negative"))),
            },
        };
        let title = text_arg(op, "title").map(|title| short(&title));
        let arguments = json!({ "at_turn": at_turn, "title": title });
        self.host_tool(
            frame,
            cx,
            "session_branch",
            &arguments,
            HostToolKind::Branch,
            match at_turn {
                Some(turn) => format!("branch the session at the end of turn {turn}"),
                None => "branch the session at the end of its last turn".to_owned(),
            },
            move || {
                let made = files
                    .branch(at_turn, title.as_deref())
                    .map_err(checkpoint_error)?;
                Ok((
                    session_ref(&made.id, made.title.as_deref())?,
                    format!("made the session {}", made.id),
                ))
            },
        )
    }
}

/// The entries of `scope`, or of both, the environment's first.
fn entries_of(memory: &SessionMemory, scope: Option<MemoryScope>) -> Vec<Entry> {
    let mut entries = Vec::new();
    if scope != Some(MemoryScope::Global)
        && let Some(environment) = &memory.environment
    {
        entries.extend(environment::entries(&environment.read()));
    }
    if scope != Some(MemoryScope::Environment) {
        entries.extend(memory.store.list());
    }
    entries
}

/// The entries that match `query`, best first, with their scores.
fn memory_hits(
    memory: &SessionMemory,
    query: &str,
    scope: Option<MemoryScope>,
    kind: Option<&str>,
    limit: usize,
) -> Vec<(f64, Entry)> {
    // What is superseded or expired is left out; a global entry may supersede a section.
    let today = imperium_memory::today();
    let mut entries = imperium_memory::graph::current(entries_of(memory, None), &today);
    entries.retain(|entry| scope.is_none_or(|scope| entry.scope == scope));
    if let Some(kind) = kind {
        entries.retain(|entry| entry.kind == kind);
    }
    let mut hits: Vec<(f64, Entry)> = imperium_memory::score(&entries, query)
        .into_iter()
        .zip(entries.iter().cloned())
        .filter(|(score, _)| *score > 0.0)
        .collect();
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    hits.truncate(limit);
    let chosen = hits.iter().map(|(_, entry)| entry.clone()).collect();
    let paired = imperium_memory::graph::with_contradictions(chosen, &entries);
    paired
        .into_iter()
        .map(|entry| {
            let score = hits
                .iter()
                .find(|(_, had)| had.name == entry.name && had.scope == entry.scope)
                .map_or(0.0, |(score, _)| *score);
            (score, entry)
        })
        .collect()
}

/// The memory `name`: the environment's section of that name before the global entry, or the
/// whole `Memory.md` by its file name (private when any section of it is).
fn named_memory(memory: &SessionMemory, name: &str, scope: Option<MemoryScope>) -> Option<Entry> {
    if name.eq_ignore_ascii_case(environment::FILE_NAME) && scope != Some(MemoryScope::Global) {
        let file = memory.environment.as_ref()?;
        let text = file.read();
        let sections = environment::sections(&text);
        // The file as a whole is as private, as local and as unsure as any section of it.
        let local = sections.iter().any(|s| s.share == Share::LocalOnly);
        let inferred = sections
            .iter()
            .any(|s| s.confidence == Confidence::Inferred);
        return Some(Entry {
            name: environment::FILE_NAME.to_owned(),
            description: "The environment's memory".to_owned(),
            kind: "project".to_owned(),
            scope: MemoryScope::Environment,
            created: String::new(),
            source: environment::FILE_NAME.to_owned(),
            body: environment::for_reading(&text),
            private: sections.iter().any(|s| s.private),
            share: if local {
                Share::LocalOnly
            } else {
                Share::Default
            },
            confidence: if inferred {
                Confidence::Inferred
            } else {
                Confidence::Confirmed
            },
            meta: Default::default(),
            path: std::path::PathBuf::new(),
        });
    }
    entries_of(memory, scope)
        .into_iter()
        .find(|entry| entry.name == name)
}

/// Whether any memory called `name`, in either scope, stays on this computer.
fn kept_named(memory: &SessionMemory, name: &str) -> bool {
    named_memory(memory, name, None).is_some_and(|entry| entry.stays_here())
        || entries_of(memory, None)
            .iter()
            .any(|entry| entry.name == name && entry.stays_here())
}

/// Whether any memory called `name`, in either scope, is private.
fn private_named(memory: &SessionMemory, name: &str) -> bool {
    named_memory(memory, name, None).is_some_and(|entry| entry.private)
        || entries_of(memory, None)
            .iter()
            .any(|entry| entry.name == name && entry.private)
}

/// A `NewMemory` as JSON, as the memory tools take one. Its `confidence` is not kept by them.
fn memory_arguments(entry: &serde_json::Value) -> serde_json::Value {
    json!({
        "name": entry["name"],
        "description": entry["description"],
        "type": entry["kind"],
        "scope": entry["scope"],
        "body": entry["body"],
    })
}

/// A `MemoryHit`, every field of it under `labels`.
fn hit_value(score: f64, entry: &Entry, query: &str, labels: Labels) -> Result<Value, HostError> {
    let text = |text: &str| Value::text(text).with_labels(labels);
    Value::record(vec![
        ("name", text(&entry.name)),
        ("scope", text(entry.scope.as_str())),
        ("kind", text(&entry.kind)),
        ("description", text(&entry.description)),
        ("snippet", text(&snippet(&entry.body, query))),
        ("score", Value::float(score).with_labels(labels)),
    ])
    .map_err(too_large)
}

/// A `MemoryEntry`, every field of it under `labels`. Its confidence is always given as the lower
/// one: most stored entries say nothing of theirs.
fn entry_value(entry: &Entry, labels: Labels) -> Result<Value, HostError> {
    let text = |text: &str| Value::text(text).with_labels(labels);
    let micros = chrono::NaiveDate::parse_from_str(&entry.created, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map_or(0, |at| at.and_utc().timestamp_micros());
    let created = Value::record(vec![("micros", Value::int(micros).with_labels(labels))]);
    Value::record(vec![
        ("name", text(&entry.name)),
        ("description", text(&entry.description)),
        ("kind", text(&entry.kind)),
        ("scope", text(entry.scope.as_str())),
        ("created", created.map_err(too_large)?),
        ("source", text(&entry.source)),
        ("confidence", text("inferred")),
        ("body", text(&entry.body)),
    ])
    .map_err(too_large)
}

/// The first line of `body` with a word of the query, else its start.
fn snippet(body: &str, query: &str) -> String {
    let words: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|word| word.chars().count() > 2)
        .collect();
    let line = body
        .lines()
        .find(|line| {
            let line = line.to_lowercase();
            words.iter().any(|word| line.contains(word.as_str()))
        })
        .unwrap_or(body);
    line.trim().chars().take(SNIPPET_CHARS).collect()
}

/// `memory.links`: the `[[name]]` links in an entry's body, in order, each once.
fn links(op: &Operation) -> Result<Value, HostError> {
    let body = arg(op, "entry")
        .and_then(|entry| entry.field("body"))
        .unwrap_or_default();
    let labels = body.scan();
    let mut names: Vec<&str> = Vec::new();
    let mut rest = body.as_text().unwrap_or_default();
    while let Some((_, after)) = rest.split_once("[[") {
        let Some((name, tail)) = after.split_once("]]") else {
            break;
        };
        let name = name.trim();
        if !name.is_empty() && !name.contains('\n') && !names.contains(&name) {
            names.push(name);
        }
        rest = tail;
    }
    let names = names
        .into_iter()
        .map(|n| Value::text(n).with_labels(labels));
    Value::list(names.collect()).map_err(too_large)
}

/// A `SessionRef`.
fn session_ref(id: &str, title: Option<&str>) -> Result<Value, HostError> {
    let mut fields = vec![("id", Value::text(id))];
    if let Some(title) = title {
        fields.push(("title", Value::text(title)));
    }
    Value::record(fields).map_err(too_large)
}

fn short(text: &str) -> String {
    text.trim().chars().take(MAX_LABEL_CHARS).collect()
}

fn texts(items: &[String]) -> Result<Value, HostError> {
    Value::list(items.iter().map(|t| Value::text(t)).collect()).map_err(too_large)
}

fn checkpoint_error(error: CheckpointError) -> HostError {
    match error {
        CheckpointError::Unsupported(message) => HostError::Unsupported { message },
        CheckpointError::NotFound(message) => HostError::NotFound { message },
        CheckpointError::Failed(message) => HostError::Invalid { message },
    }
}

fn too_large(fault: impl std::fmt::Debug) -> HostError {
    invalid(&format!("the result is too large to return ({fault:?})"))
}

fn not_found(message: &str) -> HostError {
    HostError::NotFound {
        message: message.to_owned(),
    }
}

fn invalid(message: &str) -> HostError {
    HostError::Invalid {
        message: message.to_owned(),
    }
}

/// A turn as the user message the main conversation gets: the user's message as it is, and
/// each payload and attachment's text framed as data under its name, which go after it.
fn turn_parts(turn: &Value) -> (String, Vec<String>) {
    let message = turn
        .field("message")
        .and_then(|m| m.as_text().map(str::to_owned))
        .unwrap_or_default();
    let mut data = Vec::new();
    let mut frame = |label: String, text: Option<Value>| {
        if let Some(text) = text.as_ref().and_then(Value::as_text) {
            data.push(frame_data(&label, text));
        }
    };
    for payload in turn
        .field("payloads")
        .and_then(|p| p.elements())
        .unwrap_or_default()
    {
        let source = payload
            .field("source")
            .and_then(|s| s.as_text().map(str::to_owned))
            .unwrap_or_default();
        frame(source, payload.field("text"));
    }
    for attachment in turn
        .field("attachments")
        .and_then(|a| a.elements())
        .unwrap_or_default()
    {
        let name = attachment
            .field("name")
            .and_then(|s| s.as_text().map(str::to_owned))
            .unwrap_or_default();
        frame(name, attachment.field("text"));
    }
    (message, data)
}

/// A model's name from a `ModelRef` value: its text, or the `id` of a `Named` reference.
/// `model.resolve`'s answer: what the session knows of the model, without loading it. Ratio gives
/// a host no way to build an enum value, so `location` is its name as text, and `tier` and
/// `structured` are none, as is whether it reads images; `local` says whether it runs on this
/// machine.
fn model_card(entry: &ModelEntry) -> Result<Value, HostError> {
    let window = (entry.card.window)
        .and_then(|w| i64::try_from(w).ok())
        .map_or_else(Value::none, Value::int);
    let local = entry.model.local;
    Value::record(vec![
        ("id", Value::text(&entry.model_id)),
        ("spec", Value::text(&entry.spec)),
        (
            "location",
            Value::text(if local { "local" } else { "cloud" }),
        ),
        ("tier", Value::none()),
        (
            "tags",
            Value::list(Vec::new())
                .map_err(|fault| invalid(&format!("`model.resolve`: {fault:?}")))?,
        ),
        (
            "reasoning",
            Value::bool(entry.calls.runtime.reasons(&entry.model)),
        ),
        ("images", Value::none()),
        ("window", window),
        ("local", Value::bool(local)),
        ("structured", Value::none()),
        ("logprobs", Value::bool(entry.card.logprobs)),
    ])
    .map_err(|fault| invalid(&format!("`model.resolve`: {fault:?}")))
}

pub(super) fn model_name_of(json: &serde_json::Value) -> Option<String> {
    match json {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(map) => map
            .get("id")
            .and_then(|v| v.as_str().map(str::to_owned))
            .or_else(|| map.values().find_map(model_name_of)),
        _ => None,
    }
}

/// Shared with the host's other methods.
pub(super) type Settings = Arc<BTreeMap<String, BTreeMap<String, String>>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snippet_is_the_line_that_matches() {
        let body = "First line.\nThe door code is 1.\nLast.";
        assert_eq!(snippet(body, "the DOOR"), "The door code is 1.");
        assert_eq!(snippet(&"x".repeat(900), "nothing").len(), SNIPPET_CHARS);
    }
}
