//! Safe points of a turn: steering messages, pausing, stopping and waiting for the machine.

use super::*;

impl Agent {
    /// Adds the steering messages that arrived since the last model call to the conversation,
    /// as user messages marked as steering. Called only between complete tool rounds, so tool
    /// calls and their results stay together. For the root, the subagents it was running pause
    /// for the message first; the first message carries their status, so the root decides
    /// whether to resume, re-brief, or cancel them.
    pub(in crate::agent) async fn take_steering(&mut self, interrupted_model: bool) {
        // A message steered from a labelled conversation labels this agent.
        self.labelled |= self.shared.labels_of(&self.id);
        let steering = self.inbox.take_steering();
        if steering.is_empty() {
            return;
        }
        let stopped = if self.can_delegate {
            self.collect_paused().await
        } else {
            Vec::new()
        };
        if self.can_delegate {
            self.ensure_resident().await;
        }
        let paused: Vec<String> = stopped
            .iter()
            .filter(|report| report.paused)
            .map(|report| report.task_id.clone())
            .collect();
        let status = self.with_reports(self.stopped_status(&stopped), &stopped);
        for (index, message) in steering.into_iter().enumerate() {
            let text = steering_text(&message.text);
            let author = self.author(message.user_typed);
            if message.user_typed {
                self.shared.controls.hosted.typed(&message.text);
            }
            let with_status = index == 0 && !stopped.is_empty();
            let listed = if with_status {
                paused.clone()
            } else {
                Vec::new()
            };
            self.note_message(Some(&message.id), &message.text);
            let rendered = self.render_attachments(&message.attachments).await;
            self.emit(SessionEvent::Steered {
                id: message.id,
                text: message.text,
                paused: listed,
                attachments: message.attachments,
                interrupted_model: (index == 0 && interrupted_model).then_some(true),
                user_typed: Some(message.user_typed),
            });
            let mut parts = Vec::new();
            if !rendered.text.is_empty() {
                parts.push((Category::Attachments, self.defang_incoming(rendered.text)));
            }
            parts.push((author, self.defang_incoming(text)));
            if with_status {
                // The engine's words and the subagents' reports, not the user's.
                parts.push((Category::Notice, self.defang_incoming(status.clone())));
            }
            let (content, spans) = join_parts(parts);
            self.spans.insert(self.messages.len(), spans);
            self.messages.push(ChatMessage::User {
                content,
                images: rendered.images,
            });
        }
        self.keep_progress(false);
    }

    /// Waits for the subagents this agent spawned or resumed to pause for a steering message
    /// (each at its next safe point: an in-flight tool call finishes, an in-flight model
    /// request is cancelled) and collects them. One that finished meanwhile is collected with
    /// its report, so nothing is lost.
    pub(in crate::agent) async fn collect_paused(&mut self) -> Vec<TaskReport> {
        let mut ids: Vec<String> = self
            .tasks
            .keys()
            .filter(|id| self.pausable_tasks.contains(*id))
            .cloned()
            .collect();
        if ids.is_empty() {
            return Vec::new();
        }
        ids.sort_by_key(|id| task_number(id));
        // Asleep while they stop: the local runtime may swap this agent's model out meanwhile.
        let _waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let mut reports = Vec::new();
        for id in ids {
            self.pausable_tasks.remove(&id);
            let Some(handle) = self.tasks.remove(&id) else {
                continue;
            };
            reports.push(match handle.await {
                Ok(report) => report,
                Err(error) => TaskReport {
                    task_id: id,
                    model: String::new(),
                    ok: false,
                    paused: false,
                    report: format!("the subagent crashed: {error}"),
                    unfinished: false,
                    transcript: String::new(),
                    budget_stopped: false,
                },
            });
        }
        reports
    }

    /// Makes sure the agent is ready to work again after waiting (on subagents, or a stopped
    /// session): when the local runtime saved its context and freed its cells meanwhile, its
    /// model is loaded and its context restored now, as the user's work, ahead of idle
    /// subagents, rather than at its next call. A hosted model keeps no state between calls.
    pub(in crate::agent) async fn ensure_resident(&self) {
        // A fork's slot is restored by its next call, at the session's own priority (a
        // background session's fork does not jump the user's calls); resuming it here would
        // be the user's.
        if self.fork.is_some() {
            return;
        }
        let Some(local) = self.local_models() else {
            return;
        };
        let holder = self.holder();
        if !local.suspended(&holder) {
            return;
        }
        // The runtime loads the model if needed and restores the context into the slot this
        // agent gets, reporting it as a resume, and leaves the slot this agent's.
        if let Err(error) = local.resume(&self.model.model, &holder).await {
            tracing::debug!(%holder, %error, "could not restore the agent's context ahead of its call");
        }
    }

