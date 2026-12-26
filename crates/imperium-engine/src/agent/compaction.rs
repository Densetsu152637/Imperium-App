use super::*;
use crate::compact::kept;

/// Tool arguments as JSON for hooks, or the raw text when they do not parse.
/// Switching models and compacting the conversation; see [`compact`](crate::compact).
impl Agent {
    /// Tokens the next model call is expected to read: the latest reported prompt size plus an
    /// estimate of the messages added since, else the whole request estimated.
    pub(super) fn context_tokens(&self, tools: &[(Category, String)]) -> u64 {
        match self.last_reported {
            Some((covered, prompt)) if covered <= self.messages.len() => {
                prompt
                    + self.messages[covered..]
                        .iter()
                        .map(|message| {
                            crate::runtime::content_tokens(message) + compact::MESSAGE_FORMATTING
                        })
                        .sum::<u64>()
            }
            _ => Request {
                messages: &self.messages,
                spans: &self.spans,
                tools,
            }
            .estimate(),
        }
    }

    /// Mid-turn compaction: before a model call, when the conversation has reached
    /// `context.auto_compact_at` of this model's context window, older messages are replaced by
    /// a summary (the same compaction a model switch runs) and the turn goes on. Needs a known
    /// window. Never twice without progress: another attempt waits for two more messages (for
    /// more after a failure), unless the next request would not fit, where it is tried at once.
    /// A turn's summaries are bounded ([`compact::ladder::may_summarise`]): after that many
    /// calls, or attempts that failed or freed too little, the turn goes on with the steps that
    /// need no model ([`Self::fit_without_model`]). A failure is a notice, and old tool results
    /// give way instead. When it is skipped because the
    /// system prompt, tools, and current task alone take most of the trigger, one notice says
    /// so, once for the agent's lifetime (`compact_skip_noticed`), not once per turn. Right after
    /// a required reference was loaded it waits for one more call while the conversation is
    /// within its budget: leaving the reference out again before the write it was loaded for
    /// would hold that write for good.
    pub(super) async fn compact_near_limit(&mut self, tools: &[(Category, String)]) {
        let reloaded = self.rules_reloaded.swap(false, Ordering::SeqCst);
        let Some(at) = self.shared.auto_compact_at.filter(|at| *at > 0.0) else {
            return;
        };
        if self.single_call || self.compact_stalled || self.messages.len() <= 3 {
            return;
        }
        let Some(window) = self.known_window(&self.model) else {
            return;
        };
        let headroom = self.reply_headroom();
        let room = compact::ladder::room(
            window,
            headroom,
            Some(compact::trigger_tokens(window, at, headroom)),
        );
        // Never later than where the next request would leave no room for the reply.
        let trigger = compact::trigger_tokens(window, at, headroom).min(room.limit);
        let tokens = self.context_tokens(tools);
        // The pause between attempts holds only while the next request still fits.
        if tokens <= room.limit
            && self
                .compact_mark
                .is_some_and(|mark| self.messages.len() < mark + 2)
        {
            return;
        }
        if tokens < trigger || (reloaded && tokens <= compact::budget(window)) {
            if reloaded {
                self.rules_lost = 0;
            }
            return;
        }
        let missing = lock(&self.unloaded).len();
        // Old results of repeatable tools are cheaper to give up than the conversation is to
        // summarise: when stubbing them gets the conversation well under the trigger, that is
        // all that happens.
        if self.clear_stale_results(tokens, trigger) {
            return;
        }
        // What never gives way: the system prompt, the tools, the current task and the paths of
        // the files read and changed. Loaded reference text does.
        let fixed = estimate_tokens(&serde_json::to_string(&self.messages[0]).unwrap_or_default())
            + tools
                .iter()
                .map(|(_, text)| estimate_tokens(text))
                .sum::<u64>()
            + estimate_tokens(&kept::notes(
                &self.messages,
                &self.spans,
                self.messages.len(),
                kept::limits(compact::budget(window)),
            ));
        if !compact::worth_compacting(fixed, trigger) {
            // Summarising would not get the conversation under its trigger; ask again later.
            self.compact_mark = Some(self.messages.len() + 4);
            if !self.compact_skip_noticed {
                self.compact_skip_noticed = true;
                self.emit(SessionEvent::Notice {
                    message: "the conversation is near its context limit, but compacting it would \
                              not help: the system prompt, tools, and current task alone take most \
                              of the window, which leaves no room for a useful summary; use a \
                              model with a larger context or start a new session"
                        .into(),
                });
            }
            return;
        }
        if !compact::ladder::may_summarise(
            self.summary_calls.load(Ordering::SeqCst),
            self.summary_failures,
        ) {
            // This turn's summaries are used up: what needs no model fits the conversation.
            self.compact_stalled = true;
            return;
        }
        self.compact_mark = Some(self.messages.len());
        let model = self.model.clone();
        match self.fit_with(&model, false, Some(trigger)).await {
            Ok(fit) => {
                if let Some(compaction) = fit.compaction {
                    self.compact_mark = Some(self.messages.len());
                    // One that freed too little counts like a failed one; one that did not
                    // shrink the conversation at all stops the attempts for the turn.
                    if compact::ladder::stalled(compaction.before_tokens, compaction.after_tokens) {
                        self.summary_failures += 1;
                    }
                    self.compact_stalled = compaction.after_tokens >= compaction.before_tokens
                        || self.summary_failures >= compact::ladder::MAX_SUMMARY_FAILURES;
                    if reloaded
                        && lock(&self.unloaded).len() > missing
                        && self.shared.enforce == Enforce::RequiredBeforeAction
                    {
                        self.rules_lost += 1;
                    }
                    self.checkpoint();
                }
            }
            Err(error) => {
                // A failed summary is not tried again until the conversation has grown, or the
                // next request does not fit; after the turn's last attempt, not at all.
                self.compact_mark = Some(self.messages.len() + 4);
                self.summary_failures += 1;
                let last = self.summary_failures >= compact::ladder::MAX_SUMMARY_FAILURES;
                self.compact_stalled = last;
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "the conversation could not be compacted: {error}{}",
                        if last {
                            "; no more summaries are tried in this turn: older tool results \
                             give way, and after them the oldest messages"
                        } else {
                            ""
                        }
                    ),
                });
                // Without a summary the conversation still has to fit: old tool results give
                // way, oldest first.
                self.trim_to(tokens, room.target);
            }
        }
    }

    /// The deterministic fallback when a summary cannot be had: replaces old tool results of any
    /// tool with stubs, oldest first, until the conversation of `tokens` is estimated at or
    /// under `target` (or none is left to trim). It gives up more with each pass, and only as
    /// far as needed: first the results older than the recent turns that no plan step needs
    /// ([`compact::trim_results`]); then, round by round, every result before the newest tool
    /// round, the current turn's included, and the references `context_load` returned in
    /// earlier turns; then the references the current turn loaded
    /// ([`compact::ladder::trim_rounds`]). The system prompt, the user's messages and pins, the
    /// calls, loaded skills, required references and the newest round stay. Returns the tokens
    /// freed.
    pub(super) fn trim_to(&mut self, tokens: u64, target: u64) -> u64 {
        let need = tokens.saturating_sub(target);
        if need == 0 {
            return 0;
        }
        let keep = self.shared.harness.clear_after_turns.max(1) as usize;
        let held = self.held_results();
        let required = lock(&self.required).clone();
        let in_view = self.references_in_view();
        let mut freed = 0u64;
        let mut count = 0usize;
        for pass in 0..3 {
            if freed >= need {
                break;
            }
            let left = need - freed;
            let ejected = |content: &str| self.already_ejected(content);
            let trimmed = match pass {
                0 => compact::trim_results(&self.messages, keep, left, &ejected, &|index| {
                    held.pinned.contains(&index) || held.needed.contains(&index)
                }),
                _ => compact::ladder::trim_rounds(
                    &self.messages,
                    left,
                    &ejected,
                    &|index| held.pinned.contains(&index),
                    &required,
                    pass == 2,
                ),
            };
            for result in trimmed {
                if let ChatMessage::Tool { content, .. } = &mut self.messages[result.index] {
                    *content = result.stub;
                    freed += result.freed_tokens;
                    count += 1;
                }
            }
        }
        if count == 0 {
            return 0;
        }
        // The reported size still stands, less what was freed: the next estimate is not left to
        // the heuristic, which would count the whole conversation again.
        self.last_reported = reported_after_trim(self.last_reported, freed);
        self.last_call = None;
        // A reference that gave way is not loaded any more.
        self.references_left(&in_view);
        self.checkpoint();
        self.emit(SessionEvent::Notice {
            message: format!(
                "trimmed {count} old tool results (about {freed} tokens) so the conversation fits the context window; the calls stay"
            ),
        });
        freed
    }

    /// Cuts the required part of `manifest` to a share of this model's window
    /// ([`CONTEXT_SHARE_PERCENT`]), so a small model keeps room to work, and tells the user what
    /// was demoted to suggested or skipped.
    pub(super) fn fit_manifest(&self, manifest: &mut imperium_workflow::LoadManifest) {
        let window = self.tool_window().unwrap_or(DEFAULT_WINDOW_TOKENS);
        manifest.fit(required_budget(window, manifest.core_tokens));
        if !manifest.skipped.is_empty() || !manifest.demoted.is_empty() {
            self.emit(SessionEvent::Notice {
                message: manifest_notice(manifest, window),
            });
        }
    }

    /// Replaces the results of repeatable tools from older turns with stubs
    /// ([`compact::stale_results`]) when that brings a conversation of `tokens` under
    /// `BELOW_TRIGGER_PERCENT` of `trigger`, the same room a summary aims for. Otherwise the
    /// conversation is left as it was (the summary reads the full results). Only runs when a
    /// compaction is due, so the prompt prefix a provider or local model has cached is not
    /// rewritten on every call. Returns whether it cleared.
    fn clear_stale_results(&mut self, tokens: u64, trigger: u64) -> bool {
        if !self.shared.harness.clear_stale_results {
            return false;
        }
        let keep = self.shared.harness.clear_after_turns.max(1) as usize;
        let held = self.held_results();
        let mut stale =
            compact::stale_results(&self.messages, keep, self.scopes.enabled(), &|content| {
                self.already_ejected(content)
            });
        stale.retain(|result| {
            !held.pinned.contains(&result.index) && !held.needed.contains(&result.index)
        });
        let freed: u64 = stale.iter().map(|result| result.freed_tokens).sum();
        let after = tokens.saturating_sub(freed);
        if stale.is_empty() || after >= trigger * compact::BELOW_TRIGGER_PERCENT / 100 {
            return false;
        }
        for result in &stale {
            if let ChatMessage::Tool { content, .. } = &mut self.messages[result.index] {
                *content = result.stub.clone();
            }
        }
        self.last_reported = None;
        self.last_call = None;
        self.checkpoint();
        self.emit(SessionEvent::Notice {
            message: format!(
                "cleared {} old tool results (about {freed} tokens) instead of summarising the conversation; the calls stay, and a result can be fetched again",
                stale.len()
            ),
        });
        true
    }

    /// Tells the user of the subagents still running on a hosted model after a switch to a
    /// local one: they were started before it, and nothing new is sent to them.
    fn tell_still_hosted(&self) {
        if self.id != ROOT_AGENT {
            return;
        }
        for running in self.shared.agents.list() {
            if running.agent_id != ROOT_AGENT
                && running.status == AgentStatus::Running
                && self
                    .shared
                    .keeps_agent_off(&running.agent_id, &running.model)
            {
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "{} is still running on the hosted model {}. This session is local now, \
                         so nothing new is sent to it; stopping the turn that awaits it stops it.",
                        running.agent_id, running.model
                    ),
                });
            }
        }
    }

    /// Switches this agent to `target` from its next turn, without loading or calling it: the
    /// switch is journalled now, and the conversation is measured against the target (and
    /// compacted if it does not fit) when the next turn starts ([`Agent::settle_model`]).
    /// Returns an estimate of the conversation against the window the target is expected to
    /// have.
    pub(crate) fn select_model(&mut self, target: ResolvedModel) -> ContextFit {
        let from = std::mem::replace(&mut self.model, target);
        let capped = self.shared.workspace.permissions().is_capped();
        self.shared
            .agents
            .register(&self.id, &self.role, &self.model, capped);
        self.refresh_harness_text();
        self.refresh_loader_text();
        // The calibration related the heuristic to the old model's counts, and the exact count
        // the next local reservation starts from was the old model's.
        self.last_reported = None;
        self.last_call = None;
        match self.previous.take() {
            // Switched again before a turn: the model that last read the conversation stays
            // the one that summarises it, and going back to it leaves nothing to fit.
            Some(previous) if self.fit_pending => {
                if previous.spec == self.model.spec {
                    self.fit_pending = false;
                } else {
                    self.previous = Some(previous);
                }
            }
            _ => {
                self.previous = Some(from.clone());
                self.fit_pending = true;
            }
        }
        self.emit(SessionEvent::ModelChanged {
            from: from.spec,
            to: self.model.spec.clone(),
            compacted: false,
        });
        self.tell_still_hosted();
        self.estimate_fit()
    }

    /// Takes up the model a session without one was just given, without loading it: journals
    /// the change from no model; the conversation is fitted when the first turn starts.
    pub(crate) fn adopt_first_model(&mut self) -> ContextFit {
        self.fit_pending = true;
        self.previous = None;
        self.emit(SessionEvent::ModelChanged {
            from: String::new(),
            to: self.model.spec.clone(),
            compacted: false,
        });
        self.estimate_fit()
    }

    /// Marks the conversation as not yet measured against this agent's model, so the next turn
    /// fits it first (a session resumed after a switch that no turn followed).
    pub(crate) fn mark_unfitted(&mut self) {
        self.fit_pending = true;
    }

    /// Whether the conversation still has to be fitted to a model switched to.
    pub(crate) fn fit_pending(&self) -> bool {
        self.fit_pending
    }

    /// Fits the conversation to the model it was switched to, when a fit is pending: measures
    /// it with the model's own tokenizer and window (loading a local model) and compacts it if
    /// it does not fit. Called when a turn starts. On an error the fit stays pending, so the
    /// next turn tries again, or another model can be picked.
    pub(crate) async fn settle_model(&mut self) -> Result<Option<ContextFit>, SwitchError> {
        if !self.fit_pending {
            return Ok(None);
        }
        let model = self.model.clone();
        let fit = match self.fit_to(&model, false).await {
            Ok(fit) => fit,
            // No summary, or none that fits: the steps that need no model fit the conversation
            // to the new window, so the turn is not lost to it. A stop, and a model that cannot
            // be reached, stay errors.
            Err(
                error @ (SwitchError::Summary(_)
                | SwitchError::NoFit { .. }
                | SwitchError::TooLarge { .. }),
            ) if !self.shared.controls.is_stopped() => {
                let (_, tools) = self.offered_tools();
                if self.fit_without_model(&tools).is_err() {
                    return Err(error);
                }
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "the conversation was fitted to {} without a summary: {error}",
                        model.spec
                    ),
                });
                self.estimate_fit()
            }
            Err(error) => return Err(error),
        };
        self.fit_pending = false;
        self.previous = None;
        Ok(Some(fit))
    }

    /// The context window this agent's model is expected to have: the model table's, else (for a
    /// local model) what the runtime would start it with.
    pub(super) fn expected_window(&self) -> Option<u64> {
        self.known_window(&self.model)
    }

    /// The conversation estimated against the window this agent's model is expected to have,
    /// without asking its server anything: the model table's window, else (for a local model)
    /// what the runtime would start it with.
    pub(super) fn estimate_fit(&self) -> ContextFit {
        let (_, tools) = self.offered_tools();
        let window = self.known_window(&self.model);
        let request = Request {
            messages: &self.messages,
            spans: &self.spans,
            tools: &tools,
        };
        let measured = TokenCounter::estimate(&request, window);
        ContextFit {
            tokens: measured.total(),
            context_window: window,
            budget: window.map(compact::budget),
            method: measured.method,
            compaction: None,
        }
    }

    /// Compacts the conversation now for this agent's own model, keeping the last
    /// [`KEEP_TURNS`](compact::KEEP_TURNS) turns verbatim (fewer if they do not fit).
    pub(crate) async fn compact_now(&mut self) -> Result<ContextFit, SwitchError> {
        let model = self.model.clone();
        let fit = self.fit_to(&model, true).await?;
        self.fit_pending = false;
        self.previous = None;
        Ok(fit)
    }

    /// Compacts the conversation only when it no longer fits this agent's own model's budget
    /// (nothing happens when the model's context window is unknown).
    pub(crate) async fn fit_current(&mut self) -> Result<ContextFit, SwitchError> {
        let model = self.model.clone();
        let fit = self.fit_to(&model, false).await?;
        self.fit_pending = false;
        self.previous = None;
        Ok(fit)
    }

    /// Measures the conversation for `target` and, when it does not fit the target's budget
    /// (or `force` is set), replaces older messages with a summary until it does.
    pub(super) async fn fit_to(
        &mut self,
        target: &ResolvedModel,
        force: bool,
    ) -> Result<ContextFit, SwitchError> {
        self.fit_with(target, force, None).await
    }

    /// [`fit_to`](Self::fit_to) that also compacts when the conversation reaches `trigger`
    /// tokens, whether or not it is over the budget (mid-turn compaction).
    pub(super) async fn fit_with(
        &mut self,
        target: &ResolvedModel,
        force: bool,
        trigger: Option<u64>,
    ) -> Result<ContextFit, SwitchError> {
        let (_, tools) = self.offered_tools();
        let scale = self.calibration(&tools);
        let before = self
            .measure_for(target, &self.messages, &self.spans, &tools, scale)
            .await?;
        let before_tokens = before.total();
        // A local server's own refusal says how much it really holds: plan with that.
        let window = match (before.window, self.learned_for(target)) {
            (Some(window), Some(learned)) => Some(window.min(learned)),
            (window, learned) => learned.or(window),
        };
        let Some(window) = window else {
            if force {
                return Err(SwitchError::UnknownWindow(target.spec.clone()));
            }
            return Ok(ContextFit {
                tokens: before_tokens,
                context_window: None,
                budget: None,
                method: before.method,
                compaction: None,
            });
        };
        let budget = compact::budget(window);
        let unchanged = ContextFit {
            tokens: before_tokens,
            context_window: Some(window),
            budget: Some(budget),
            method: before.method,
            compaction: None,
        };
        let triggered = trigger.is_some_and(|trigger| before_tokens >= trigger);
        if before_tokens <= budget && !force && !triggered {
            return Ok(unchanged);
        }
        // What stays whatever happens: the system prompt, the tools, the user's current task and
        // the files' paths, and the plan. Loaded reference text gives way before any of it.
        let limits = kept::limits(budget);
        let notes_all = kept::notes(&self.messages, &self.spans, self.messages.len(), limits);
        // With task scopes on, without the references of work that is over.
        let pinned_all = self.carried_context(self.messages.len());
        // The plan is put back after the summary too, so it is part of the base as well.
        let plan_tokens = lock(&self.plan)
            .as_ref()
            .and_then(crate::plan::block)
            .map_or(0, |block| estimate_tokens(&block));
        let base = before.fixed
            + before.messages[0]
            + compact::MESSAGE_FORMATTING
            + estimate_tokens(&notes_all)
            + plan_tokens;
        // What the workflow requires is kept before every other reference.
        let required = lock(&self.required).clone();
        let required_tokens = kept::required_tokens(&pinned_all, &required);
        // Results the user pinned or a later plan step needs stay as they are, in up to half of
        // the room a compaction aims to free and never in that of the required rules or a useful
        // summary, so that a pin can neither displace a rule nor keep a conversation from being
        // compacted.
        let useful = kept::useful_summary(budget);
        let mut aim = budget * compact::TARGET_PERCENT / 100;
        if let Some(trigger) = trigger {
            aim = aim.min(trigger * compact::BELOW_TRIGGER_PERCENT / 100);
        }
        let room =
            (aim.saturating_sub(base) / 2).min(aim.saturating_sub(base + required_tokens + useful));
        self.sync_pins();
        let (keep, keep_tokens) = self.keep_through(&before.messages, room);
        let fixed = base + keep_tokens;
        let Some(shares) = kept::shares(budget, trigger, fixed, required_tokens, |room| {
            kept::fit_references(&pinned_all, room, &required).tokens()
        }) else {
            // Without room for a useful summary the agent would go on blind: say so instead.
            return Err(SwitchError::TooLarge {
                model: target.spec.clone(),
                needed: base,
                budget,
            });
        };
        // A required reference that does not fit now is loaded again before the next write, so
        // the recent messages leave it room.
        let carried = kept::fit_references(&pinned_all, shares.references, &required);
        let again: Vec<String> = carried
            .dropped_references
            .iter()
            .filter(|name| required.contains(name))
            .cloned()
            .collect();
        let shares = shares.leaving_room(
            budget,
            fixed + carried.tokens(),
            kept::required_tokens(&pinned_all, &again),
        );
        let keep_from = if force {
            match compact::recent_turns_start(&self.messages, compact::KEEP_TURNS) {
                Some(start) => Some(start),
                // Nothing is older than the turns a manual compaction keeps.
                None => return Ok(unchanged),
            }
        } else {
            None
        };
        let allowance = shares.summary;
        // The tools looked up so far, as names, for the model to search again.
        let loaded = self.loaded_tools_block();
        let mut cut = compact::choose_cut(&self.messages, &before, shares.recent, keep_from);
        self.emit(SessionEvent::CompactionStarted {
            model: target.spec.clone(),
        });
        // Only a turn's own compactions are bounded: one the user asked for, or a switch, is not.
        let bounded = trigger.is_some();
        let (mut summary, mut summary_model) =
            self.summarise(target, cut, allowance, bounded).await?;
        for _ in 0..compact::MAX_ATTEMPTS {
            // The summary is written from the conversation's material: it may not pose as a
            // scope's summary, stub or index, nor as the user's task that follows it.
            let notes = kept::notes(&self.messages, &self.spans, cut, limits);
            let after_summary = kept::join(&[&notes, &loaded]);
            let written = kept::defang(&self.defang_incoming(summary.clone()));
            let block = compact::summary_block(&written, &after_summary);
            let references =
                kept::fit_references(&self.carried_context(cut), shares.references, &required);
            let compact::Rebuilt {
                mut messages,
                mut spans,
                kept: results,
            } = compact::rebuild_keeping(
                &self.messages,
                &self.spans,
                cut,
                &block,
                &references.text,
                &keep,
            );
            // With results kept after it, the summary is a message of its own.
            let merged = results.added == 0 && compact::merges(&self.messages, cut);
            if self.can_delegate {
                reattach_state(&mut messages, &mut spans, &self.state);
            }
            crate::plan::reattach(&mut messages, &mut spans, lock(&self.plan).as_ref());
            if self.scopes.enabled() {
                crate::scope_eject::reattach_index(&mut messages, &mut spans, self.scopes.index());
            }
            let after = self
                .measure_for(target, &messages, &spans, &tools, scale)
                .await?;
            let after_tokens = after.total();
            if after_tokens <= budget {
                let summarised_messages = u32::try_from(cut - 1).unwrap_or(u32::MAX);
                let in_view = self.references_in_view();
                self.messages = messages;
                self.spans = spans;
                // The tags were by message index, which the rebuild moved.
                self.scopes.rebuilt(cut, merged, &results);
                self.last_reported = None;
                self.last_call = None;
                // The earlier `tool_search` results are gone: parameters are advised again.
                self.forget_schemas();
                self.emit(SessionEvent::ContextCompacted {
                    model: target.spec.clone(),
                    before_tokens,
                    after_tokens,
                    summarised_messages,
                    budget,
                    context_window: Some(window),
                    method: after.method,
                    summary_model: summary_model.clone(),
                    // A resumed session may load a skill again that was left out.
                    kept_context: !references.dropped_skill,
                });
                self.give_up(&references, &in_view);
                return Ok(ContextFit {
                    tokens: after_tokens,
                    context_window: Some(window),
                    budget: Some(budget),
                    method: after.method,
                    compaction: Some(Compaction {
                        before_tokens,
                        after_tokens,
                        summarised_messages,
                        summary_model,
                    }),
                });
            }
            // What the summary took: its message, less the kept message it went into.
            let host = if merged {
                before.messages[cut]
            } else {
                compact::MESSAGE_FORMATTING
            };
            let summary_tokens = after.messages[1]
                .saturating_sub(host)
                .saturating_sub(references.tokens())
                .saturating_sub(estimate_tokens(&after_summary));
            let others = after_tokens.saturating_sub(summary_tokens);
            if others + useful <= budget {
                // A shorter summary is enough.
                summary = compact::shorten(&summary, budget - others, summary_tokens);
                continue;
            }
            // Keep fewer recent messages, summarising the ones no longer kept.
            let tail: u64 = before.messages[cut..].iter().sum();
            let excess = others + useful - budget;
            let next = compact::choose_cut(
                &self.messages,
                &before,
                tail.saturating_sub(excess),
                keep_from,
            );
            let next = if next > cut {
                next
            } else {
                match compact::next_cut(&self.messages, cut) {
                    Some(next) => next,
                    None => break,
                }
            };
            cut = next;
            (summary, summary_model) = self.summarise(target, cut, allowance, bounded).await?;
        }
        Err(SwitchError::NoFit {
            model: target.spec.clone(),
            budget,
        })
    }

    /// Summarises the messages before `cut` (after the system prompt) in about `allowance`
    /// tokens. The model that last read the whole conversation writes it (the one switched from,
    /// while a switch's fit is pending); if it cannot be reached, the target model does. Returns the summary and the model's spec.
    /// `bounded`: the call counts toward the summary calls one turn may make
    /// ([`compact::ladder::MAX_SUMMARY_CALLS`]), and is not made once they are used up.
    pub(super) async fn summarise(
        &self,
        target: &ResolvedModel,
        cut: usize,
        allowance: u64,
        bounded: bool,
    ) -> Result<(String, String), SwitchError> {
        let request = compact::summary_request(&self.messages[1..cut], allowance * 3 / 4);
        // After a switch, the model the conversation was last read by.
        let first = self.previous.as_ref().unwrap_or(&self.model);
        let mut candidates = vec![first];
        if target.spec != first.spec {
            candidates.push(target);
        }
        let mut failures = Vec::new();
        // Once this agent is on a local model its conversation stays on this machine: the hosted
        // model that read it before the switch is not asked.
        let on = |model: &ResolvedModel, wanted| {
            crate::model::is_in(&self.shared.catalog, model, wanted)
        };
        if on(&self.model, imperium_config::Location::Local) {
            candidates.retain(|model| !on(model, imperium_config::Location::Cloud));
        }
        if candidates.is_empty() {
            candidates.push(&self.model);
        }
        for model in candidates {
            // A conversation holding labelled (secret) data is never read by a hosted model,
            // to summarise it included.
            if self.labelled != 0 && !model.local {
                failures.push(format!(
                    "{}: the conversation holds labelled (secret) data, which is never sent to \
                     a hosted model",
                    model.spec
                ));
                continue;
            }
            if bounded {
                let calls = self.summary_calls.load(Ordering::SeqCst);
                if calls >= compact::ladder::MAX_SUMMARY_CALLS {
                    failures.push(format!(
                        "{}: not asked, this turn made its {calls} summary calls already",
                        model.spec
                    ));
                    break;
                }
                self.summary_calls.fetch_add(1, Ordering::SeqCst);
            }
            match self.complete_summary(model, &request).await? {
                Ok(summary) => return Ok((summary, model.spec.clone())),
                Err(error) => failures.push(format!("{}: {error}", model.spec)),
            }
        }
        if first.spec != self.model.spec && !first.local && self.model.local {
            failures.push(format!(
                "{} was not asked, as the session is local now; to have it summarise, switch \
                 back to it and compact, then switch again, or start a new session",
                first.spec
            ));
        }
        Err(SwitchError::Summary(failures.join("; ")))
    }

    /// One summary call: `request` to `model`, with no tools; a local model writes it without
    /// thinking first and under [`MAX_LOCAL_SUMMARY_REPLY`]. The summary, or why there is none (a
    /// budget stop, an unreachable model, a failed call, an empty reply, or a call that took
    /// longer than `harness.summary_timeout_s` and was ended). The call counts toward budgets like any other. Fails only when the user
    /// stops the session.
    pub(super) async fn complete_summary(
        &self,
        model: &ResolvedModel,
        request: &[ChatMessage],
    ) -> Result<Result<String, String>, SwitchError> {
        if let Some(message) = self.budget_stop_for(&model.spec).await {
            return Ok(Err(message));
        }
        let holder = self.holder();
        let ticket = match self
            .until_stopped(self.client_for(model, &holder, None, false))
            .await?
        {
            Ok(ticket) => ticket,
            Err(error) => return Ok(Err(error.to_string())),
        };
        let mut ignore = |_: StreamDelta<'_>| {};
        let seam = crate::thinking::side_call(model.local);
        // The summary's length is asked for in its prompt; an endpoint's reply is not capped.
        let max_tokens = if model.local {
            Some(ticket.max_tokens().map_or(MAX_LOCAL_SUMMARY_REPLY, |room| {
                room.min(MAX_LOCAL_SUMMARY_REPLY)
            }))
        } else {
            ticket.max_tokens()
        };
        let started = Instant::now();
        let limit = self.summary_time_limit();
        let completion = self
            .until_stopped(tokio::time::timeout(
                limit,
                ticket.client.stream_seam(
                    ChatRequest {
                        model: &model.model,
                        messages: request,
                        tools: &[],
                        slot: ticket.slot(),
                        max_tokens,
                        // A summary needs no deliberation: a local model that can reason is asked
                        // for the least, which also reaches one with no switch for its thinking.
                        effort: (model.local && model.reasons(self.shared.local.as_deref()))
                            .then_some(Effort::Low),
                    },
                    &seam,
                    &mut ignore,
                ),
            ))
            .await;
        drop(ticket);
        // Ended at its time limit: the caller goes on without this summary.
        let Ok(completion) = completion? else {
            return Ok(Err(format!(
                "the summary took longer than {} seconds and was ended \
                 (harness.summary_timeout_s)",
                limit.as_secs()
            )));
        };
        let completion = completion.map(|sent| sent.completion);
        if let Err(error) = &completion {
            self.book_failed_call(error, &model.spec);
        }
        // The summary was a paid call: it counts toward budgets like any other.
        if let Ok(done) = &completion
            && let Some(usage) = &done.usage
        {
            self.emit(SessionEvent::ModelCallCompleted {
                model: model.spec.clone(),
                usage: token_usage(usage),
                duration_ms: millis(started.elapsed()),
                queue_wait_ms: None,
                time_to_first_token_ms: None,
                tokens_per_sec: None,
                cost_usd: usage.cost(model.pricing.as_ref()),
                cost_currency: currency_of(usage),
            });
        }
        Ok(match completion {
            Ok(completion) if !completion.text.trim().is_empty() => {
                Ok(completion.text.trim().to_string())
            }
            Ok(_) => Err("wrote no summary".to_string()),
            Err(error) => Err(error.to_string()),
        })
    }

    /// How long one summary call may take (`harness.summary_timeout_s`, within its bounds).
    fn summary_time_limit(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.shared
                .harness
                .summary_timeout_s
                .clamp(1, MAX_SUMMARY_SECONDS),
        )
    }

    /// Measures `messages` as `model` would read them.
    pub(super) async fn measure_for(
        &self,
        model: &ResolvedModel,
        messages: &[ChatMessage],
        spans: &HashMap<usize, Spans>,
        tools: &[(Category, String)],
        scale: Option<f64>,
    ) -> Result<Measured, SwitchError> {
        let ticket = self
            .until_stopped(self.client_for(model, &self.holder(), None, false))
            .await?
            .map_err(SwitchError::Unavailable)?;
        let request = Request {
            messages,
            spans,
            tools,
        };
        self.until_stopped(self.shared.tokens.measure(
            ticket.client.as_ref(),
            model,
            &request,
            scale,
        ))
        .await
    }

    /// Runs `work` (a model call or load that may never return) until the user stops the
    /// session, which ends it with [`SwitchError::Summary`] ("stopped"): the compaction or fit
    /// fails, the switch stays pending, and the turn is dropped cleanly.
    async fn until_stopped<T>(
        &self,
        work: impl std::future::Future<Output = T>,
    ) -> Result<T, SwitchError> {
        let mut stop = self.shared.controls.stop_signal();
        tokio::select! {
            // The stop first: work that comes up after it is not begun.
            biased;
            Ok(_) = stop.wait_for(|stopped| *stopped) => Err(SwitchError::Summary("stopped".into())),
            output = work => Ok(output),
        }
    }

    /// How far the heuristic was off on the latest call that reported its prompt size: the
    /// reported size over the estimate, within reason.
    pub(super) fn calibration(&self, tools: &[(Category, String)]) -> Option<f64> {
        let (count, prompt_tokens) = self.last_reported?;
        let request = Request {
            messages: self.messages.get(..count)?,
            spans: &self.spans,
            tools,
        };
        let estimate = request.estimate();
        (estimate > 0).then(|| (prompt_tokens as f64 / estimate as f64).clamp(0.5, 3.0))
    }
}

