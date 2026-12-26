//! The root agent's turns: what the loop does while idle, and each turn from its message to the
//! recording of what it changed.

use super::*;

/// What the session's loop reads of its configuration once the shared state is built.
pub(super) struct LoopSettings {
    pub(super) id: String,
    pub(super) model: Option<ResolvedModel>,
    pub(super) journal_path: PathBuf,
    pub(super) resume: bool,
    pub(super) auto_compact: bool,
    pub(super) checkpoints: Option<Arc<dyn crate::TurnCheckpoints>>,
}

/// What the loop does next after looking for work while idle.
pub(super) enum Next {
    /// A message to run a turn for.
    Message(QueuedMessage),
    /// The stopped turn kept across the restart goes on: the session is resumed.
    Held,
    /// Look again: a command was served, or the session was stopped or resumed meanwhile.
    Again,
    /// The session ends, for this reason.
    End(&'static str),
}

/// How the fitting of the conversation before a turn ended.
pub(super) enum Fit {
    /// The turn goes on.
    Go,
    /// The message could not be taken: the turn failed and the loop looks again.
    Skip,
    /// The session must end.
    Stop,
}

/// What the loop works with between turns.
pub(super) struct Loop<'a> {
    pub(super) shared: &'a Arc<Shared>,
    pub(super) bridge: &'a Arc<BridgeResults>,
    pub(super) commands: &'a mut mpsc::UnboundedReceiver<Command>,
    pub(super) model: &'a Mutex<Option<String>>,
    pub(super) settings: &'a LoopSettings,
    pub(super) messages_path: PathBuf,
}