    /// While the user has the session stopped: waits here, at a safe point, holding no
    /// local-model slot (asleep to the runtime, which may swap the model out and save the slot),
    /// then takes the model back and goes on.
    pub(in crate::agent) async fn hold_while_stopped(
        &self,
        attached: &mut Option<LocalPresence>,
        holder: &str,
    ) {
        if !self.shared.controls.is_stopped() {
            return;
        }
        *attached = None;
        // The root's turn is kept, to go on if the daemon restarts meanwhile.
        let keeps = self.id == ROOT_AGENT && self.fork.is_none();
        if keeps {
            self.keep_turn(&self.messages);
        }
        let asleep = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, holder));
        // Stopped for who knows how long: its context is saved and its cells freed at once, so
        // other sessions use the GPU meanwhile.
        if let Some(local) = self.local_models() {
            local.suspend(&self.model.model, holder).await;
        }
        // A cancel ends the wait as a resume does: the turn then ends instead of going on.
        tokio::select! {
            () = self.shared.controls.until_resumed(&self.id) => {}
            () = self.cancelled() => {}
        }
        if keeps {
            self.shared.drop_held_turn();
        }
        drop(asleep);
        if self.cancel_asked().is_some() {
            return;
        }
        *attached = self
            .local_models()
            .map(|local| local.attach(&self.model.model, holder));
        // Resumed: its context comes back before it goes on.
        self.ensure_resident().await;
    }

    /// Keeps the root's turn as `messages`, unless it runs under a limit that would not survive a
    /// restart: a skill's tool limit, or a cap that holds for this turn only. A session capped for
    /// its whole life is capped again when it comes back, so its turn is kept.
    fn keep_turn(&self, messages: &[ChatMessage]) {
        let permissions = self.workspace.permissions();
        let capped_turn = permissions.is_capped() && !permissions.is_standing();
        // A turn that is being cancelled is not held either: it ends.
        if capped_turn
            || self.shared.skill_limits.is_limited(&self.id)
            || self.cancel_asked().is_some()
            || self.shared.controls.turn_abandoned()
        {
            self.shared.drop_held_turn();
        } else {
            self.shared
                .keep_held_turn(messages, &self.spans, self.gate_record());
        }
    }

    /// Puts the root's running turn on disk as it stands, so a daemon restart goes on from here
    /// instead of losing the turn: called when the turn's message has joined the conversation,
    /// before every model request (so after a compaction, a trim, an ejection or steering),
    /// before the calls of an answer run and after each of their results. Content that is
    /// already on disk is not written again. Only a turn of the root's native loop is kept, and
    /// under the rule a stopped turn is kept by ([`Self::keep_turn`]): not one that runs under a
    /// limit a restart would lift.
    pub(in crate::agent) fn keep_progress(&self, interrupted_model: bool) {
        if self.id != ROOT_AGENT || self.fork.is_some() || !self.shared.keeps_running_turn() {
            return;
        }
        if self.turn_outlives_restart() {
            self.shared
                .keep_running_turn(
                    &self.messages,
                    &self.spans,
                    self.gate_record(),
                    interrupted_model,
                );
        } else {
            self.shared.drop_running_turn();
        }
    }

    /// Whether the root's running turn may go on after a daemon restart. Not one that runs under
    /// a limit the restart would lift: a skill's tool limit, a cap that holds for this turn only,
    /// or limits the daemon keeps in memory alone and says so by turning the keeping off (a
    /// read-only review, a session being archived). Nor one that is being cancelled: it has ended
    /// for whoever asked, also when the daemon goes down before it has.
    fn turn_outlives_restart(&self) -> bool {
        let permissions = self.workspace.permissions();
        let capped_turn = permissions.is_capped() && !permissions.is_standing();
        !capped_turn
            && !self.shared.skill_limits.is_limited(&self.id)
            && self.shared.controls.keeps_turns()
            && !self.shared.controls.turn_abandoned()
            && self.cancel_asked().is_none()
    }

    /// [`Self::hold_while_stopped`] for a call the stop caught waiting for approval: waits for the
    /// resume, asleep to the local runtime (which may swap the model out and save the slot). The
    /// root's turn is kept here too. Its round has calls without a result, so the kept copy tells
    /// the model they did not finish: after a restart nothing runs on an earlier approval request,
    /// and a call the model makes again is asked again. Calls outside a native turn (a Ratio
    /// turn's, the bridge's) leave no such round, and nothing is kept for them.
    pub(in crate::agent) async fn hold_call_while_stopped(&self) {
        self.hold_round(CALL_CUT_OFF).await;
    }

    /// Waits while the user has the session stopped, between the calls of one answer, as
    /// [`Self::hold_call_while_stopped`] does: no call that has no result yet was started.
    pub(in crate::agent) async fn wait_while_stopped(&self) {
        if self.shared.controls.is_stopped() {
            self.hold_round(CALL_NOT_REACHED).await;
        }
    }

    /// Waits for the resume in the middle of a round, whose first call without a result is told
    /// of with `first` in the copy of the turn that is kept.
    async fn hold_round(&self, first: &str) {
        let round = (self.id == ROOT_AGENT && self.fork.is_none())
            .then(|| close_round(&self.messages, first))
            .flatten();
        if let Some(messages) = &round {
            self.keep_turn(messages);
        }
        let _asleep = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        tokio::select! {
            () = self.shared.controls.until_resumed(&self.id) => {}
            () = self.cancelled() => {}
        }
        if round.is_some() {
            self.shared.drop_held_turn();
        }
    }

    /// Ends a turn early for a pause: the conversation is saved as it stands (every tool call
    /// has its result), and the outcome says how far the turn got.
    pub(in crate::agent) fn pause_turn(
        &self,
        usage: Usage,
        calls: u32,
        reply: &str,
    ) -> TurnOutcome {
        self.checkpoint();
        let text = if reply.trim().is_empty() {
            format!("Paused after {calls} model calls in its current turn, before it replied.")
        } else {
            format!(
                "Paused after {calls} model calls in its current turn. Its latest words: {}",
                truncate(reply, 600)
            )
        };
        TurnOutcome {
            text,
            ok: false,
            paused: true,
            unfinished: false,
            cost_usd: self.turn_cost.total(self.cost(&usage)),
            usage,
        }
    }

    /// For a background session: waits, before the next model call, while the machine is busy
    /// or saturated. The call in flight has finished and the next one has not asked for a
    /// slot, so the wait holds none and spends no tokens; it ends when the machine is quiet or
    /// a person runs the session now. While it waits it is not attached to its model, so a
    /// model the user asks for can swap that one out without waiting for this agent.
    pub(in crate::agent) async fn yield_to_user(
        &self,
        attached: &mut Option<LocalPresence>,
        holder: &str,
    ) {
        let controls = &self.shared.controls;
        let unattended = !controls.turn_priority().is_user();
        let load = match (&self.shared.background, controls.unattended_turns()) {
            (Some(background), _) => std::sync::Arc::clone(&background.load),
            (None, Some(host)) if unattended => host.load(),
            _ => return,
        };
        let run_now = controls.run_now();
        if run_now.released() || load.level() == Load::Quiet {
            return;
        }
        self.emit(SessionEvent::Paused {
            until_unix_ms: 0,
            reason: format!(
                "the machine is {}; waiting for it to be quiet",
                load.level().label()
            ),
            cause: PauseCause::Load,
        });
        *attached = None;
        // A cancelled turn does not wait for a quiet machine: it ends at the safe point.
        tokio::select! {
            _ = crate::wait_for_quiet(&*load, run_now, None) => {}
            // The user came to wait for this turn.
            () = controls.raised(), if unattended => {}
            () = self.cancelled() => {}
        }
        *attached = self
            .local_models()
            .map(|local| local.attach(&self.model.model, holder));
        self.emit(SessionEvent::Resumed {});
    }
}