/// The last reported prompt size after `freed` tokens of results became stubs: the messages it
/// covers keep their positions, so it stays valid, less what was freed. None stays None.
pub(super) fn reported_after_trim(
    reported: Option<(usize, u64)>,
    freed: u64,
) -> Option<(usize, u64)> {
    reported.map(|(covered, prompt)| (covered, prompt.saturating_sub(freed)))
}

/// The most tokens a local model may write for one summary: the longest summary asked for
/// ([`compact::MAX_SUMMARY_TOKENS`]) and as much again, for a model that thinks although it was
/// asked not to.
pub(crate) const MAX_LOCAL_SUMMARY_REPLY: u32 = 4_096;

/// The longest `harness.summary_timeout_s` may make one summary call wait, in seconds.
const MAX_SUMMARY_SECONDS: u64 = 3_600;

/// Share of the model's window, in percent, that required workflow context may take; the rest
/// of what the workflow names is suggested.
const CONTEXT_SHARE_PERCENT: u64 = 25;

/// The tokens of required workflow context a session may be made to load: a share of its
/// window ([`CONTEXT_SHARE_PERCENT`]).
fn context_budget(window: u64) -> u32 {
    u32::try_from(window * CONTEXT_SHARE_PERCENT / 100).unwrap_or(u32::MAX)
}

