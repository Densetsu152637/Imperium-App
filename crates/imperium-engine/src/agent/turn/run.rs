//! The native turn loop: model calls and tool calls until the model answers without tools.
//!
//! A turn is a sequence of steps. Each step passes the safe point, makes one model call
//! ([`super::model_call`]), records its answer, and either ends the turn or runs the answer's
//! tool calls ([`super::tool_round`]). What the steps share lives in a [`TurnRun`].

use std::ops::ControlFlow;

use imperium_models::Completion;

use super::*;
use crate::breakdown::{INLINED_CLOSE, INLINED_OPEN};

/// What the user is told when their bare No ended the turn.
pub(crate) const DECLINED_NOTICE: &str = "You declined a call, so the turn stopped. Say what to \
     do instead; a No with a comment lets the agent go on.";

/// What a turn carries from one model call to the next.
pub(super) struct TurnRun {
    /// This agent's place at a local model, held between calls; dropped when the turn ends.
    pub(super) attached: Option<LocalPresence>,
    /// Names this agent to a local model, which gives it back the slot it used last and keeps
    /// the model loaded between its calls.
    pub(super) holder: String,
    /// The tools offered to the model, and their texts for the token accounting.
    pub(super) tools: Vec<ToolSpec>,
    pub(super) tool_texts: Vec<(Category, String)>,
    /// What the turn's calls used so far.
    pub(super) total: Usage,
    /// The latest reply text the model gave.
    pub(super) reply: String,
    /// The last model request was interrupted after streaming assistant text.
    pub(super) interrupted_model: bool,
    /// Whether an empty answer was asked for again already: it is done once per turn.
    pub(super) asked_again: bool,
    pub(super) guard: crate::loop_guard::LoopGuard,
}

/// How a turn's required context reaches its conversation (RATIO-CTX-GATE).
#[derive(Clone, Copy, Debug)]
pub(super) enum Serving<'a> {
    /// The model loads it with `context_load`. What this agent loaded in an earlier turn is
    /// still in its conversation: the native loop keeps tool results, and a compaction keeps
    /// loaded context.
    OnRequest,
    /// Placed in the turn's message (a Ratio turn). A harness's main conversation is seeded
    /// each turn from the user messages and replies only (`history`, their texts), so an earlier
    /// `context_load` result is not in it; and a harness frame may be unable to call
    /// `context_load` at all (Apparitor's `Tools:` line, a frame narrower than the session), so
    /// asking for it would leave the gate closed for good.
    Inline { history: &'a [String] },
}

/// After how many reloads in a row that a compaction undid the turn ends: the gate would hold
/// every write for good.
const MAX_RULES_LOST: u32 = 2;

/// The message part that carries required references served inline, in a tag of its own: after a
/// restart the tag is all that tells it from the user's words. A block cannot close it
/// ([`loaded_block`] breaks such tags in a file's text).
fn inline_text(blocks: &[String]) -> String {
    format!(
        "{INLINED_OPEN}\nThe required references above are loaded here (or earlier in this conversation); do not \
         call context_load for them.\n{}{INLINED_CLOSE}",
        blocks.concat()
    )
}

/// What a model call's answer led to, once recorded.
struct Recorded {
    /// The answer's tool calls, whatever the agent does with them.
    calls: Vec<ToolCall>,
    /// The answer's text, for the loop guard.
    text: String,
}

impl Agent {
    /// Runs one turn: model calls and tool calls until the model answers without tools.
    /// `context` (recalled memories) is given to the model before the message but not shown
    /// as part of it.
    ///
    /// The turn's futures nest: a tool call runs harnesses and subagents, which run turns and
    /// tool calls of their own. In a debug build a frame holds temporaries the size of the future
    /// it awaits, so one large future overflows a 2 MiB thread stack. The wide joints of this
    /// chain are therefore boxed (`Box::pin`); keep a new branch of it boxed too.
    pub(crate) async fn run_turn(&mut self, text: String, context: Option<String>) -> TurnOutcome {
        self.run_turn_with(text, Vec::new(), context).await
    }