/// What the model is told of the call that waited for approval when the daemon went down.
const CALL_CUT_OFF: &str = "This call did not finish: the session was stopped while it waited for \
                            the user's approval, and the daemon was restarted. It was not \
                            approved. If it ran a program, the steps the program had finished stay \
                            done. Make the call again if it is still needed.";

/// What the model is told of the calls after it.
const CALL_NOT_REACHED: &str = "This call did not run: the daemon was restarted before its turn \
                                came. Make it again if it is still needed.";

/// `messages` with a result for every call of its last round that has none: `first` for the first
/// of them, and that they never started for the others. `None` when the conversation does not end in
/// such a round.
fn close_round(messages: &[ChatMessage], first: &str) -> Option<Vec<ChatMessage>> {
    let results = messages
        .iter()
        .rev()
        .take_while(|message| matches!(message, ChatMessage::Tool { .. }))
        .count();
    let ChatMessage::Assistant { tool_calls, .. } =
        messages.get(messages.len().checked_sub(results + 1)?)?
    else {
        return None;
    };
    let open = tool_calls.get(results..).filter(|open| !open.is_empty())?;
    let texts = std::iter::once(first).chain(std::iter::repeat(CALL_NOT_REACHED));
    let closed = open
        .iter()
        .zip(texts)
        .map(|(call, text)| ChatMessage::Tool {
            tool_call_id: call.id.clone(),
            content: text.to_owned(),
        });
    Some(messages.iter().cloned().chain(closed).collect())
}