/// [`context_budget`], raised to the short core of rules (`core` tokens, 0 without one) where
/// that share is smaller, so the safety rules are never what a small window gives up. (A window
/// the core would take more than half of starts no turn.)
fn required_budget(window: u64, core: u32) -> u32 {
    context_budget(window).max(core)
}

/// The notice for a manifest that was cut to fit, or had stale entries left out.
fn manifest_notice(manifest: &imperium_workflow::LoadManifest, window: u64) -> String {
    let mut parts = Vec::new();
    if !manifest.demoted.is_empty() {
        parts.push(format!(
            "required context over {CONTEXT_SHARE_PERCENT}% of the {window}-token window is only suggested: {}",
            manifest.demoted.join(", ")
        ));
    }
    if !manifest.skipped.is_empty() {
        parts.push(format!(
            "not found in the workflow pack, so skipped: {}",
            manifest.skipped.join(", ")
        ));
    }
    format!("Workflow context: {}", parts.join("; "))
}

#[cfg(test)]
mod trim_tests {
    use super::reported_after_trim;

    #[test]
    fn a_trim_lowers_the_reported_size_by_what_it_freed_instead_of_dropping_it() {
        assert_eq!(
            reported_after_trim(Some((12, 9_000)), 2_500),
            Some((12, 6_500))
        );
        assert_eq!(reported_after_trim(Some((12, 1_000)), 2_500), Some((12, 0)));
        assert_eq!(reported_after_trim(None, 2_500), None);
    }

    #[test]
    fn a_small_window_still_requires_the_whole_core() {
        assert_eq!(super::required_budget(43_008, 4_000), 10_752);
        assert_eq!(super::required_budget(12_000, 4_000), 4_000);
        // Without a core nothing changes.
        assert_eq!(super::required_budget(12_000, 0), 3_000);
    }

    #[test]
    fn the_manifest_notice_is_one_sentence_per_part() {
        let manifest = imperium_workflow::LoadManifest {
            demoted: vec!["a.md".into(), "b.md".into()],
            skipped: vec!["gone.md".into()],
            ..Default::default()
        };
        assert_eq!(
            super::manifest_notice(&manifest, 8_192),
            "Workflow context: required context over 25% of the 8192-token window is only suggested: a.md, b.md; not found in the workflow pack, so skipped: gone.md"
        );
    }
}
