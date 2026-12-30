//! One turn of a harness: the host built from the agent, the entry run on it, and what it spent.

use super::*;
use crate::ratio::replay::Taped;
use crate::ratio::resume::{self, Claimed, ResumeFile};
use crate::ratio::turn::run_taped;

/// What a card says its backend enforces of a schema and returns, from its client's support (an
/// `cursus:` row, which has no schema route, enforces none, and returns no log probabilities until
/// its server reports that it does).
fn card_support(support: imperium_models::SeamSupport, cursus: bool) -> (Structured, bool) {
    let structured = match support.schema {
        Some(_) if cursus => Structured::None,
        Some(imperium_models::Enforced::Native) => Structured::JsonSchema,
        Some(imperium_models::Enforced::Grammar) => Structured::Grammar,
        None => Structured::None,
    };
    (structured, support.logprobs && !cursus)
}

/// The card of an alias that resolved to a model of its own: the run's card with that model's
/// prices (micro-units of money per million tokens), reply limit (a local model's), window (a
/// local model's is the one its launch settings plan) and what its own backend enforces.
pub(super) fn alias_card(
    model: &crate::ResolvedModel,
    runtime: &crate::runtime::ModelRuntime,
) -> Card {
    let micros = |usd: f64| (usd * 1_000_000.0).round().max(0.0) as u64;
    let (structured, logprobs) = card_support(
        runtime.seam_support(model),
        model
            .spec
            .starts_with(imperium_policy::old_runtime::NEW_PREFIX),
    );
    Card {
        max_output: runtime.reply_cap(model),
        window: if model.local {
            Some(runtime.window(model, None))
        } else {
            model.context_window
        },
        structured,
        logprobs,
        thinking_cap: model.local,
        // No host side of `model.generate_watched`: Ratio refuses it as unsupported.
        reasoning_stream: false,
        prices: model.pricing.as_ref().map(|p| ::ratio::frame::Prices {
            input: micros(p.input_usd_per_mtok),
            output: micros(p.output_usd_per_mtok),
        }),
        local: model.local,
    }
}

/// The turn's usage, as the stream charged it.
#[derive(Default)]
pub(super) struct Spent {
    total: Mutex<RatioUsage>,
    /// How many model calls were charged.
    calls: std::sync::atomic::AtomicU64,
}

impl Spent {
    /// What the model calls charged so far.
    pub(super) fn amounts(&self) -> Amounts {
        let total = *self.total.lock().unwrap_or_else(PoisonError::into_inner);
        Amounts {
            tokens: total.input_tokens.saturating_add(total.output_tokens),
            cost: total.cost,
            model_calls: self.calls.load(std::sync::atomic::Ordering::Relaxed),
            ..Amounts::default()
        }
    }
}

impl UsageSink for Spent {
    fn charge(&self, _spec: &str, usage: &RatioUsage) {
        let mut total = self.total.lock().unwrap_or_else(PoisonError::into_inner);
        total.input_tokens += usage.input_tokens;
        total.output_tokens += usage.output_tokens;
        total.cost += usage.cost;
    }