    /// [`run_turn`](Self::run_turn) for a message with files attached: they are read now and
    /// go before the message's text (images as image parts for a vision model).
    pub(crate) async fn run_turn_with(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        context: Option<String>,
    ) -> TurnOutcome {
        // An approved plan covers one root turn: a new one starts held, and the guard holds it
        // again however this one ends (finished, failed, stopped or dropped).
        let _plan_hold = (self.id == ROOT_AGENT).then(|| {
            crate::plan_review::PlanHold::new(self.workspace.permissions().plan_gate().clone())
        });
        // A skill's tool limits last until the end of the turn that invoked it (a question's
        // fork runs no turn of its agent's own).
        let _skill_turn = self
            .fork
            .is_none()
            .then(|| crate::skill_invocation::SkillTurn::begin(&self.shared, &self.id));
        self.note_refusals_removed();
        self.workspace.permissions().refresh_repository_allows();
        // A budget stop belongs to the turn it ended.
        self.budget_stopped = false;
        // So does the user's No.
        self.declined_turn.store(false, Ordering::SeqCst);
        self.turn_cost = TurnCost::default();
        let (text, attachments, context) =
            match self.choose_driver(text, attachments, context).await {
                ControlFlow::Break(outcome) => return outcome,
                ControlFlow::Continue(kept) => kept,
            };
        // The native loop runs the turn: the root's rounds are kept from here on.
        if self.id == ROOT_AGENT && self.fork.is_none() {
            self.shared.begin_running_turn();
        }
        self.start_native_turn(text, attachments, context).await;
        Box::pin(self.run_steps()).await
    }

    /// Goes on with a turn a stop halted before the daemon restarted: its message and finished
    /// work are in the conversation, so the request is sent again as it stands.
    pub(crate) async fn continue_turn(&mut self) -> TurnOutcome {
        let _skill_turn = crate::skill_invocation::SkillTurn::begin(&self.shared, &self.id);
        self.note_refusals_removed();
        self.workspace.permissions().refresh_repository_allows();
        self.budget_stopped = false;
        self.declined_turn.store(false, Ordering::SeqCst);
        self.turn_cost = TurnCost::default();
        // A turn that goes on runs the native loop, which has no hooks.
        self.turn_spawns = TurnSpawns::default();
        self.labelled |= self.shared.labels_of(&self.id);
        self.label_from_context();
        if self.labelled != 0 && !self.model.local {
            return self.fail_turn(
                format!(
                    "this conversation holds labelled (secret) data an earlier turn read, so it \
                     is never sent to the hosted model {}; use a local model for this session",
                    self.model.spec
                ),
                Usage::default(),
            );
        }
        self.refresh_loader_text();
        // It goes on as a turn of the native loop: its rounds are kept again.
        self.shared.begin_running_turn();
        Box::pin(self.run_steps()).await
    }

    /// The turn's model calls and their tool calls, to its end.
    async fn run_steps(&mut self) -> TurnOutcome {
        let mut run = self.begin_run();
        // 0 is no cap: the turn runs until the model ends it, a budget stops it, or the loop
        // guard does.
        let max_steps = self.step_cap();
        let last_step = if max_steps == 0 { u32::MAX } else { max_steps };
        for step in 1..=last_step {
            if let ControlFlow::Break(outcome) = Box::pin(self.run_step(&mut run, step)).await {
                return outcome;
            }
        }
        self.fail_unfinished(
            format!("stopped after {max_steps} model calls (agents.max_steps)"),
            run.total,
        )
    }

    /// [`fail_turn`](Self::fail_turn) for a turn that stopped before its task was done with its
    /// conversation intact (a step cap, the loop guard): the outcome says it is unfinished, so
    /// the agent is continued rather than replaced.
    pub(super) fn fail_unfinished(&self, message: String, usage: Usage) -> TurnOutcome {
        TurnOutcome {
            unfinished: true,
            ..self.fail_turn(message, usage)
        }
    }

    /// Ends the turn as failed: says so, and returns the outcome with `usage`.
    pub(super) fn fail_turn(&self, message: String, usage: Usage) -> TurnOutcome {
        self.fail_stopped(message, usage, None)
    }

    /// [`Agent::fail_turn`] for a turn that `stopped` says a stop cancelled.
    pub(super) fn fail_stopped(
        &self,
        message: String,
        usage: Usage,
        stopped: Option<imperium_protocol::session::StopCause>,
    ) -> TurnOutcome {
        self.emit(SessionEvent::TurnFailed {
            message: message.clone(),
            stopped,
            reason: None,
        });
        self.outcome(message, false, usage)
    }

