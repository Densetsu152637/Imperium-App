//! A turn run by a Ratio harness: the harness's `@turn` (or a subagent's `@task`) entry makes
//! the turn's model calls through a host built from this agent's authority.

use std::collections::HashMap;
use std::ops::ControlFlow;

use super::ratio_events::RatioEvents;
use super::*;
use imperium_protocol::session::StopCause;

/// What a profile's report says when its loop stopped at the step cap (`agents.max_steps`).
const STEP_LIMIT_NOTE: &str = "stopped at the step limit";

struct RatioHistory {
    system: String,
    system_spans: crate::breakdown::Spans,
    messages: Vec<crate::ratio::ConvMessage>,
    spans: HashMap<usize, crate::breakdown::Spans>,
}

impl Agent {
    /// One turn of the session's Ratio harness: the message goes to its `@turn` entry, which
    /// makes the turn's model calls through a [`crate::ratio::RatioHost`] built from this agent's
    /// authority now (its model, permission mode, budgets and whether anyone attends). The
    /// message and the entry's reply join the conversation, so it is saved as a native turn's is.
    ///
    /// A subagent's harness (`sub`) runs its `@task` entry with the message as the brief when
    /// the package has one (its `@turn` entry otherwise), in a session scope narrowed to the
    /// authority of whoever started it, and can be cancelled while it runs.
    ///
    /// The turn's message is built as a native turn's is (RATIO-CTX-GATE): the load manifest,
    /// recalled memories (`context`) and attached files go before it, attached images go beside it
    /// as image parts, and the manifest arms the context gate before the harness runs, whether or
    /// not its entry appends the turn.
    pub(super) async fn run_ratio_turn(
        &mut self,
        harness: &crate::ratio::Harness,
        sub: Option<&SubagentRatio>,
        text: String,
        attachments: Vec<Attachment>,
        context: Option<String>,
    ) -> TurnOutcome {
        // Taken before anything can end the turn, so that no later turn resumes it.
        let resume = self.ratio_resume.take().filter(|_| sub.is_none());
        // Nor a turn under a cap a restart would lift: it is run again without it.
        let permissions = self.workspace.permissions();
        let capped_turn = permissions.is_capped() && !permissions.is_standing();
        let resumable = attachments.is_empty() && context.is_none() && !capped_turn;
        let shown = self.shown.take().unwrap_or_else(|| text.clone());
        self.note_user_request(&text);
        let rendered = self.render_attachments(&attachments).await;
        self.emit(SessionEvent::TurnStarted {
            text: shown,
            attachments,
        });
        // Before anything that can see a stop: one made from here on is this turn's.
        let stop_mark = self.shared.controls.stop_mark();
        // A harness subagent's cancellation lasts its whole run, so one that came before this
        // turn (or between its queued turns) stops it here. A turn outside such a run, the
        // root's included, registers its own for as long as it lasts.
        let cancel = self
            .ratio_cancel
            .clone()
            .filter(|_| sub.is_some())
            .unwrap_or_default();
        let shared = Arc::clone(&self.shared);
        let entry = match sub {
            Some(_) if self.ratio_cancel.is_some() => None,
            Some(sub) => Some((self.id.as_str(), Arc::clone(&sub.parent))),
            // The root's turn has no parent: its entry only carries the cancellation.
            None => Some((
                crate::ratio::ROOT_TURN,
                Arc::new(::ratio::frame::Scope::session()),
            )),
        };
        let _cancel_entry = entry.map(|(id, parent)| {
            crate::ratio::CancelEntry::register(&shared.ratio_cancels, id, cancel.clone(), parent)
        });
        // `Session::stop` sets the stop, then cancels what is registered: a stop that came
        // before the entry above is seen here.
        if shared.controls.is_stopped() {
            cancel.cancel();
        }
        // So is a cancel of the root's turn that came before the entry.
        if sub.is_none() && self.cancel_asked().is_some() {
            cancel.cancel();
        }
        if let ControlFlow::Break(outcome) = self
            .ratio_preflight(harness, sub.is_some(), stop_mark, &cancel)
            .await
        {
            if let Some(resume) = &resume {
                resume.done();
            }
            return outcome;
        }
        self.tell_window_change();
        // Before anything of the harness runs: the gate is armed here, not by its entry, against
        // the conversation the harness is seeded with, and the required context goes in the
        // message itself.
        lock(&self.inline_pending).clear();
        let history = self.ratio_history();
        let prior_text: Vec<String> = history.messages.iter().map(|m| m.text.clone()).collect();
        let serving = super::run::Serving::Inline {
            history: &prior_text,
        };
        let parts = self.turn_parts(&text, context, rendered.text, serving);
        let preamble = crate::turn_message::TurnPreamble {
            images: rendered.images,
            ..self.preamble(parts)
        };
        let model = self.model.clone();
        let index = self
            .messages
            .iter()
            .filter(|m| matches!(m, ChatMessage::User { .. }))
            .count();
        // The program's tool calls come back here and run through this agent's own path,
        // between the harness's steps.
        let (calls, mut jobs) = tokio::sync::mpsc::unbounded_channel();
        let (turn_cancel, forward) = turn_token(&cancel);
        let watch = Arc::new(self.ratio_watch(&model, turn_cancel.clone()));
        let bridge = Arc::new(RatioEvents::new(Arc::clone(&self.shared), self.id.clone()));
        let streamed = bridge.streamed();
        let mut side = self.ratio_side(
            bridge,
            harness,
            sub,
            &text,
            &model,
            &turn_cancel,
            index,
            calls,
            history,
            preamble.clone(),
        );
        side.turn_over = {
            let shared = Arc::clone(&self.shared);
            let declined = Arc::clone(&self.declined_turn);
            let (run, turn) = (cancel.clone(), turn_cancel.clone());
            Arc::new(move || {
                shared.controls.is_stopped()
                    || declined.load(Ordering::SeqCst)
                    || run.is_cancelled()
                    || turn.is_cancelled()
            })
        };
        side.resume = resume;
        side.resumable = resumable;
        side.safe_points = Some(Arc::clone(&watch) as Arc<dyn crate::ratio::SafePoints>);
        let run = self
            .drive_ratio(harness, side, &text, index, &mut jobs, &watch)
            .await;
        forward.abort();
        // A turn the loop guard ended says so, and was not cancelled by anyone.
        let stopped = watch.stopped();
        let cancelled = cancel.is_cancelled();
        // A stop says who made it, and so does a cancel of the root's own turn.
        let by_stop = cancelled
            .then(|| {
                self.shared
                    .controls
                    .stopped_since(stop_mark)
                    .or_else(|| self.cancel_asked().filter(|_| sub.is_none()))
            })
            .flatten();
        let (content, spans) = preamble.message(text);
        let message = ChatMessage::User {
            content,
            images: preamble.images,
        };
        self.settle_ratio(
            harness,
            sub,
            (message, spans),
            run,
            &streamed,
            (cancelled, by_stop),
            stopped,
        )
    }