impl Loop<'_> {
    /// Looks for the next message while idle: one that waited for the last turn, else one that
    /// arrives, serving the other commands that arrive meanwhile.
    pub(super) async fn next_message(
        &mut self,
        root: &mut Agent,
        queue: &crate::queue::Inbox,
        stop: &mut tokio::sync::watch::Receiver<bool>,
        held: bool,
    ) -> Next {
        // Messages that waited for the last turn run first, in order; while the user has the
        // session stopped they keep waiting, and new ones join them.
        let stopped = *stop.borrow_and_update();
        // Before any turn starts: a steady queue must not put a changed model off.
        self.apply_next_model(root);
        // It goes before every waiting message.
        if held && !stopped {
            return Next::Held;
        }
        let next = if stopped { None } else { queue.pop() };
        if let Some(message) = next {
            return Next::Message(message);
        }
        let command = tokio::select! {
            // Stopped or resumed while waiting here: look again, so a message that arrives
            // after a stop waits for the resume instead of starting a turn.
            _ = stop.changed() => return Next::Again,
            command = self.commands.recv() => command,
        };
        match command {
            // `stopped` was read before the wait: a stop that came in during it (and
            // raced this message in the select) counts too.
            Some(Command::Message(message)) if stopped || *stop.borrow() => {
                self.shared.inboxes.queue_for_root(message);
                Next::Again
            }
            Some(Command::Message(message)) => {
                // It may have been chosen while this waited.
                self.apply_next_model(root);
                Next::Message(message)
            }
            Some(command) => self.serve_idle(root, command).await,
            None => Next::End("closed"),
        }
    }

    /// Serves one command that arrives between turns.
    pub(super) async fn serve_idle(&mut self, root: &mut Agent, command: Command) -> Next {
        let shared = self.shared;
        match command {
            // Subagents still running after their parent's turn may be waiting for this.
            Command::Respond {
                request_id,
                decision,
            } => respond(shared, request_id, decision),
            // Between turns: the switch applies from the next one, which loads the model
            // and fits the conversation to it; nothing is loaded now.
            Command::SetHarness { harness, reply } => {
                *lock(&shared.ratio_harness) = harness;
                let _ = reply.send(Ok(()));
            }
            Command::SetModel {
                model: target,
                reply,
            } => {
                let _ = reply.send(Ok(self.select_model(root, *target)));
            }
            Command::ApplyNextModel => self.apply_next_model(root),
            Command::Compact { reply } => return self.compact_now(root, reply).await,
            Command::Answer {
                request_id,
                answers,
            } => shared.questions.resolve(request_id, answers),
            // A tool call from the MCP bridge: it runs here, between turns.
            Command::RunTool(run) => {
                if !run_bridged_calls(root, shared, self.bridge, self.commands, run).await {
                    return Next::End("closed");
                }
            }
            Command::Message(message) => shared.inboxes.queue_for_root(message),
        }
        Next::Again
    }

    /// Switches the root agent to `target` from its next turn.
    fn select_model(&self, root: &mut Agent, target: ResolvedModel) -> ContextFit {
        let fit = root.select_model(target);
        *lock(self.model) = Some(root.model().spec.clone());
        *lock(&self.shared.root_model) = Some(root.model().clone());
        fit
    }

    /// Takes the model waiting for the turn boundary, if one is.
    fn apply_next_model(&self, root: &mut Agent) {
        let Some((target, applied)) = self.shared.controls.take_next_model() else {
            return;
        };
        if target.spec != root.model().spec {
            self.select_model(root, target);
        }
        // Nobody may be waiting to hear of it.
        let _ = applied.send(());
    }

    /// Compacts the conversation on request, answering the commands that arrive meanwhile (a
    /// switch is refused as busy); Stop ends a summary that never comes.
    pub(super) async fn compact_now(&mut self, root: &mut Agent, reply: FitReply) -> Next {
        let mut compacting_open = true;
        let Ok(result) = busy_wait(
            root.compact_now(),
            self.shared,
            self.bridge,
            self.commands,
            &mut compacting_open,
        )
        .await
        else {
            return Next::End("stopped");
        };
        if result.is_ok() {
            self.save(root, true);
        }
        let _ = reply.send(result);
        Next::Again
    }

    /// Saves the root's conversation.
    pub(super) fn save(&self, root: &Agent, compacted: bool) {
        save_messages(
            self.shared,
            &self.settings.journal_path,
            &self.messages_path,
            root.messages(),
            root.spans(),
            compacted,
        );
    }

    /// Runs one turn for `message`. `Err` is the reason the session must end.
    pub(super) async fn take_turn(
        &mut self,
        root: &mut Agent,
        message: QueuedMessage,
    ) -> Result<(), &'static str> {
        let shared = self.shared;
        let (message_id, text, attachments, user_typed) = (
            message.id,
            message.text,
            message.attachments,
            message.user_typed,
        );
        // From here until the message's turn ends (or is given up on), the message it answers can
        // be told: a message taken off the queue is never out of sight.
        shared.controls.set_turn_message(Some(message_id));
        root.set_turn_author(user_typed);
        // Until the turn itself runs, the session is just as busy: whatever the steps before it
        // await (hooks, loading the model, compacting for it) must not leave commands unanswered.
        let mut handles_open = true;
        let Ok(prepared) = busy_wait(
            shared.prepare_prompt(text, user_typed),
            shared,
            self.bridge,
            self.commands,
            &mut handles_open,
        )
        .await
        else {
            return Err("stopped");
        };
        let Some(text) = prepared else {
            shared.controls.set_turn_message(None);
            if let Some(event) = shared.controls.turn_dropped() {
                shared.emitter.emit_raw(ROOT_AGENT, event);
            }
            return Ok(());
        };
        // A task's rejections are counted within one root turn (escalation).
        shared.escalation.begin_turn();
        shared.observe_in(
            &shared.workspace,
            HookEvent::TurnStart,
            None,
            json!({"session_id": self.settings.id, "prompt": text, "harness": harness_name(shared)}),
        );
        match self
            .fit_conversation(root, &text, &attachments, &mut handles_open)
            .await
        {
            Fit::Go => {}
            Fit::Skip => return Ok(()),
            Fit::Stop => return Err("stopped"),
        }
        self.run_turn(root, text, attachments, &mut handles_open)
            .await?;
        if !handles_open {
            return Err("closed");
        }
        Ok(())
    }

    /// Fits the conversation to the model before the turn's message is added: the first turn on
    /// a model switched to measures it (loading a local model) and compacts if it does not fit;
    /// otherwise, over the budget, older turns are summarised.
    pub(super) async fn fit_conversation(
        &mut self,
        root: &mut Agent,
        text: &str,
        attachments: &[Attachment],
        handles_open: &mut bool,
    ) -> Fit {
        let shared = self.shared;
        if root.fit_pending() {
            // The first turn on a model switched to: measure the conversation with it (loading
            // a local model) and compact it if it does not fit, before the message is added.
            let Ok(settled) = busy_wait(
                root.settle_model(),
                shared,
                self.bridge,
                self.commands,
                handles_open,
            )
            .await
            else {
                return Fit::Stop;
            };
            match settled {
                Ok(Some(fit)) if fit.compaction.is_some() => self.save(root, true),
                Ok(_) => {}
                Err(error) => {
                    let spec = root.model().spec.clone();
                    shared.emitter.emit(
                        ROOT_AGENT,
                        SessionEvent::TurnStarted {
                            text: text.to_owned(),
                            attachments: attachments.to_vec(),
                        },
                    );
                    shared.emitter.emit(
                        ROOT_AGENT,
                        SessionEvent::TurnFailed {
                            message: format!(
                                "{spec} could not take this message: {error}. Send it again, \
                                 or pick another model."
                            ),
                            stopped: None,
                            reason: None,
                        },
                    );
                    shared.controls.set_turn_message(None);
                    return Fit::Skip;
                }
            }
        } else if self.settings.auto_compact {
            // Over the budget, older turns are summarised before the new message is added.
            let Ok(fitted) = busy_wait(
                root.fit_current(),
                shared,
                self.bridge,
                self.commands,
                handles_open,
            )
            .await
            else {
                return Fit::Stop;
            };
            match fitted {
                Ok(fit) if fit.compaction.is_some() => self.save(root, true),
                Ok(_) => {}
                Err(error) => shared.emitter.emit(
                    ROOT_AGENT,
                    SessionEvent::Notice {
                        message: format!("The conversation could not be compacted: {error}"),
                    },
                ),
            }
        }
        Fit::Go
    }

    /// Runs the turn, answering the commands that arrive meanwhile, then saves the conversation
    /// and records what the turn changed. `Err` is the reason the session must end.
    pub(super) async fn run_turn(
        &mut self,
        root: &mut Agent,
        text: String,
        attachments: Vec<Attachment>,
        handles_open: &mut bool,
    ) -> Result<(), &'static str> {
        let shared = self.shared;
        shared.activity.reset();
        let checkpoints = self.settings.checkpoints.clone();
        let snapshot = checkpoints
            .clone()
            .map(|checkpoints| shared.snapshot_in_background(checkpoints, text.clone()));
        let recalled = shared.recall(&text);
        let turn = root.run_turn_with(text, attachments, recalled);
        self.drive(turn, handles_open).await?;
        self.end_turn(root, checkpoints, snapshot).await;
        Ok(())
    }

    /// Finishes the turn a stop held across a daemon restart: its message is already in the
    /// conversation, and its checkpoint was taken when it began.
    pub(super) async fn finish_held_turn(&mut self, root: &mut Agent) -> Result<(), &'static str> {
        let shared = self.shared;
        shared.drop_held_turn();
        shared.activity.reset();
        shared.escalation.begin_turn();
        let mut handles_open = true;
        self.drive(root.continue_turn(), &mut handles_open).await?;
        let checkpoints = self.settings.checkpoints.clone();
        self.end_turn(root, checkpoints, None).await;
        if !handles_open {
            return Err("closed");
        }
        Ok(())
    }

    /// Runs a turn, answering the commands that arrive meanwhile.
    async fn drive<T>(
        &mut self,
        turn: impl std::future::Future<Output = T>,
        handles_open: &mut bool,
    ) -> Result<(), &'static str> {
        busy_wait(turn, self.shared, self.bridge, self.commands, handles_open)
            .await
            .map(drop)
            .map_err(|()| "stopped")
    }

    /// What follows every turn: it is saved and what it changed is recorded.
    async fn end_turn(
        &mut self,
        root: &mut Agent,
        checkpoints: Option<Arc<dyn crate::TurnCheckpoints>>,
        snapshot: Option<tokio::task::JoinHandle<()>>,
    ) {
        let shared = self.shared;
        shared.controls.set_turn_message(None);
        self.save(root, false);
        if let Some(checkpoints) = checkpoints {
            // What the turn changed is found against the files as they were: after they are
            // recorded, even for a turn that ended before the checkpoint was done.
            if let Some(snapshot) = snapshot {
                let _ = snapshot.await;
            }
            let _ = tokio::task::spawn_blocking(move || checkpoints.after_turn()).await;
        }
        shared.observe_in(
            &shared.workspace,
            HookEvent::TurnEnd,
            None,
            json!({"session_id": self.settings.id, "harness": harness_name(shared)}),
        );
    }
}