    /// The turn driver seam: a session with a Ratio harness runs its root agent's turns as the
    /// harness's `@turn` entry, and a subagent started with a harness of its own (RatioHost
    /// stage 6) runs that instead; every other agent, and every other session, runs the native
    /// loop. A conversation holding labelled data refuses a hosted model before anything runs.
    /// Breaks with the turn's outcome when a driver or the refusal ran it; else gives the
    /// message back.
    async fn choose_driver(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        context: Option<String>,
    ) -> ControlFlow<TurnOutcome, (String, Vec<Attachment>, Option<String>)> {
        // The profile's tool gate is asked anew each turn.
        crate::session::lock(&self.profile_hidden).clear();
        // A message queued from a labelled conversation labels this agent.
        self.labelled |= self.shared.labels_of(&self.id);
        self.label_from_context();
        if self.labelled != 0 && !self.model.local {
            return ControlFlow::Break(self.refuse_labelled(text, attachments));
        }
        if let Some(message) = self.core_does_not_fit() {
            return ControlFlow::Break(self.refuse_turn(text, attachments, message));
        }
        // The harness is read once, at the turn's start: a switch takes effect at the next one.
        let ratio_harness = self
            .shared
            .ratio_harness
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        // Only the root delegates; its turn's harness is whose spawn hook is asked.
        self.turn_spawns =
            TurnSpawns::of(ratio_harness.as_deref().filter(|_| self.id == ROOT_AGENT));
        if self.can_delegate
            && self.id == ROOT_AGENT
            && let Some(harness) = ratio_harness
        {
            return ControlFlow::Break(
                Box::pin(self.run_ratio_turn(&harness, None, text, attachments, context)).await,
            );
        }
        if let Some(sub) = self.ratio.clone() {
            return ControlFlow::Break(
                Box::pin(self.run_ratio_turn(&sub.harness, Some(&sub), text, attachments, context))
                    .await,
            );
        }
        ControlFlow::Continue((text, attachments, context))
    }

    /// Opens a native turn: the message, with what goes before it (the harness's aids, the
    /// load manifest, recalled memories, attached files), joins the conversation.
    async fn start_native_turn(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        context: Option<String>,
    ) {
        let text = if self.can_delegate {
            let window = self.window().await;
            self.guard_input(text, window)
        } else {
            text
        };
        // A program left behind by a cancelled turn ends before this turn looks at anything.
        self.end_program();
        let shown = self.shown.take().unwrap_or_else(|| text.clone());
        self.note_user_request(&text);
        let rendered = self.render_attachments(&attachments).await;
        self.emit(SessionEvent::TurnStarted {
            text: shown,
            attachments,
        });
        let (mut parts, user_text) = self.harness_aids(&text).await;
        parts.extend(self.turn_parts(&text, context, rendered.text, Serving::OnRequest));
        let (content, spans) = self.preamble(parts).message(user_text);
        self.spans.insert(self.messages.len(), spans);
        self.messages.push(ChatMessage::User {
            content,
            images: rendered.images,
        });
        self.scope_user_parts(self.messages.len() - 1);
        self.checkpoint();
        self.refresh_loader_text();
    }

    /// Harness aids for small models (root agent only): the message de-referenced, the
    /// session state and the ambiguity hints for it, all at the top of the turn. Earlier
    /// turns' messages are left as they are, so the prompt prefix a local model has cached
    /// does not change. Gives the parts that go before the message, and the message's text as
    /// the model reads it.
    async fn harness_aids(&mut self, text: &str) -> (Vec<(Category, String)>, String) {
        let mut parts = Vec::new();
        let mut user_text = text.to_owned();
        if !self.can_delegate || self.single_call {
            return (parts, user_text);
        }
        let found = if self.harness_on(self.shared.harness.dereference) {
            self.dereference(text).await
        } else {
            harness::Dereferenced::default()
        };
        let keep_state = self.harness_on(self.shared.harness.state);
        let hints = self.harness_on(self.shared.harness.hints);
        let max_state = self.shared.harness.state_max_chars as usize;
        if keep_state && let Some(update) = found.update {
            self.state.apply(update, max_state);
        }
        if let Some(resolved) = found.prompt {
            self.emit(SessionEvent::Notice {
                message: format!("understood as: {resolved}"),
            });
            user_text = harness::resolved_text(&resolved, text);
        }
        // The block goes in when the state differs from the newest copy in the
        // conversation, so an unchanged state is not repeated every turn.
        // A copy far back is repeated too (`harness.state_reemit_turns`), so a small model
        // reads the state near the end of its context.
        let reemit = self.shared.harness.state_reemit_turns as usize;
        let stale = reemit > 0
            && harness::turns_since_copy(&self.messages).is_some_and(|turns| turns >= reemit);
        if keep_state
            && (stale || harness::latest_state(&self.messages) != self.state)
            && let Some(block) = self.state.block()
        {
            parts.push((Category::Memories, block));
        }
        if hints
            && let Some(block) = patterns::render(&patterns::retrieve(text, MAX_AMBIGUITY_HINTS))
        {
            parts.push((Category::Memories, block));
        }
        (parts, user_text)
    }

