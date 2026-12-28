//! The root agent's turns: what the loop does while idle, and each turn from its message to the
//! recording of what it changed.

use super::*;
use imperium_protocol::session::{StopCause, TurnPriority};

/// How long a cancelled turn may take to end by itself: a model request ends at once, a tool call
/// in flight may finish and keep its result. A turn that is still running then is given up where
/// it waits, and every call left open is closed with a result that says so.
pub const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// How many reminders in a row a turn gets over an open request before it ends anyway.
const MAX_REMINDERS: usize = 2;

/// Whether the turn since `began` put something to the user: a question, or a call they declined.
fn left_to_the_user(shared: &Shared, began: usize) -> bool {
    shared.emitter.with_history_since(began, |history, at| {
        history.get(at..).unwrap_or_default().iter().any(|event| {
            event.agent_id == ROOT_AGENT
                && match &event.event {
                    SessionEvent::QuestionsAsked { .. } => true,
                    SessionEvent::Notice { message } => {
                        message.starts_with(crate::agent::DECLINED_NOTICE)
                    }
                    _ => false,
                }
        })
    })
}

/// Resolves at `deadline`; never without one.
async fn at(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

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
    /// A cancel of the running turn arrived while none runs.
    Cancel(StopCause, oneshot::Sender<bool>),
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

/// How long a step before a turn may take until its message is announced as queued.
const ANNOUNCE_AFTER: std::time::Duration = std::time::Duration::from_millis(500);

/// What the loop works with between turns.
pub(super) struct Loop<'a> {
    /// The session was resumed and has run no turn since: the next one is given its open
    /// requests word for word, which no compaction need have put back.
    pub(super) resumed: bool,
    pub(super) shared: &'a Arc<Shared>,
    pub(super) bridge: &'a Arc<BridgeResults>,
    pub(super) commands: &'a mut mpsc::UnboundedReceiver<Command>,
    pub(super) model: &'a Mutex<Option<String>>,
    pub(super) settings: &'a LoopSettings,
    pub(super) messages_path: PathBuf,
    /// Set while the queue is held because the window cannot take the conversation.
    pub(super) latch: Option<Latch>,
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
        // Another session has taken this one's place: it starts no more turns.
        if self.shared.controls.is_replaced() {
            return Next::End("closed");
        }
        let stopped = *stop.borrow_and_update();
        // Before any turn starts: a steady queue must not put a changed model off.
        self.apply_next_model(root);
        // Seen before the look, so a resume or pin that comes after it wakes the wait below.
        let mut retry = self.shared.controls.retry_signal();
        if self
            .latch
            .as_ref()
            .is_some_and(|latch| !latch.holds(self.shared, root))
        {
            self.set_latch(None);
        }
        let blocked = self.latch.is_some()
            || self
                .shared
                .controls
                .queue_held
                .load(std::sync::atomic::Ordering::SeqCst);
        // It goes before every waiting message.
        if held && !stopped && !blocked {
            return Next::Held;
        }
        let next = if stopped || blocked {
            None
        } else {
            queue.pop_for_turn()
        };
        if let Some(message) = next {
            return Next::Message(message);
        }
        let command = tokio::select! {
            // Stopped or resumed while waiting here: look again, so a message that arrives
            // after a stop waits for the resume instead of starting a turn.
            _ = stop.changed() => return Next::Again,
            _ = retry.changed() => return Next::Again,
            command = self.commands.recv() => command,
        };
        if self.shared.controls.is_replaced() {
            return Next::End("closed");
        }
        match command {
            // `stopped` was read before the wait: a stop that came in during it (and
            // raced this message in the select) counts too.
            Some(Command::Message(message)) if blocked || stopped || *stop.borrow() => {
                self.shared.inboxes.queue_for_root(message);
                Next::Again
            }
            Some(Command::Message(message)) => {
                // It leaves the way here for the turn without passing the queue. Named as the
                // turn's first, so a sender never sees it in neither place.
                let controls = &self.shared.controls;
                controls.set_turn_message(Some(message.id.clone()));
                if controls.in_transit().remove(&message.id) == Some(true) {
                    controls.set_turn_message(None);
                    return Next::Again;
                }
                // It may have been chosen while this waited.
                self.apply_next_model(root);
                queue.hold(&message);
                Next::Message(message)
            }
            Some(Command::CancelTurn { cause, reply }) => Next::Cancel(cause, reply),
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
                summarize_with_previous,
                reply,
            } => {
                if let Some(running) = self.shared.hosted_subagent_in_the_way(&target) {
                    let _ = reply.send(Err(SwitchError::HostedSubagent(running)));
                    return Next::Again;
                }
                // The one request to the model switched from, before the switch is journalled.
                // A failure leaves the conversation and the model as they were.
                if summarize_with_previous
                    && !root.model().local
                    && target.local
                    && let Err(error) = root.fit_with(&target, true, None).await
                {
                    let _ = reply.send(Err(error));
                    return Next::Again;
                }
                let _ = reply.send(Ok(self.select_model(root, *target)));
            }
            Command::ApplyNextModel => self.apply_next_model(root),
            Command::Compact { reply } => return self.compact_now(root, reply).await,
            Command::Declassify { reply } => {
                root.declassify();
                let _ = reply.send(Ok(()));
            }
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
            // No turn runs.
            Command::CancelTurn { reply, .. } => {
                let _ = reply.send(false);
            }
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
        if let Some((old, new)) = self.shared.controls.take_next_instructions() {
            root.replace_instructions(&old, &new);
        }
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
        // A compaction on request is no turn: a cancel that came meanwhile had none to end.
        self.shared.controls.end_cancel(false);
        if result.is_ok() {
            self.save(root, true);
        }
        let _ = reply.send(result);
        Next::Again
    }

    /// Holds or releases the queue, and keeps that for a restart.
    pub(super) fn set_latch(&mut self, latch: Option<Latch>) {
        Latch::store(self.shared, latch.as_ref());
        self.latch = latch;
    }

    /// Saves the root's conversation; whether it is on disk.
    pub(super) fn save(&self, root: &Agent, compacted: bool) -> bool {
        save_messages(
            self.shared,
            &self.settings.journal_path,
            &self.messages_path,
            root.messages(),
            root.spans(),
            compacted,
        )
    }

    /// Saves the conversation at a turn's end. The turn's kept copy goes only once that
    /// worked: else it is the only whole one on disk, and a restart takes it.
    fn save_ended_turn(&self, root: &Agent) {
        if self.save(root, false) {
            self.shared.end_running_turn();
        } else {
            self.shared.leave_running_turn();
        }
    }

    /// Runs one turn for `message`. `Err` is the reason the session must end.
    pub(super) async fn take_turn(
        &mut self,
        root: &mut Agent,
        message: QueuedMessage,
    ) -> Result<(), &'static str> {
        let shared = self.shared;
        // Kept whole, to put back if the window cannot take it.
        let waiting = message.clone();
        let (message_id, text, attachments, user_typed) = (
            message.id,
            message.text,
            message.attachments,
            message.user_typed,
        );
        // From here until the message's turn ends (or is given up on), the message it answers can
        // be told: a message taken off the queue is never out of sight.
        shared.controls.set_turn_message(Some(message_id.clone()));
        root.set_turn_author(user_typed);
        if user_typed {
            shared.controls.hosted.typed(&text);
        }
        let user_waits = shared.inboxes.open(ROOT_AGENT).user_waits();
        let priority = if shared.controls.always_unattended() {
            TurnPriority::Unattended
        } else if user_waits {
            TurnPriority::User
        } else {
            message.priority
        };
        shared.controls.set_turn_priority(priority);
        // Dropped on every way out: a scheduled task's turn asks before anything but a read,
        // whatever mode the agent is in, and the mode itself is left as it is.
        let _agent_schedule = waiting
            .sender
            .as_deref()
            .is_some_and(|sender| sender.starts_with(AGENT_SCHEDULE_SENDER))
            .then(|| AgentScheduleTurn::new(shared));
        let offered = shared
            .controls
            .workflow_offers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&message_id)
            // Only a message still marked as typed takes its offer.
            .filter(|_| user_typed);
        root.set_workflow_offer(None);
        // A stopped or cancelled workflow run takes no further message.
        if shared
            .controls
            .workflow
            .get()
            .is_some_and(|run| run.halted())
        {
            self.cancel_unstarted(&text, &attachments);
            return Ok(());
        }
        // Until the turn itself runs, the session is just as busy: whatever the steps before it
        // await (hooks, loading the model, compacting for it) must not leave commands unanswered.
        let mut handles_open = true;
        // An unattended turn on a local model, and every turn of a deferrable session, waits for
        // its permit and keeps it until it ends.
        // Dropped on every way out of this function.
        // A workflow's root only runs the program, and its agents are admitted one by one: a
        // place it held while joining them would be one they could never get.
        let _place = if priority.is_user() || shared.controls.workflow.get().is_some() {
            None
        } else {
            let seat = shared.controls.unattended_turns().and_then(|host| {
                let (lane, slots) = match root.local_slots() {
                    Some((model, slots)) => (imperium_api::Lane::local(model), slots),
                    None if host.deferrable() => {
                        let spec = root.model().spec.to_string();
                        let endpoint = spec.split(':').next().unwrap_or_default();
                        (imperium_api::Lane::remote(endpoint), 0)
                    }
                    None => return None,
                };
                Some((host, lane, slots))
            });
            match seat {
                Some((host, lane, slots)) => {
                    let admitted = host.admit(lane, slots);
                    let wait = async {
                        tokio::select! {
                            place = admitted => place.map(Some),
                            // A user came to wait: the turn goes on without queueing.
                            () = shared.controls.raised() => Some(None),
                        }
                    };
                    match self.before_turn(wait, &mut handles_open).await {
                        Ok(Some(Some(place))) => place,
                        // Cancelled while it waited, or refused by the gate.
                        Ok(Some(None) | None) => {
                            self.cancel_unstarted(&text, &attachments);
                            return Ok(());
                        }
                        Err(()) => return Err("stopped"),
                    }
                }
                None => None,
            }
        };
        let prepared = match self
            .before_turn(
                shared.prepare_prompt(text.clone(), user_typed),
                &mut handles_open,
            )
            .await
        {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                self.cancel_unstarted(&text, &attachments);
                return Ok(());
            }
            Err(()) => return Err("stopped"),
        };
        let Some(text) = prepared else {
            shared.controls.set_turn_message(None);
            if let Some(event) = shared.controls.turn_dropped() {
                shared.emitter.emit_raw(ROOT_AGENT, event);
            }
            return Ok(());
        };
        // A borderline match is put to the user before the turn's first model call.
        if let Some(offer) = offered {
            let agreed = match offer.ask {
                None => true,
                Some(question) => match self
                    .before_turn(root.confirm_workflow(question), &mut handles_open)
                    .await
                {
                    Ok(Some(agreed)) => agreed,
                    Ok(None) => {
                        self.cancel_unstarted(&text, &attachments);
                        return Ok(());
                    }
                    Err(()) => return Err("stopped"),
                },
            };
            root.set_workflow_offer(agreed.then_some(offer.starter));
        }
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
        // A cap held for this turn alone is gone when it ends, so such a turn is never
        // continued later, and a message only that cap made safe is not queued again.
        let permissions = shared.workspace.permissions();
        let capped_turn = permissions.is_capped() && !permissions.is_standing();
        // From here the turn is journalled: the message is no longer one that waits.
        if shared.inboxes.open(ROOT_AGENT).taken() {
            self.drop_withdrawn();
            return Ok(());
        }
        if let Err(blocked) = root.could_take(&text) {
            shared.emitter.emit(
                ROOT_AGENT,
                SessionEvent::TurnStarted {
                    text,
                    attachments: attachments.clone(),
                },
            );
            shared.emitter.emit(
                ROOT_AGENT,
                SessionEvent::TurnFailed {
                    message: blocked.to_string(),
                    stopped: None,
                    reason: Some(imperium_protocol::session::TurnFailReason::ContextBlocked),
                },
            );
            if !crate::queue::is_turn_capped(&waiting.id) {
                shared.inboxes.open(ROOT_AGENT).push_front(waiting);
            }
            shared.controls.set_turn_message(None);
            self.set_latch(Some(Latch::of(shared, root, false)));
            return Ok(());
        }
        let began = shared.emitter.event_count();
        let typed = (user_typed && shared.holds_requests()).then_some(waiting.text);
        self.run_turn(root, text, attachments, typed, &mut handles_open)
            .await?;
        self.latch_if_blocked(root, began, !capped_turn);
        if !handles_open {
            return Err("closed");
        }
        Ok(())
    }

    /// A turn that ended because the window cannot take it keeps its rounds and is held: it
    /// goes on from them once the latch clears, without its message being sent again.
    fn latch_if_blocked(&mut self, root: &Agent, began: usize, go_on: bool) {
        if super::latch::blocked_since(self.shared, began) {
            self.set_latch(Some(Latch::of(self.shared, root, go_on)));
        }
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
            let settled = match self.before_turn(root.settle_model(), handles_open).await {
                Ok(Some(settled)) => settled,
                Ok(None) => {
                    self.cancel_unstarted(text, attachments);
                    return Fit::Skip;
                }
                Err(()) => return Fit::Stop,
            };
            match settled {
                Ok(Some(fit)) if fit.compaction.is_some() => {
                    self.save(root, true);
                }
                Ok(_) => {}
                // The steps that need no model, which the turn takes before its first request,
                // may still fit it; the check before the message is added says if they cannot.
                Err(error) => {
                    let spec = root.model().spec.clone();
                    // A stop ends the message's turn here: nothing of it may run.
                    if shared.controls.is_stopped() {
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
                    shared.emitter.emit(
                        ROOT_AGENT,
                        SessionEvent::Notice {
                            message: format!(
                                "The conversation could not be measured for {spec}: {error}"
                            ),
                        },
                    );
                }
            }
        } else if self.settings.auto_compact {
            // Over the budget, older turns are summarised before the new message is added.
            let fitted = match self.before_turn(root.fit_current(), handles_open).await {
                Ok(Some(fitted)) => fitted,
                Ok(None) => {
                    self.cancel_unstarted(text, attachments);
                    return Fit::Skip;
                }
                Err(()) => return Fit::Stop,
            };
            match fitted {
                Ok(fit) if fit.compaction.is_some() => {
                    self.save(root, true);
                }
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
        typed: Option<String>,
        handles_open: &mut bool,
    ) -> Result<(), &'static str> {
        let shared = self.shared;
        shared.activity.reset();
        let checkpoints = self.settings.checkpoints.clone();
        let snapshot = checkpoints
            .clone()
            .map(|checkpoints| shared.snapshot_in_background(checkpoints, text.clone()));
        let recalled = shared.recall(&text);
        let began = shared.emitter.event_count();
        let shown = text.clone();
        // The files the user saved since the last turn, by name, ahead of the message.
        let text = match shared.workspace.take_user_note() {
            Some(note) => format!("{note}\n\n{text}"),
            None => text,
        };
        let book = shared.request_book();
        let since = imperium_api::time::unix_ms();
        // The open requests of the user's, as one line with a typed message.
        let line = typed.as_deref().and_then(|message| {
            crate::requests::begin_turn(&book, message, &shared.waiting_messages())
        });
        let open = (std::mem::take(&mut self.resumed) && shared.holds_requests())
            .then(|| crate::requests::open_block(&book))
            .flatten();
        let blocks: Vec<String> = [recalled, line, open].into_iter().flatten().collect();
        let recalled = (!blocks.is_empty()).then(|| blocks.join("\n"));
        let mut ok = false;
        let turn = async { ok = root.run_turn_with(text, attachments, recalled).await.ok };
        if self.drive(turn, handles_open).await? {
            root.end_abandoned_turn(began, Some(shown));
        } else if let Some(message) = typed
            && ok
        {
            // Boxed, as every wide joint of the turn's futures is.
            Box::pin(self.hold_over_requests(root, &message, since, began, handles_open)).await?;
        }
        self.end_turn(root, checkpoints, snapshot).await;
        Ok(())
    }

    /// Goes on with a finished turn while a request of the user's is new, or active without a next
    /// step: with the list of what is open, at most [`MAX_REMINDERS`] times in a row. A stop, a
    /// declined call or a question to the user ends it at once; a budget limit or a failure never
    /// gets here.
    async fn hold_over_requests(
        &mut self,
        root: &mut Agent,
        message: &str,
        since: u64,
        mut began: usize,
        handles_open: &mut bool,
    ) -> Result<(), &'static str> {
        let shared = self.shared;
        let book = shared.request_book();
        for reminders in 0..=MAX_REMINDERS {
            if shared.controls.cancel_asked().is_some()
                || shared.controls.is_stopped()
                || left_to_the_user(shared, began)
            {
                break;
            }
            let waiting = shared.waiting_messages();
            crate::requests::answer_single(&book, message, since, &waiting);
            let Some((reminder, ids)) = crate::requests::reminder(&book, &waiting) else {
                break;
            };
            if reminders == MAX_REMINDERS {
                shared.emitter.emit(
                    ROOT_AGENT,
                    SessionEvent::Notice {
                        message: format!("Requests still open: {}.", ids.join(", ")),
                    },
                );
                break;
            }
            began = shared.emitter.event_count();
            // The daemon's words, not the user's: the auto-mode classifier's record of what the
            // user asked stays as it is.
            let asked = lock(&shared.user_requests).clone();
            root.set_turn_author(false);
            let shown = reminder.clone();
            let mut ok = false;
            let turn = async {
                ok = Box::pin(root.run_turn_with(reminder, Vec::new(), None))
                    .await
                    .ok
            };
            let abandoned = self.drive(turn, handles_open).await?;
            *lock(&shared.user_requests) = asked;
            if abandoned {
                root.end_abandoned_turn(began, Some(shown));
            }
            if abandoned || !ok {
                break;
            }
        }
        Ok(())
    }

    /// Goes on with a harness turn a daemon restart cut off, from its tape (`ratio.resume`). A
    /// tape that cannot be used leaves the turn interrupted and says so once. With `untold` the
    /// turn's failure has not been reported: it is when no tape is taken up.
    pub(super) async fn resume_ratio_turn(
        &mut self,
        root: &mut Agent,
        untold: bool,
    ) -> Result<(), &'static str> {
        let shared = self.shared;
        let harness = shared
            .ratio_harness
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(harness) = harness else {
            return Ok(());
        };
        // `None` with `ratio.resume` off: nothing is read or said.
        let Some(path) = harness.watch.as_ref().and_then(|w| w.resume_tape()) else {
            return Ok(());
        };
        match crate::ratio::claim_resume(&path, &harness.keys.tape()) {
            Ok(None) => {
                if untold {
                    super::run::fail_cut_off(shared, super::run::CUT_OFF_RUNNING);
                }
                Ok(())
            }
            Ok(Some(claimed)) => {
                let message = claimed.header.message.clone();
                root.ratio_resume = Some(claimed);
                let mut handles_open = true;
                self.run_turn(root, message, Vec::new(), None, &mut handles_open)
                    .await?;
                // A turn that no harness took up leaves the claim behind.
                if let Some(left) = root.ratio_resume.take() {
                    left.done();
                }
                if handles_open { Ok(()) } else { Err("closed") }
            }
            Err(why) => {
                shared.emitter.emit(
                    ROOT_AGENT,
                    SessionEvent::Notice {
                        message: format!("The turn a restart interrupted was not resumed: {why}."),
                    },
                );
                if untold {
                    super::run::fail_cut_off(shared, super::run::CUT_OFF_RUNNING);
                }
                Ok(())
            }
        }
    }

    /// Finishes the turn a stop held across a daemon restart: its message is already in the
    /// conversation, and its checkpoint was taken when it began.
    pub(super) async fn finish_held_turn(&mut self, root: &mut Agent) -> Result<(), &'static str> {
        let shared = self.shared;
        // The copy a stop held it as; the rounds it goes on with are kept as it runs.
        shared.drop_held_turn();
        shared.activity.reset();
        let mut handles_open = true;
        let began = shared.emitter.event_count();
        if self.drive(root.continue_turn(), &mut handles_open).await? {
            root.end_abandoned_turn(began, None);
        }
        let checkpoints = self.settings.checkpoints.clone();
        self.end_turn(root, checkpoints, None).await;
        self.latch_if_blocked(root, began, true);
        if !handles_open {
            return Err("closed");
        }
        Ok(())
    }

    /// Runs a turn, answering the commands that arrive meanwhile. A cancel is passed on to the
    /// turn, which then ends by itself: at once where it waits (a model request, an approval, a
    /// stop, a usage limit, a quiet machine), after the call in flight where a tool runs. `true`
    /// when it had not ended [`CANCEL_GRACE`] later and was given up where it stood: the caller
    /// ends it ([`Agent::end_abandoned_turn`]). `Err` is the reason the session must end.
    async fn drive<T>(
        &mut self,
        turn: impl std::future::Future<Output = T>,
        handles_open: &mut bool,
    ) -> Result<bool, &'static str> {
        let shared = self.shared;
        let mut cancel = shared.controls.cancel_signal();
        let mut deadline = None;
        tokio::pin!(turn);
        loop {
            if deadline.is_none() && cancel.borrow_and_update().is_some() {
                // From the request on the turn has ended for whoever asked: nothing of it is
                // kept, so a daemon that goes down before the turn has ended does not take it up
                // again (it is then reported as cut off).
                shared.end_running_turn();
                shared.drop_held_turn();
                // A harness turn is cancelled as a stop cancels it, and a timed wait ends.
                crate::ratio::cancel_root_turn(&shared.ratio_cancels);
                shared.controls.wake_waits();
                deadline = Some(tokio::time::Instant::now() + CANCEL_GRACE);
            }
            tokio::select! {
                _ = &mut turn => return Ok(false),
                Ok(()) = cancel.changed(), if deadline.is_none() => {}
                () = at(deadline) => return Ok(true),
                command = self.commands.recv(), if *handles_open => {
                    if serve_busy(command, shared, self.bridge, handles_open) {
                        return Err("stopped");
                    }
                }
            }
        }
    }

    /// [`busy_wait`] for what runs between a message leaving the queue and its turn (hooks,
    /// loading the model, fitting the conversation): a cancel ends it at once, `Ok(None)`.
    /// Nothing of the turn is in the conversation yet, so nothing is left open.
    async fn before_turn<T>(
        &mut self,
        work: impl std::future::Future<Output = T>,
        handles_open: &mut bool,
    ) -> Result<Option<T>, ()> {
        let shared = self.shared;
        let mut cancel = shared.controls.cancel_signal();
        tokio::pin!(work);
        let waits = tokio::time::sleep(ANNOUNCE_AFTER);
        tokio::pin!(waits);
        let mut announced = false;
        loop {
            if cancel.borrow_and_update().is_some() {
                return Ok(None);
            }
            tokio::select! {
                output = &mut work => return Ok(Some(output)),
                () = &mut waits, if !announced => {
                    announced = true;
                    shared.inboxes.open(ROOT_AGENT).announce_held();
                }
                Ok(()) = cancel.changed() => {}
                command = self.commands.recv(), if *handles_open => {
                    if serve_busy(command, shared, self.bridge, handles_open) {
                        return Err(());
                    }
                }
            }
        }
    }

    /// Ends the turn of a message that was cancelled before it began: it is told as started and
    /// cancelled, and never joins the conversation.
    fn cancel_unstarted(&self, text: &str, attachments: &[Attachment]) {
        let shared = self.shared;
        let cause = shared.controls.cancel_asked().unwrap_or_default();
        if shared.inboxes.open(ROOT_AGENT).taken() {
            self.drop_withdrawn();
            return;
        }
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
                message: crate::status::cancelled_text(cause).into(),
                stopped: Some(cause),
                reason: None,
            },
        );
        shared.controls.set_turn_message(None);
        shared.controls.end_cancel(true);
    }

    /// Ends the preparation of a message the user removed from the queue: it leaves no turn.
    fn drop_withdrawn(&self) {
        let controls = &self.shared.controls;
        controls.set_turn_message(None);
        controls.end_cancel(true);
    }

    /// Cancels the turn a stop held across a daemon restart: it ends here, is not kept any
    /// longer, and its conversation is saved as the stop left it.
    pub(super) fn cancel_held_turn(&self, root: &Agent, cause: StopCause) {
        let shared = self.shared;
        shared.drop_held_turn();
        shared.emitter.emit(
            ROOT_AGENT,
            SessionEvent::TurnFailed {
                message: crate::status::cancelled_text(cause).into(),
                stopped: Some(cause),
                reason: None,
            },
        );
        shared.controls.set_turn_message(None);
        self.save_ended_turn(root);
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
        // A cancelled turn has ended: it is not kept to go on after a restart.
        let cancelled = shared.controls.cancel_asked().is_some();
        if cancelled {
            shared.drop_held_turn();
            // The subagents the turn started are not cancelled with it: the user is told how
            // many go on, and how to halt them.
            let running = shared.agents.running_subagents().len();
            if running > 0 {
                shared.emitter.emit(
                    ROOT_AGENT,
                    SessionEvent::Notice {
                        message: format!(
                            "The turn was cancelled; {running} subagent(s) it started are still \
                             running and will report when they finish. Stop the session to halt \
                             them."
                        ),
                    },
                );
            }
        }
        // The turn's rounds were kept as it ran, to go on from after a restart. The conversation
        // just saved holds them all, so the copy goes; a restart between the two finds a copy
        // that is no newer than the conversation and leaves it out.
        self.save_ended_turn(root);
        // Whoever cancelled it hears of it once the conversation is saved.
        shared.controls.end_cancel(true);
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

/// The sender prefix of a scheduled task's message to a persistent agent.
pub const AGENT_SCHEDULE_SENDER: &str = "agent-schedule:";

/// The hold on a turn such a message started.
struct AgentScheduleTurn<'a> {
    shared: &'a Shared,
    capped: bool,
}

impl<'a> AgentScheduleTurn<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared
            .controls
            .agent_schedule
            .store(true, std::sync::atomic::Ordering::SeqCst);
        AgentScheduleTurn {
            shared,
            // False when another hold is on already; that one stays.
            capped: shared.workspace.permissions().try_cap(),
        }
    }
}

impl Drop for AgentScheduleTurn<'_> {
    fn drop(&mut self) {
        if self.capped {
            self.shared.workspace.permissions().uncap();
        }
        self.shared
            .controls
            .agent_schedule
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}