    /// The checks before a harness turn runs, each ending it as a failed turn: a cancellation
    /// that came first, a used-up budget.
    async fn ratio_preflight(
        &mut self,
        harness: &crate::ratio::Harness,
        sub_turn: bool,
        stop_mark: u64,
        cancel: &::ratio::CancelToken,
    ) -> ControlFlow<TurnOutcome> {
        if cancel.is_cancelled() {
            self.cancelled = true;
            let by_stop = self
                .shared
                .controls
                .stopped_since(stop_mark)
                .or_else(|| self.cancel_asked().filter(|_| !sub_turn));
            return ControlFlow::Break(self.fail_stopped(
                cancelled_message(sub_turn, by_stop, "before", &harness.program.name),
                Usage::default(),
                by_stop,
            ));
        }
        if let Some(message) = self.budget_stop().await {
            return ControlFlow::Break(self.fail_turn(message, Usage::default()));
        }
        ControlFlow::Continue(())
    }

    /// The system prompt and the conversation so far as the harness reads them. What earlier
    /// turns left carries the labels the conversation holds: a secret an earlier turn read keeps
    /// the whole conversation from a hosted model.
    fn ratio_history(&self) -> RatioHistory {
        let (mut system, mut system_spans) = match self.messages.first() {
            Some(ChatMessage::System { content }) => (
                content.clone(),
                self.spans.get(&0).cloned().unwrap_or_default(),
            ),
            _ => (String::new(), Vec::new()),
        };
        let guidance =
            crate::coauthors::guidance(self.shared.harness.commit_coauthors, &self.model.model);
        append_ratio_context(
            &mut system,
            &mut system_spans,
            self.framed_context(),
            &guidance,
        );
        let labels = ::ratio::Labels::from_bits(self.labelled);
        let mut messages = Vec::new();
        let mut spans = HashMap::new();
        let no_text = String::new();
        for (index, message) in self.messages.iter().enumerate() {
            let (role, content, images) = match message {
                ChatMessage::User { content, images } => ("user", content, images.clone()),
                // An empty answer keeps its place, so that the roles still alternate.
                ChatMessage::Assistant {
                    content,
                    tool_calls,
                } if tool_calls.is_empty() => (
                    "assistant",
                    content.as_ref().unwrap_or(&no_text),
                    Vec::new(),
                ),
                _ => continue,
            };
            if let Some(parts) = self.spans.get(&index) {
                spans.insert(messages.len(), parts.clone());
            }
            messages.push(
                crate::ratio::ConvMessage::new(role, content.clone(), labels).with_images(images),
            );
        }
        RatioHistory {
            system,
            system_spans,
            messages,
            spans,
        }
    }