    /// The parts every turn's message carries before its text, whoever drives the turn (the
    /// native loop or a Ratio harness, RATIO-CTX-GATE): the load manifest, which arms the context
    /// gate ([`Self::manifest_part`]), then recalled memories and attached files' text. What is
    /// inlined from outside may not pose as a scope's summary, stub or index.
    pub(super) fn turn_parts(
        &self,
        text: &str,
        context: Option<String>,
        attached: String,
        serving: Serving<'_>,
    ) -> Vec<(Category, String)> {
        let mut parts = self.manifest_part(text, serving);
        parts.extend(context.map(|memories| (Category::Memories, self.defang_incoming(memories))));
        if !attached.is_empty() {
            parts.push((Category::Attachments, self.defang_incoming(attached)));
        }
        parts
    }

    /// `parts` as the preamble of a turn's message, whose text is defanged as
    /// [`Self::defang_incoming`] does.
    pub(super) fn preamble(
        &self,
        parts: Vec<(Category, String)>,
    ) -> crate::turn_message::TurnPreamble {
        crate::turn_message::TurnPreamble {
            parts,
            images: Vec::new(),
            defang: self.scopes.enabled(),
            from_app: self.turn_from_app,
        }
    }

    /// The load manifest for the message, when the session has a context index and the
    /// manifest names anything, and with [`Serving::Inline`] the required references' text the
    /// conversation does not hold yet. Notes what it requires and has not loaded yet as unloaded.
    fn manifest_part(&self, text: &str, serving: Serving<'_>) -> Vec<(Category, String)> {
        let Some(index) = self.shared.context.as_ref().filter(|_| !self.single_call) else {
            return Vec::new();
        };
        let mut manifest = if self.core_rules() {
            let mut manifest = index.resolve_core(&self.role, text);
            // Named once until a compaction: a turn whose conversation was given the list does not
            // repeat it. A Ratio turn's message is always built whole.
            let given = self.catalogue_given.swap(true, Ordering::SeqCst);
            if !given || matches!(serving, Serving::Inline { .. }) {
                manifest.catalogue = index.catalogue(&self.role);
            }
            manifest
        } else {
            index.resolve(&self.role, text)
        };
        self.fit_manifest(&mut manifest);
        if manifest.is_empty() {
            return Vec::new();
        }
        let mut parts = vec![(Category::Manifest, manifest.render())];
        if let Serving::Inline { history } = serving {
            let blocks = self.serve_inline(manifest.required(), history);
            if !blocks.is_empty() {
                parts.push((Category::Manifest, inline_text(&blocks)));
            }
        }
        self.arm_gate(manifest.required());
        self.emit(manifest_event(&manifest));
        parts
    }

    /// Why no turn can start: the model's window cannot hold the short core of rules this agent
    /// has to follow beside any work, so it would run without some of them.
    fn core_does_not_fit(&self) -> Option<String> {
        if self.single_call || !self.core_rules() {
            return None;
        }
        let index = self.shared.context.as_ref()?;
        let window = self.tool_window()?;
        let core = index.resolve_core(&self.role, "").core_tokens;
        (u64::from(core) > window / 2).then(|| {
            format!(
                "the {window}-token context of {} is too small for the workflow's safety rules \
                 (about {core} tokens) and the work, so the turn was not started; use a larger \
                 context or another model",
                self.model.spec
            )
        })
    }