    fn charge_model_call(
        &self,
        spec: &str,
        _model_id: &str,
        usage: &RatioUsage,
        _duration: std::time::Duration,
    ) {
        self.charge(spec, usage);
        // The call's `ModelCallCompleted` is the runtime's, told as the call ends.
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The models a harness turn may name and the names that resolve to them: the run's own model
/// as `root`, the aliases, and each alias that names a model id of its own.
fn turn_models(harness: &Harness, side: &AgentSide) -> (Vec<ModelEntry>, BTreeMap<String, String>) {
    // What the card says the backend enforces and returns is what the client does (an `cursus:`
    // row, which has no schema route, enforces none).
    let (structured, logprobs) = card_support(
        side.model_runtime.seam_support(&side.model),
        side.spec
            .starts_with(imperium_policy::old_runtime::NEW_PREFIX),
    );
    let card = Card {
        local: side.local,
        // A local model's window is the one its launch settings plan.
        window: if side.local {
            Some(side.model_runtime.window(&side.model, None))
        } else {
            harness.card.window
        },
        // A local reply's limit is its reservation: Ratio then asks for that much, not for the
        // whole window, and calls made side by side fit the pool together.
        max_output: side
            .model_runtime
            .reply_cap(&side.model)
            .or(harness.card.max_output),
        thinking_cap: side.local,
        structured,
        logprobs,
        ..harness.card
    };
    // A local model's calls are made under the turn's holders, one set per model.
    let holders = std::cell::RefCell::new(BTreeMap::new());
    let entry = |name: &str, model: &crate::ResolvedModel, card: Card| {
        let same_id = model.model == side.model.model;
        let own = same_id && model.spec == side.model.spec;
        let turn = holders
            .borrow_mut()
            .entry(model.model.clone())
            .or_insert_with(|| side.model_runtime.turn(model, &side.holder, same_id))
            .clone();
        ModelEntry::new(name, model.clone(), Arc::clone(&side.model_runtime), card)
            .calling_as(
                &side.agent,
                &side.holder,
                side.priority,
                Arc::clone(&side.emit),
            )
            .with_holders(turn)
            .with_vision(side.vision.contains(&model.spec))
            .until(Arc::clone(&side.turn_over))
            // Another model id pinned to the run's endpoint has the run's own spec, so what it
            // was sent would be taken for the run's model.
            .noting_effort(
                (model.spec != side.model.spec || same_id).then(|| Arc::clone(&side.effort_notes)),
            )
            .agents_own(own)
    };
    let mut models = vec![entry(ROOT_MODEL, &side.model, card)];
    let mut aliases = BTreeMap::new();
    aliases.insert("default".to_owned(), ROOT_MODEL.to_owned());
    for (name, other) in &harness.aliases {
        match other {
            None => {
                aliases.insert(name.clone(), ROOT_MODEL.to_owned());
            }
            Some(id) => {
                if !models.iter().any(|m| m.name == *id) {
                    models.push(match side.alias_models.get(id) {
                        // A model of the session's table: its own endpoint, prices and window.
                        Some(model) => entry(id, model, alias_card(model, &side.model_runtime)),
                        // Pinned to the run's own endpoint (a headless run's alias), with
                        // another model id. Its card is its own: the run's prices and window
                        // are the run's model's, which this one is not.
                        None => {
                            let pinned = crate::ResolvedModel {
                                model: id.clone(),
                                ..side.model.clone()
                            };
                            entry(
                                id,
                                &pinned,
                                Card {
                                    max_output: side.model_runtime.reply_cap(&pinned),
                                    window: None,
                                    prices: None,
                                    ..card
                                },
                            )
                        }
                    });
                }
                aliases.insert(name.clone(), id.clone());
            }
        }
    }
    (models, aliases)
}

/// The harness's store, opened on the first turn that needs it, and what opening said.
fn open_store(
    harness: &Harness,
    side: &AgentSide,
) -> (Option<Arc<::ratio::SessionStore>>, Vec<String>) {
    let mut opened = Vec::new();
    let store = {
        let mut slot = harness.store.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            match AgentStore::open(&harness.keys, Arc::clone(&harness.journal), &side.agent) {
                Ok((store, notice)) => {
                    opened.extend(notice);
                    *slot = Some(store);
                }
                Err(message) => opened.push(format!("the harness has no store: {message}")),
            }
        }
        slot.as_ref().map(AgentStore::store)
    };
    (store, opened)
}

/// The turn as `outcome` ended it, with the harness's records committed, `opened`'s notices
/// first, the watch told, and the carved budget settled with what the turn spent.
fn finish_turn(
    harness: &Harness,
    host: &RatioHost,
    outcome: Result<crate::ratio::TurnOutcome, String>,
    mut opened: Vec<String>,
    spent: &Spent,
    carved: Option<carve::CarveHold>,
    setup: Option<TurnSetup>,
) -> HarnessRun {
    let appended = *crate::ratio::lock(&host.turn_appended);
    let mut turn = match outcome {
        Ok(outcome) => HarnessTurn {
            labels: match &outcome.reply {
                Ok(reply) => reply.labels | host.main_labels(),
                Err(_) => host.main_labels(),
            },
            reply: outcome.reply,
            notices: outcome.notices,
            record: host.run_record(),
            // A picture of a page is not kept with the session.
            tape: outcome
                .tape
                .map(|tape| crate::ratio::journal::without_images(&tape).into_owned()),
            tape_report: outcome.tape_report,
            setup,
        },
        Err(message) => HarnessTurn {
            labels: host.main_labels(),
            reply: Err(("Invalid".to_owned(), message)),
            notices: host.take_notices(),
            record: host.run_record(),
            tape: None,
            tape_report: None,
            setup: None,
        },
    };
    // After every turn, completed or not: the store's records as one batch.
    if let Some(store) = harness
        .store
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        && let Err(message) = store.commit()
    {
        turn.notices
            .push(format!("the harness's state was not journalled: {message}"));
    }
    opened.append(&mut turn.notices);
    turn.notices = opened;
    if let Some(watch) = &harness.watch {
        watch.turn(&turn);
    }
    if let Some(carved) = carved {
        carved.complete(spent.amounts());
    }
    let spent = *spent.total.lock().unwrap_or_else(PoisonError::into_inner);
    HarnessRun {
        turn,
        usage: Usage {
            prompt_tokens: spent.input_tokens,
            completion_tokens: spent.output_tokens,
            cached_tokens: 0,
            cache_write_tokens: 0,
            charged: None,
            cost_unknown: false,
        },
        appended,
        context_blocked: host.context_blocked(),
        model_calls: host.model_calls(),
    }
}

/// How the harness records or replays its tape this turn, if it does.
fn tape_mode(harness: &Harness) -> Option<TapeMode> {
    harness.tape.as_ref().map(|tape| match tape {
        HarnessTape::Record => TapeMode::Record {
            key: harness.keys.tape(),
        },
        HarnessTape::RecordFull => TapeMode::RecordFull {
            key: harness.keys.tape(),
        },
        HarnessTape::Replay(text) => TapeMode::Replay {
            tape: text.clone(),
            key: harness.keys.tape(),
        },
        HarnessTape::Lenient(text) => TapeMode::Lenient {
            tape: text.clone(),
            key: harness.keys.tape(),
        },
    })
}

/// Whether a package of `source` may replace the main system prompt: only the ones Imperium
/// ships and the user's own.
fn may_replace(source: &str) -> bool {
    matches!(source, "std" | "user (shipped)" | "user")
}

/// What the turn is run with, for a replay of its recording with no session; `None` when it is
/// not recorded, and for a subagent, whose scope is also its parent's.
fn setup_of(
    harness: &Harness,
    side: &AgentSide,
    models: &[ModelEntry],
    aliases: &BTreeMap<String, String>,
    text: &str,
    index: i64,
) -> Option<TurnSetup> {
    let recorded = matches!(
        harness.tape,
        Some(HarnessTape::Record | HarnessTape::RecordFull)
    );
    (recorded && side.parent.is_none()).then(|| TurnSetup {
        message: text.to_owned(),
        index,
        may_replace: may_replace(&harness.source),
        mode: (side.mode)().as_str().to_owned(),
        tools: scope::tool_names(side).map(|names| names.into_iter().map(str::to_owned).collect()),
        changes: side.changes.is_some(),
        attended: side.attended,
        cost_cap: harness.cost_cap,
        token_cap: harness.token_cap,
        models: super::super::SetupModel::all(models, aliases),
        steps: harness.limits.steps,
        heap: harness.limits.heap,
        call_depth: harness.limits.call_depth,
    })
}

/// What is said when a turn's resume tape could not be written.
const NOT_KEPT: &str =
    "This turn's tape could not be kept, so it could not have been resumed after a restart.";

/// What a turn holds on disk until it ends.
enum Kept {
    Nothing,
    Writing(Arc<ResumeFile>),
    Claimed(Box<Claimed>),
}

/// The tape of a resumable turn: the claimed one it goes on with, or a new durable one. `None`
/// for the tape leaves the turn as it is without `ratio.resume`.
type Resumable = (Option<Result<Taped, String>>, Kept);

/// # Errors
///
/// Why a claimed turn cannot be resumed.
fn resume_taped(
    harness: &Harness,
    side: &AgentSide,
    host: &Arc<RatioHost>,
    text: &str,
    index: i64,
) -> Result<Resumable, String> {
    let key = harness.keys.tape();
    let package = (
        harness.program.hash.as_str(),
        harness.program.closure_hash.as_str(),
    );
    let history = || resume::history_digest(side.history.iter().map(|m| m.text.as_str()));
    if let Some(claimed) = &side.resume {
        let taped = claimed
            .header
            .check(package, &history())
            .map_err(str::to_owned)
            .and_then(|()| Taped::resume(host, claimed, key))
            .map_err(|why| {
                format!("the turn was interrupted by a restart and was not resumed: {why}")
            });
        return Ok((Some(taped), Kept::Claimed(Box::new(claimed.clone()))));
    }
    let path = harness
        .watch
        .as_ref()
        .and_then(|watch| watch.resume_tape())
        .filter(|_| side.resumable && side.parent.is_none() && side.task.is_none());
    let Some(path) = path else {
        return Ok((None, Kept::Nothing));
    };
    // Such a tape could never be continued, so none is written.
    if side.secrecy.is_some() {
        host.notice(NOT_KEPT.to_owned());
        return Ok((None, Kept::Nothing));
    }
    let header = resume::Header::new(package, text, index, history());
    // A tape that cannot be written only costs the resume.
    match ResumeFile::create(&path, key, &header) {
        Ok(file) => {
            let taped = Taped::durable(host, key, file.clone());
            Ok((Some(taped), Kept::Writing(file)))
        }
        Err(error) => {
            tracing::warn!(%error, "a turn's resume tape could not be started");
            host.notice(NOT_KEPT.to_owned());
            Ok((None, Kept::Nothing))
        }
    }
}

/// Runs one turn of `harness` for the message `text` (or, for a subagent with a task, its
/// `@task` entry).
pub(crate) async fn run(harness: &Harness, side: AgentSide, text: &str, index: i64) -> HarnessRun {
    let spent = Arc::new(Spent {
        total: Mutex::default(),
        calls: std::sync::atomic::AtomicU64::new(0),
    });
    // A subagent started from a harness frame runs on what that frame has left.
    let carved = side
        .carve
        .as_ref()
        .map(|turn| turn.carve.begin(turn.frame.as_ref()))
        .transpose();
    let scope = carved.and_then(|carved| match scope::scope(harness, &side) {
        Ok(mut scope) => {
            if let Some(carved) = &carved {
                scope.budget = scope.budget.meet(&carved.caps);
            }
            Ok((scope, carved))
        }
        Err(message) => {
            // Nothing ran: the hold is given back uncharged.
            if let Some(carved) = carved {
                carved.complete(Amounts::default());
            }
            Err(message)
        }
    });
    let (scope, carved) = match scope {
        Ok(scope) => scope,
        Err(message) => {
            let turn = HarnessTurn {
                reply: Err(("Denied".to_owned(), message)),
                notices: Vec::new(),
                record: RunRecord::default(),
                tape: None,
                tape_report: None,
                setup: None,
                labels: ::ratio::Labels::NONE,
            };
            return HarnessRun {
                turn,
                usage: Usage::default(),
                appended: false,
                context_blocked: false,
                model_calls: 0,
            };
        }
    };
    let mut config = HostConfig::new(side.runtime.clone(), scope);
    let (models, aliases) = turn_models(harness, &side);
    let setup = setup_of(harness, &side, &models, &aliases, text, index);
    config.models = models;
    config.aliases = aliases;
    config.gate = side.gate.clone();
    config.usage = Some(spent.clone() as Arc<dyn UsageSink>);
    config.headless = harness.headless;
    config.harness_settings = harness.settings.clone();
    config.changes = side.changes.clone();
    config.system_default.clone_from(&side.system);
    config.system_default_spans.clone_from(&side.system_spans);
    config.history.clone_from(&side.history);
    config.history_spans.clone_from(&side.history_spans);
    config.context_accounting = Some(side.context_accounting.clone());
    config.entry_package = harness.program.name.clone();
    config.entry_may_replace = may_replace(&harness.source);
    config.text = side.text.clone();
    config.observer = side.observer.clone();
    config.dispatcher = side.dispatcher.clone();
    config.redact_key = Some(harness.keys.redact());
    config.tool_specs = side.tools.clone();
    config.info = side.info.clone();
    config.mode = Some(Arc::clone(&side.mode));
    config.plan = side.plan.clone();
    config.preamble = side.preamble.clone();
    config.safe_points = side.safe_points.clone();
    // A harness runs only where `ratio.enabled` let the engine take it up.
    config.compact_hook = side
        .early_compaction
        .then(|| crate::ratio::PinnedHooks::new(&harness.program, true));
    config.effort = Some(Arc::clone(&side.effort));
    config.watch.clone_from(&harness.watch);
    config.recorded_subagents = side.recorded_subagents;
    config.memory = side.memory.clone();
    config.scopes = side.scopes.clone();
    config.secrecy = side.secrecy.clone();
    config.checkpoints = side.checkpoints.clone();
    config.aid_state.clone_from(&side.aid_state);
    config.queued = side.queued.clone();
    config.session = Some(Arc::clone(&side.session));
    config.classes = side.classes.clone();
    config.throwaway_commands = side.throwaway_commands;
    config.workflow = side.workflow.clone();
    config.hooked = side.hooked;
    config.evaluation = side.evaluation.clone();
    let host = RatioHost::new(config);
    let authoring = side.authored.as_ref().and_then(|shared| {
        let store = shared.authored.as_ref()?;
        Some(crate::ratio::declared::Authoring {
            store,
            model_ok: super::called::provider_tools_off(&side.model, &store.config.provider_tools),
        })
    });
    let (declared, left_out) = crate::ratio::declared::declare(
        &harness.program,
        &harness.settings,
        authoring,
        index,
        side.resume.is_some(),
    );
    for notice in left_out {
        host.notice(notice);
    }
    let program = match declared {
        Some((program, declaration)) => {
            host.frames.declare(declaration);
            std::borrow::Cow::Owned(program)
        }
        None => std::borrow::Cow::Borrowed(&harness.program),
    };
    let input = match side.task.clone() {
        Some(task) => EntryInput::Task(task),
        None => EntryInput::Turn(TurnInput {
            message: text.to_owned(),
            index,
            resumed: false,
        }),
    };
    let (store, opened) = open_store(harness, &side);
    let journal = side.workflow.as_ref().and_then(|run| {
        let journal = run.journal()?;
        (side.agent == imperium_protocol::session::ROOT_AGENT).then(|| TapeMode::Journal {
            key: harness.keys.tape(),
            journal,
            guard: Arc::clone(run),
        })
    });
    let tape = journal.or_else(|| tape_mode(harness));
    // A journalled workflow run replays its own journal, not a kept tape.
    let (taped, kept) = if matches!(tape, Some(TapeMode::Journal { .. })) {
        (None, Kept::Nothing)
    } else {
        match resume_taped(harness, &side, &host, text, index) {
            Ok(made) => made,
            Err(why) => (Some(Err(why)), Kept::Nothing),
        }
    };
    // Dropped with the turn (its task aborted, its session gone): the evaluation is cancelled,
    // as an explicit cancellation of the token would.
    let mut cancel_on_drop = cancel::CancelOnDrop(Some(side.cancel.clone()));
    let outcome = match taped {
        Some(Ok(taped)) => {
            run_taped(
                &host,
                &program,
                &input,
                harness.limits,
                side.cancel.clone(),
                store,
                Some(taped),
            )
            .await
        }
        Some(Err(why)) => Err(why),
        None => {
            crate::ratio::run_entry(
                &host,
                &program,
                &input,
                harness.limits,
                side.cancel.clone(),
                TurnExtras { store, tape },
            )
            .await
        }
    };
    cancel_on_drop.disarm();
    let mut opened = opened;
    match kept {
        Kept::Writing(file) if !file.finish() => opened.push(NOT_KEPT.to_owned()),
        Kept::Claimed(claimed) => claimed.done(),
        _ => {}
    }
    finish_turn(harness, &host, outcome, opened, &spent, carved, setup)
}

#[cfg(test)]
mod card_support_tests {
    use super::*;

    fn support() -> imperium_models::SeamSupport {
        imperium_models::SeamSupport {
            schema: Some(imperium_models::Enforced::Native),
            logprobs: true,
            ..imperium_models::SeamSupport::default()
        }
    }

    // Once a Cursus server reports the capability, the expected value follows that report
    // instead of the `cursus:` prefix.
    #[test]
    fn a_cursus_row_returns_no_logprobs_whatever_the_client_says() {
        assert_eq!(card_support(support(), true), (Structured::None, false));
    }

    #[test]
    fn a_row_that_is_not_cursus_keeps_the_clients_support() {
        assert_eq!(
            card_support(support(), false),
            (Structured::JsonSchema, true)
        );
    }
}