    /// What the harness is given of this agent: its model and client, authority, tools,
    /// conversation and the sinks for its events.
    #[allow(clippy::too_many_arguments)]
    fn ratio_side(
        &self,
        bridge: Arc<RatioEvents>,
        harness: &crate::ratio::Harness,
        sub: Option<&SubagentRatio>,
        text: &str,
        model: &ResolvedModel,
        cancel: &::ratio::CancelToken,
        index: usize,
        calls: tokio::sync::mpsc::UnboundedSender<crate::ratio::DispatchJob>,
        history: RatioHistory,
        preamble: crate::turn_message::TurnPreamble,
    ) -> crate::ratio::AgentSide {
        let shared = Arc::clone(&self.shared);
        let (own_effort, session) = (self.effort, Arc::clone(&self.shared));
        let agent_id = self.id.clone();
        let (tools, tool_categories) = self.tool_universe();
        let context_accounting = crate::ratio::ContextAccounting::new(&tools, tool_categories);
        let info = crate::ratio::SessionFacts {
            id: self.shared.session_id.clone(),
            title: String::new(),
            environment: String::new(),
            folders: self
                .workspace
                .roots()
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
            scratch: self.workspace.scratch().map(|p| p.display().to_string()),
            model: model.spec.clone(),
            turn_index: i64::try_from(index).unwrap_or(0),
            // 0 is no cap (`agents.max_steps`), but a harness reads this as a count: Ratio's
            // `model.loop` refuses 0 and `steps >= max_steps` would stop at once. No cap is the
            // largest count, which a turn never reaches.
            max_steps: match self.step_cap() {
                0 => u32::MAX,
                capped => capped,
            },
        };
        // A workflow run's root has no chat model to answer: it starts the package's `@task`
        // entry with the message (the run's arguments) as its brief.
        let workflow = self
            .shared
            .controls
            .workflow
            .get()
            .filter(|_| sub.is_none());
        let task = harness
            .program
            .has_task()
            .then(|| {
                let (title, profile) = match (sub, workflow.as_ref()) {
                    (Some(sub), _) => (sub.title.clone(), sub.profile.clone()),
                    (None, Some(run)) => (run.name.clone(), None),
                    (None, None) => return None,
                };
                Some(crate::ratio::TaskStart {
                    brief: text.to_owned(),
                    title,
                    profile,
                    // A workflow's root has one task however often the run is resumed: the
                    // taped entries bring back what the earlier attempt read.
                    follow_up: workflow.is_none() && index > 0,
                    labels: ::ratio::Labels::from_bits(match workflow {
                        Some(_) => 0,
                        None => self.labelled,
                    }),
                })
            })
            .flatten();
        crate::ratio::AgentSide {
            authored: self
                .authored_unlabelled()
                .ok()
                .map(|_| Arc::clone(&self.shared)),
            // A fork only reads its source's scopes, and opens none.
            scopes: (self.scopes.enabled() && self.fork.is_none())
                .then(|| self.program_scopes(&model.spec)),
            resume: None,
            resumable: false,
            early_compaction: self.shared.auto_compact_at.is_some_and(|at| at > 0.0),
            agent: if sub.is_some() {
                self.id.clone()
            } else {
                crate::ratio::HARNESS_ROOT.to_owned()
            },
            parent: sub.map(|sub| Arc::clone(&sub.parent)),
            task,
            cancel: cancel.clone(),
            carve: sub.map(|sub| crate::ratio::TurnCarve {
                carve: Arc::clone(&sub.carve),
                frame: self.run_frame.clone(),
            }),
            tools,
            info,
            plan: Some(Arc::clone(&self.plan)),
            dispatcher: Some(Arc::new(crate::ratio::AgentDispatch(calls))),
            system: history.system,
            system_spans: history.system_spans,
            history: history.messages,
            history_spans: history.spans,
            context_accounting,
            text: Some(Arc::clone(&bridge) as Arc<dyn crate::ratio::TextSink>),
            observer: Some(bridge as Arc<dyn crate::ratio::Observer>),
            runtime: tokio::runtime::Handle::current(),
            spec: model.spec.clone(),
            model: model.clone(),
            model_runtime: Arc::clone(&self.shared.runtime),
            holder: self.holder(),
            priority: self.call_priority(),
            emit: Arc::new(move |event| shared.emit_counted(&agent_id, event)),
            // Set by the turn, which owns its cancellation.
            turn_over: Arc::new(|| false),
            effort: Arc::new(move || own_effort.unwrap_or_else(|| session.effort.get())),
            effort_notes: {
                let shared = Arc::clone(&self.shared);
                Arc::new(
                    move |model: &str, effort, sent: &imperium_models::SeamCompletion| {
                        shared.effort.note_sent(model, effort, sent);
                    },
                )
            },
            alias_models: self.alias_models(harness, model),
            vision: self
                .shared
                .catalog
                .iter()
                .filter(|row| {
                    row.tags
                        .iter()
                        .any(|tag| tag.eq_ignore_ascii_case("vision"))
                })
                .map(|row| row.model.spec.clone())
                .collect(),
            local: model.local,
            mode: {
                let shared = Arc::clone(&self.shared);
                Arc::new(move || shared.workspace.permissions().mode())
            },
            attended: self.shared.attended,
            gate: self.shared.budget_gate.clone(),
            changes: Some(Arc::new(crate::turn_changes::SessionChanges::new(
                Arc::clone(&self.shared),
                self.workspace.clone(),
            ))),
            preamble,
            // Set by the turn, which owns the loop watch.
            safe_points: None,
            recorded_subagents: self.shared.replay.is_some(),
            memory: self.shared.memory.clone(),
            secrecy: self.workspace.permissions().secrecy().cloned(),
            // They are the session's own: a subagent's harness gets none.
            checkpoints: self.shared.checkpoints.clone().filter(|_| sub.is_none()),
            aid_state: self.state.json(),
            queued: Some(Arc::clone(&self.inbox)),
            session: Arc::new(self.ratio_reads()),
            classes: self.ratio_classes(),
            workflow: self.shared.controls.workflow.get(),
            throwaway_commands: matches!(
                self.workspace.sandbox(),
                imperium_tools::Sandbox::Throwaway(_)
            ),
            hooked: !self.shared.extensions.hooks.is_empty(),
            evaluation: sub.is_none().then(|| self.candidate_evaluation()).flatten(),
        }
    }