    /// The state a turn's steps share, set up as the turn's first model call is about to be
    /// made.
    fn begin_run(&mut self) -> TurnRun {
        // A session without a context index has no manifest to fit, and is measured here.
        if self.lean.get().is_none() {
            self.settle_fixed(None);
        }
        let (tools, tool_texts) = self.offered_tools();
        self.last_tools.clone_from(&tools);
        self.asked_this_turn = 0;
        self.compact_stalled = false;
        self.summary_calls.store(0, Ordering::SeqCst);
        self.summary_failures = 0;
        self.rules_lost = 0;
        let guard = crate::loop_guard::LoopGuard::new(self.shared.loop_guard);
        let holder = self.holder();
        let attached = self
            .local_models()
            .map(|local| local.attach(&self.model.model, &holder));
        TurnRun {
            attached,
            holder,
            tools,
            tool_texts,
            total: Usage::default(),
            reply: String::new(),
            interrupted_model: std::mem::take(&mut self.recovered_interrupted_model),
            asked_again: false,
            guard,
        }
    }

    /// One step of the turn: the safe point, a model call, its answer recorded, and then the
    /// turn's end or the answer's tool calls. Breaks with the turn's outcome when it ends.
    async fn run_step(&mut self, run: &mut TurnRun, step: u32) -> ControlFlow<TurnOutcome> {
        self.safe_point(run, step).await?;
        let (called, result) = match self.call_model(run, step).await? {
            ModelCall::Complete(called, result) => (called, result),
            ModelCall::Steered { partial_text } => {
                run.interrupted_model = !partial_text.is_empty();
                if run.interrupted_model {
                    self.messages.push(ChatMessage::Assistant {
                        content: Some(partial_text),
                        tool_calls: Vec::new(),
                    });
                    self.keep_progress(true);
                }
                return ControlFlow::Continue(());
            }
        };
        let completion = self.completed_or_failed(result, &mut run.total)?;
        self.report_turn_state(&completion.tool_calls);
        let offered: Vec<String> = run.tools.iter().map(|tool| tool.name.clone()).collect();
        // An answer with neither text nor a tool call is asked for once more, and left out of
        // the conversation so that the same request is sent. One cut at its length limit has
        // its own resend, and a single-call task makes exactly one call.
        let unanswered = completion.text.trim().is_empty() && completion.tool_calls.is_empty();
        let ask_again = unanswered
            && !self.single_call
            && !run.asked_again
            && completion.finish_reason.as_deref() != Some("length")
            && (self.step_cap() == 0 || step < self.step_cap());
        let Recorded { calls, text } = self
            .record_completion(run, &called, completion, &offered, !ask_again)
            .await;
        if ask_again {
            run.asked_again = true;
            return ControlFlow::Continue(());
        }
        if self.single_call && run.reply.trim().is_empty() {
            return ControlFlow::Break(self.fail_turn(
                "the model returned no reply to a single-call task".to_string(),
                run.total,
            ));
        }
        // Steering that arrived during the final answer keeps the turn going (a single-call
        // task makes exactly one call, so it does not).
        if !self.single_call && calls.is_empty() && self.inbox.has_steering() {
            return ControlFlow::Continue(());
        }
        if unanswered {
            self.emit(SessionEvent::Notice {
                message: crate::turn_message::NO_ANSWER_NOTICE.to_string(),
            });
        }
        if calls.is_empty() || self.single_call {
            return ControlFlow::Break(self.finish_turn(run, step).await);
        }
        // The answer's calls are on disk before the first of them runs: a restart then knows
        // what the round was, and the journal which of its calls had started.
        self.keep_progress(run.interrupted_model);
        self.tool_round(run, calls, &offered, &text).await?;
        // The user answered one of the calls with a bare No: they say what to do next, not the
        // model.
        if self.turn_declined() {
            self.emit(SessionEvent::Notice {
                message: DECLINED_NOTICE.into(),
            });
            return ControlFlow::Break(self.finish_turn(run, step).await);
        }
        ControlFlow::Continue(())
    }