    /// The models of the session's table that the harness's aliases name by id; see
    /// [`alias_models`].
    fn alias_models(
        &self,
        harness: &crate::ratio::Harness,
        run: &ResolvedModel,
    ) -> std::collections::BTreeMap<String, ResolvedModel> {
        alias_models(
            &self.shared.catalog,
            &harness.aliases,
            harness.headless,
            run,
            // Neither a local session nor a workflow run without the user's option for hosted
            // models has a harness choose one.
            self.shared.local_session() || self.shared.no_hosted_choice(),
        )
    }

    /// Runs the harness's turn, serving the tool calls its program sends back meanwhile. After
    /// the user's bare No, the calls still queued (parallel branches send theirs at once) are
    /// dropped unstarted: the session's mode could run them without asking anyone.
    async fn drive_ratio(
        &mut self,
        harness: &crate::ratio::Harness,
        side: crate::ratio::AgentSide,
        text: &str,
        index: usize,
        jobs: &mut tokio::sync::mpsc::UnboundedReceiver<crate::ratio::DispatchJob>,
        watch: &RatioLoopWatch,
    ) -> crate::ratio::HarnessRun {
        let observer = side.observer.clone();
        let turn =
            crate::ratio::run_harness_turn(harness, side, text, i64::try_from(index).unwrap_or(0));
        // Both boxed: this loop sits under every turn of a harness (see `run_turn_with`).
        let mut turn = Box::pin(turn);
        loop {
            tokio::select! {
                done = &mut turn => break done,
                Some(job) = jobs.recv() => {
                    if self.turn_declined() {
                        // Its reply goes with it, which tells the program it did not run.
                        drop(job);
                        continue;
                    }
                    let model = observer.as_ref().and_then(|o|
                        o.edit_model(&job.call.id, &job.call.name, &job.call.arguments));
                    let journal = self.shared.scopes_dir.clone();
                    let mode = self.shared.harness.commit_coauthors;
                    let call = Box::pin(self.serve_dispatch(job, watch));
                    match model {
                        Some(model) => crate::coauthors::observe(&journal, &model, mode, call).await,
                        None => call.await,
                    }
                    if self.turn_declined() {
                        watch.stop(super::run::DECLINED_NOTICE);
                    }
                }
            }
        }
    }

    /// Takes the harness's finished turn into the conversation and ends the turn: its notices,
    /// the message (`message`, as built for a native turn, with its parts' spans) and the reply
    /// (or the failure), and the labels it left on the conversation.
    #[allow(clippy::too_many_arguments)]
    fn settle_ratio(
        &mut self,
        harness: &crate::ratio::Harness,
        sub: Option<&SubagentRatio>,
        message: (ChatMessage, crate::breakdown::Spans),
        run: crate::ratio::HarnessRun,
        streamed: &std::sync::Mutex<String>,
        (cancelled, by_stop): (bool, Option<StopCause>),
        stopped: Option<String>,
    ) -> TurnOutcome {
        let crate::ratio::HarnessRun {
            turn,
            usage,
            appended,
            context_blocked,
            model_calls,
        } = run;
        self.cancelled |= cancelled;
        // Tool-free turns never pass through serve_dispatch, so record their inline context here.
        if appended {
            self.note_turn_appended();
        }
        for message in turn.notices {
            self.emit(SessionEvent::Notice { message });
        }
        let (message, spans) = message;
        self.spans.insert(self.messages.len(), spans);
        self.messages.push(message);
        let labelled = !turn.labels.is_empty();
        if labelled {
            self.labelled |= turn.labels.bits();
        }
        match turn.reply {
            Ok(reply) => {
                // A reply the program composed itself was never streamed. A labelled one stays
                // unshown.
                if reply.labels.is_empty()
                    && let Some(text) = super::ratio_events::unshown(&lock(streamed), &reply.text)
                {
                    self.emit(SessionEvent::TextDelta { text });
                }
                self.messages.push(ChatMessage::Assistant {
                    content: Some(reply.text.clone()),
                    tool_calls: Vec::new(),
                });
                if labelled {
                    // Journalled, so a resumed session keeps the conversation labelled.
                    self.emit_labelled();
                }
                self.emit(SessionEvent::TurnCompleted {
                    usage: token_usage(&usage),
                    cost_usd: self.cost(&usage),
                    // The model calls, as the native loop counts its steps; a turn whose
                    // program made none of them by `model.chat` is one step.
                    steps: model_calls.max(1),
                    no_file_changed: sub.is_none()
                        && self.model.local
                        && self.shared.activity.wrote_nothing(),
                });
                // A subagent's report succeeded only when its harness said so (`Report.ok`, or
                // a `done` reply); the root's turn completed whatever its status.
                let ok = sub.is_none() || reply.status == "done";
                // A profile that ran out of steps is unfinished, however it words its report:
                // it said `step_limit` (Emperor), or it failed saying it "stopped at the step
                // limit" (Aedile, Quaestor, Apparitor: their `model.loop` or count ended at the
                // user's `agents.max_steps` and the report has `ok: false`). The parent
                // continues it; it never reads "failed" and starts the same task over.
                let unfinished = sub.is_some()
                    && !cancelled
                    && (reply.status == "step_limit"
                        || (!ok && reply.text.to_lowercase().contains(STEP_LIMIT_NOTE)));
                // A labelled reply stays whole in the conversation (a later turn on a local
                // model reads it) but leaves the daemon only as its `k_redact` digest: its
                // deltas were never streamed, and the turn's text is the placeholder.
                let text = if reply.labels.is_empty() {
                    reply.text
                } else {
                    crate::ratio::redacted(&harness.keys.redact(), &reply.text)
                };
                TurnOutcome {
                    unfinished,
                    ..self.outcome(text, ok, usage)
                }
            }
            Err((kind, message)) => {
                if labelled {
                    self.emit_labelled();
                }
                if let Some(message) = stopped {
                    // Ended by the loop guard, as the native loop ends a looping turn.
                    return self.fail_unfinished(message, usage);
                }
                let message = if cancelled {
                    cancelled_message(sub.is_some(), by_stop, "while", &harness.program.name)
                } else {
                    format!(
                        "the harness {} raised `{kind}`: {message}",
                        harness.program.name
                    )
                };
                // Said whatever the program did with the refusal before it failed.
                if context_blocked && !cancelled && by_stop.is_none() {
                    self.emit(SessionEvent::TurnFailed {
                        message: message.clone(),
                        stopped: None,
                        reason: Some(imperium_protocol::session::TurnFailReason::ContextBlocked),
                    });
                    return self.outcome(message, false, usage);
                }
                self.fail_stopped(message, usage, by_stop)
            }
        }
    }