    /// Where a step starts, between model calls: a background session gives way, a stopped
    /// one waits, a pause or steering is taken, a used-up budget stops the turn, and finished
    /// work leaves the context (or it is compacted) before the next call. The request that
    /// follows always fits the window with room for the reply ([`Agent::fit_without_model`]).
    async fn safe_point(&mut self, run: &mut TurnRun, step: u32) -> ControlFlow<TurnOutcome> {
        // A cancelled turn ends here: every call of its last answer has a result.
        if let Some(cause) = self.cancel_asked() {
            return ControlFlow::Break(self.cancel_turn(cause, run.total));
        }
        // A background session gives way here, between model calls, holding no slot.
        self.yield_to_user(&mut run.attached, &run.holder).await;
        // The safe point for steering: the last model response's tool calls all have
        // their results. A subagent stops here when the user steered the root.
        // A session the user stopped halts here, holding no slot, until resumed.
        self.hold_while_stopped(&mut run.attached, &run.holder)
            .await;
        // Cancelled while it gave way or was held: it ends, and is not held any longer.
        if let Some(cause) = self.cancel_asked() {
            return ControlFlow::Break(self.cancel_turn(cause, run.total));
        }
        if self.pause_requested() {
            return ControlFlow::Break(self.pause_turn(run.total, step - 1, &run.reply));
        }
        // A takeover of this task (escalation) continues it as the next turn.
        if self.takeover_due() {
            return ControlFlow::Break(self.stop_for_takeover(run.total, step - 1));
        }
        let interrupted_model = run.interrupted_model && self.inbox.has_steering();
        if interrupted_model {
            run.interrupted_model = false;
        }
        self.take_steering(interrupted_model).await;
        self.take_background_notices();
        // A compaction is a model call too: a used-up budget stops it, and the turn.
        if let Some(message) = self.budget_stop().await {
            return ControlFlow::Break(self.fail_turn(message, run.total));
        }
        self.tell_window_change();
        // Finished work leaves first: it is lossless, and cheaper than a compaction.
        self.eject_closed_scopes().await;
        self.apply_culls(&run.tool_texts);
        self.retire_scopes(&run.tool_texts);
        self.compact_near_limit(&run.tool_texts).await;
        if self.rules_lost >= MAX_RULES_LOST {
            return ControlFlow::Break(self.fail_turn(
                format!(
                    "the workflow's required rules do not fit the context of {} beside this \
                     conversation: they were loaded again {MAX_RULES_LOST} times and had to be \
                     left out each time, so nothing may be written; use a model with a larger \
                     context or start a new session",
                    self.model.spec
                ),
                run.total,
            ));
        }
        // Whatever the summary did or could not do, the request about to be sent fits, with
        // room for the reply: what can give way does, and only what cannot ends the turn.
        if let Some(done) = self.fail_if_blocked(&run.tool_texts, run.total) {
            return ControlFlow::Break(done);
        }
        ControlFlow::Continue(())
    }

    /// The model call's answer, or the end of the turn when the call failed.
    fn completed_or_failed(
        &mut self,
        result: Result<Completion, imperium_models::ModelError>,
        total: &mut Usage,
    ) -> ControlFlow<TurnOutcome, Completion> {
        match result {
            Ok(completion) => ControlFlow::Continue(completion),
            Err(error) => {
                // What the gateway charged for a call that failed anyway (a charged conflict,
                // a stream that failed after it began) still counts as usage.
                self.book_failed_call(&error, &self.model.spec);
                if let Some(charged) = error.charged() {
                    total.add(&Usage {
                        charged: Some(charged),
                        ..Usage::default()
                    });
                }
                // A used-up wallet ends paid work: this agent's task is not retried on a
                // stronger paid route.
                self.budget_stopped = error.is_budget_stop();
                ControlFlow::Break(self.fail_turn(error.to_string(), *total))
            }
        }
    }