    /// Says the conversation's labels changed, at its last message.
    fn emit_labelled(&self) {
        self.emit(SessionEvent::ConversationLabelled {
            conversation: crate::ratio::MAIN_CONVERSATION as u64,
            message: (self.messages.len() - 1) as u64,
            labels: self.labelled,
        });
    }
}

/// A model switch can already have refreshed the tool paragraph with Git guidance.
/// Check the original tail before framed context hides it or supplies its own match.
fn append_ratio_context(
    system: &mut String,
    spans: &mut crate::breakdown::Spans,
    framed: Option<String>,
    guidance: &str,
) {
    let has_guidance = system.ends_with(guidance);
    if let Some(block) = framed {
        system.push_str(crate::breakdown::PART_SEPARATOR);
        system.push_str(&block);
    }
    if !has_guidance {
        let fixed = system.len();
        retail(system, spans, fixed, &[guidance]);
    }
}

/// Why a cancelled harness turn ended. The root's turn says who stopped it; a subagent's
/// report only that it was cancelled (the event carries the cause).
fn cancelled_message(
    subagent: bool,
    by_stop: Option<StopCause>,
    when: &str,
    harness: &str,
) -> String {
    let how = match by_stop.filter(|_| !subagent) {
        None => "Cancelled",
        Some(StopCause::User) => "Stopped by the user",
        Some(StopCause::Timeout) => "Stopped at a time limit",
        Some(StopCause::Disabled) => "Stopped because it was switched off",
        Some(StopCause::Other) => "Stopped by Imperium",
    };
    format!("{how} {when} the harness {harness} ran.")
}