    /// Takes a model call's answer into the turn: repairs its tool calls, books its usage,
    /// reports the call, and appends the answer to the conversation.
    async fn record_completion(
        &mut self,
        run: &mut TurnRun,
        called: &Called,
        mut completion: Completion,
        offered: &[String],
        keep: bool,
    ) -> Recorded {
        // The model's names for a variant's renamed tools become the engine's again before
        // anything is stored.
        self.engine_calls(&mut completion.tool_calls);
        let usage = completion.usage.unwrap_or_default();
        if usage.cost_unknown {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "the charge for a call to {} is not known yet; the usage reconciliation books it",
                    self.model.spec
                ),
            });
        }
        self.repair_calls(&mut completion, offered);
        // The pool admits calls by the estimate: a prompt above it overcommits the pool.
        if self.model.local && usage.prompt_tokens > u64::from(called.estimate) {
            tracing::warn!(
                model = %self.model.model,
                estimate = called.estimate,
                prompt_tokens = usage.prompt_tokens,
                "a local prompt exceeded its reservation estimate"
            );
        }
        run.total.add(&usage);
        self.note_model_call();
        self.turn_cost.add_call(&usage, self.model.pricing.as_ref());
        self.report_model_call(run, called, &completion, &usage)
            .await;
        if !completion.text.is_empty() {
            run.reply = completion.text.clone();
        }
        // A single-call agent runs no tools, so stray calls are dropped from the transcript
        // rather than left without results.
        let tool_calls = if self.single_call {
            Vec::new()
        } else {
            completion.tool_calls.clone()
        };
        let text = completion.text.clone();
        if keep {
            self.messages.push(ChatMessage::Assistant {
                content: Some(completion.text).filter(|text| !text.is_empty()),
                tool_calls,
            });
        }
        if self.model.local && completion.usage.is_some() {
            self.last_call = Some((
                usage.prompt_tokens + usage.completion_tokens,
                self.messages.len(),
            ));
        }
        Recorded {
            calls: completion.tool_calls,
            text,
        }
    }

    /// A local model's call that the server left in the text becomes a call, and every call's
    /// arguments are repaired before it is stored, so the history keeps the repaired form (for
    /// hosted models as well).
    fn repair_calls(&self, completion: &mut Completion, offered: &[String]) {
        if !self.single_call {
            let (text, calls) = (&mut completion.text, &mut completion.tool_calls);
            call_repair::read_text_calls(self.model.local, text, calls, offered);
        }
        completion.tool_calls = std::mem::take(&mut completion.tool_calls)
            .into_iter()
            .map(call_repair::vet)
            .collect();
    }

    /// Says what a finished call used and read: its telemetry and its token breakdown.
    async fn report_model_call(
        &mut self,
        run: &TurnRun,
        called: &Called,
        completion: &Completion,
        usage: &Usage,
    ) {
        // A thinking model's reasoning streams before any reply text; the client marks it.
        let first_token = match (completion.first_token, called.first_text) {
            (Some(marked), Some(text)) => Some(marked.min(text)),
            (marked, text) => marked.or(text),
        };
        self.emit(self.call_telemetry(usage, called.started, first_token, called.queue_wait));
        // What this call read: the messages before its reply is appended, and the tools.
        let breakdown = self
            .shared
            .tokens
            .breakdown(
                Call {
                    client: called.client.as_ref(),
                    model: &self.model,
                    usage: completion.usage,
                    reserved_output: called.reserved_output,
                },
                &Request {
                    messages: &self.messages,
                    spans: &self.spans,
                    tools: &run.tool_texts,
                },
            )
            .await;
        self.emit(self.with_growing_window(breakdown));
        if let Some(usage) = completion.usage.filter(|usage| usage.prompt_tokens > 0) {
            self.last_reported = Some((self.messages.len(), usage.prompt_tokens));
            let accepted = self
                .accepted_prompts
                .entry(self.model.spec.clone())
                .or_default();
            *accepted = (*accepted).max(usage.prompt_tokens);
        }
    }

    /// Ends the turn with the model's answer, after the files before it are recorded, so what
    /// changes once it has ended (the user's edits) is not mistaken for the turn's.
    async fn finish_turn(&mut self, run: &mut TurnRun, step: u32) -> TurnOutcome {
        let _ = self.shared.snapshot_ready().await;
        self.checkpoint();
        self.emit(SessionEvent::TurnCompleted {
            usage: token_usage(&run.total),
            cost_usd: self.turn_cost.total(self.cost(&run.total)),
            steps: step,
            no_file_changed: self.id == ROOT_AGENT
                && self.model.local
                && self.shared.activity.wrote_nothing(),
        });
        self.outcome(std::mem::take(&mut run.reply), true, run.total)
    }
}

#[cfg(test)]
mod tests {
    use super::inline_text;
    use crate::breakdown::{Category, join_parts, restored_spans};

    /// After a restart a conversation is text alone: every part the engine puts before the user's
    /// words is told from them by its tag.
    #[test]
    fn inlined_references_are_not_the_users_words_after_a_restart() {
        let blocks = [
            "<loaded reference=\"p:a.md\">\nRules.\n</loaded>\n".to_string(),
            "<loaded reference=\"p:b.md\">\nMore rules.\n</loaded>\n".to_string(),
        ];
        let (content, recorded) = join_parts(vec![
            (
                Category::Manifest,
                "<context-manifest role=\"root\">\n- p:a.md\n</context-manifest>".into(),
            ),
            (Category::Manifest, inline_text(&blocks)),
            (
                Category::Memories,
                "<relevant-memories>\nm\n</relevant-memories>".into(),
            ),
            (Category::User, "Fix the parser.".into()),
        ]);
        assert_eq!(restored_spans(&content), recorded);
    }
}