/// The models of `catalog` that the harness's aliases name by id (a row's id or spec), resolved
/// to their own endpoints. A headless run's aliases stay at the run's own endpoint, and so does
/// an id that is no row of the table, or the run's own model.
fn alias_models(
    catalog: &[crate::CatalogModel],
    aliases: &std::collections::BTreeMap<String, Option<String>>,
    headless: bool,
    run: &ResolvedModel,
    local_session: bool,
) -> std::collections::BTreeMap<String, ResolvedModel> {
    if headless {
        return Default::default();
    }
    aliases
        .values()
        .flatten()
        .filter_map(|id| {
            let row = catalog
                .iter()
                .find(|row| row.id == *id || row.model.spec == *id)?;
            // A harness package is not the user choosing a model: a local session's alias of
            // a hosted row stays at the run's own endpoint.
            let kept = local_session && row.location == imperium_config::Location::Cloud;
            (!kept && row.model.spec != run.spec).then(|| (id.clone(), row.model.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::CatalogModel;
    use imperium_config::{Location, Tier};
    use imperium_models::Endpoint;

    #[test]
    fn model_switch_with_framed_context_keeps_one_git_guidance_span() {
        let mode = imperium_config::CommitCoauthors::Models;
        let old = crate::coauthors::guidance(mode, "qwen4");
        let current = crate::coauthors::guidance(mode, "claude-haiku-5-5");
        let mut system = String::from("base");
        let fixed = system.len();
        let mut spans = Vec::new();
        // Model selection replaces the loader paragraph in the native system tail.
        for guidance in [&old, &current] {
            retail(
                &mut system,
                &mut spans,
                fixed,
                &[&format!("tools\n\n{guidance}")],
            );
        }
        append_ratio_context(
            &mut system,
            &mut spans,
            Some("<context>notes</context>".into()),
            &current,
        );

        assert_eq!(system.matches(current.as_str()).count(), 1);
        assert!(!system.contains(&old));
        assert!(system.ends_with("<context>notes</context>"));
        assert_eq!(spans.len(), 1);
        assert_eq!(&system[spans[0].1.clone()], format!("tools\n\n{current}"));
    }

    fn model(spec: &str) -> ResolvedModel {
        ResolvedModel {
            spec: spec.into(),
            endpoint: Endpoint {
                base_url: format!("http://{spec}.invalid/v1"),
                api_key: None,
            },
            model: spec.rsplit(':').next().unwrap().into(),
            pricing: None,
            local: false,
            context_window: None,
            kind: "openai".into(),
            reasoning: None,
        }
    }

    fn row(id: &str, spec: &str) -> CatalogModel {
        CatalogModel {
            id: id.into(),
            model: model(spec),
            tier: Tier::Standard,
            location: Location::Cloud,
            tags: Vec::new(),
            named_only: false,
            cpu_lane: false,
        }
    }

    fn aliases() -> BTreeMap<String, Option<String>> {
        BTreeMap::from([
            ("princeps".into(), None),
            ("big".into(), Some("big".into())),
            ("by_spec".into(), Some("b:other".into())),
            ("run".into(), Some("run".into())),
            ("unknown".into(), Some("nowhere".into())),
        ])
    }

    #[test]
    fn an_alias_resolves_to_its_own_row_by_id_or_spec() {
        let catalog = [row("big", "a:big"), row("other", "b:other")];
        let resolved = alias_models(&catalog, &aliases(), false, &model("r:run"), false);
        assert_eq!(resolved["big"].spec, "a:big");
        assert_eq!(
            resolved["b:other"].endpoint.base_url,
            "http://b:other.invalid/v1"
        );
        assert!(
            !resolved.contains_key("nowhere"),
            "an unknown id stays pinned"
        );
    }

    #[test]
    fn the_runs_own_model_and_a_headless_run_stay_pinned() {
        let catalog = [row("run", "r:run"), row("big", "a:big")];
        let resolved = alias_models(&catalog, &aliases(), false, &model("r:run"), false);
        assert!(!resolved.contains_key("run"));
        assert!(alias_models(&catalog, &aliases(), true, &model("r:run"), false).is_empty());
    }

    #[test]
    fn a_local_sessions_alias_of_a_hosted_row_is_not_used() {
        let mut near = row("other", "b:other");
        near.location = Location::Local;
        let catalog = [row("big", "a:big"), near];
        let resolved = alias_models(&catalog, &aliases(), false, &model("r:run"), true);
        assert!(!resolved.contains_key("big"));
        assert!(resolved.contains_key("b:other"));
    }
}
