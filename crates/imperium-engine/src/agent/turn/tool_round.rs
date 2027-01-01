//! The tool calls of one model answer: run in order (reads ahead in parallel), their results
//! guarded and stored, and the loop guard's verdict on the round.

use std::ops::ControlFlow;

use super::run::TurnRun;
use super::*;

impl Agent {
    /// Runs the answer's tool calls and takes their results into the conversation. Breaks
    /// with the turn's outcome when the loop guard stops the turn, or when the structured report
    /// the task owes has failed for good.
    pub(super) async fn tool_round(
        &mut self,
        run: &mut TurnRun,
        calls: Vec<ToolCall>,
        offered: &[String],
        round_text: &str,
    ) -> ControlFlow<TurnOutcome> {
        // Measured again for each round: the session may have switched the model.
        let window = if self.can_delegate {
            self.window().await
        } else {
            u64::MAX
        };
        let activates = calls
            .iter()
            .any(|call| effective_call(call).function.name == ACTIVATE_PLUGIN);
        let mut touched: Vec<PathBuf> = Vec::new();
        let listed = lock(&self.appended_tools).len();
        // With loading on, other tools are reached through `call_tool`: no names to point at.
        let close: &[String] = if self.reactive() { &[] } else { offered };
        // Reads in a row run at the same time (`harness.parallel_reads`), up to the call
        // this index reaches; each call below still goes through `run_tool` in call order.
        let mut ahead_until = 0;
        self.open_round_images();
        // A program whose call was dropped mid-way (a cancelled turn) left its state behind;
        // it is ended before anything of this round looks at it (`prefetch_reads` asks
        // whether a program is running).
        self.end_program();
        // So did a harness's call that was dropped mid-way.
        self.forget_dispatch();
        for (index, call) in calls.iter().enumerate() {
            if index >= ahead_until && !self.turn_declined() {
                ahead_until = index + self.prefetch_reads(&calls[index..]).await;
            }
            // Stopped between two calls of the answer: the rest wait for the resume, and are
            // judged only then. A cancelled turn waits for nothing: its other calls do not run.
            if self.cancel_asked().is_none() {
                self.wait_while_stopped().await;
            }
            self.run_one_call(&mut run.guard, call, close, window, &mut touched)
                .await;
        }
        self.clear_prefetched();
        let before_files = self.messages.len();
        self.take_round_images();
        self.load_instruction_files(&touched);
        self.scope_messages_from(before_files);
        // A plugin activated in this round offers its tools from the next call, and with loading
        // on, a tool the round loaded joins the list from the next call too.
        if activates || (self.reactive() && lock(&self.appended_tools).len() != listed) {
            (run.tools, run.tool_texts) = self.offered_tools();
            self.last_tools.clone_from(&run.tools);
        }
        // A safe point: every tool call has its result.
        self.checkpoint();
        // A cancelled turn ends here, whatever the loop guard would say of the round.
        if let Some(cause) = self.cancel_asked() {
            return ControlFlow::Break(self.cancel_turn(cause, run.total));
        }
        // The user's bare No ends the turn, whatever the loop guard would say of the round.
        if self.turn_declined() {
            return ControlFlow::Continue(());
        }
        if let Some(message) = self.report_failed() {
            return ControlFlow::Break(self.fail_turn(message, run.total));
        }
        self.end_round(run, round_text)
    }

    /// Runs one tool call and stores its result: guarded against the window, defanged, and
    /// noted for the loop guard. `touched` gains the folders the call worked in.
    async fn run_one_call(
        &mut self,
        guard: &mut crate::loop_guard::LoopGuard,
        call: &ToolCall,
        close: &[String],
        window: u64,
        touched: &mut Vec<PathBuf>,
    ) {
        self.last_tool_ok.store(false, Ordering::SeqCst);
        *lock(&self.refused_by) = None;
        let not_run = if self.turn_declined() {
            Some(DECLINED_BEFORE_RUNNING)
        } else if self.cancel_asked().is_some() {
            Some(super::cancel::CANCELLED_BEFORE_RUNNING)
        } else {
            None
        };
        let output = if let Some(refused) = not_run {
            self.tool_finished(
                call,
                &effective_call(call).function.name,
                false,
                refused.to_owned(),
                None,
            )
        } else {
            let journal = self.shared.scopes_dir.clone();
            let model = self.model.model.clone();
            crate::coauthors::observe(
                &journal,
                &model,
                self.shared.harness.commit_coauthors,
                self.run_tool(call),
            )
            .await
        };
        // A call that worked is not refused, even if a call nested in it was.
        let refused = matches!(
            lock(&self.refused_by).take(),
            Some(crate::ratio::CallOutcome::Denied(_))
        ) && !self.last_tool_ok.load(Ordering::SeqCst);
        self.forget_prefetched(&call.id);
        let output =
            call_repair::with_close_names(&output, &effective_call(call).function.name, close)
                .unwrap_or(output);
        let output = self.guard_result(call, output, window);
        // Nothing a tool returns may pose as a scope's summary, stub or index.
        let output = self.defang_incoming(output);
        let (dir, searched) = self.call_dir(call);
        if let Some(dir) = dir
            && !touched.contains(&dir)
        {
            touched.push(dir);
        }
        // The folders a program's file calls worked in count as the turn's own.
        for dir in self.take_program_touched() {
            if !touched.contains(&dir) {
                touched.push(dir);
            }
        }
        // The schemas in a `tool_search` result are counted by their tools' sources.
        if searched && let Some(parts) = self.search_result_spans(&output) {
            self.spans.insert(self.messages.len(), parts);
        }
        let planned = Self::plan_set_by(call, &output);
        {
            let effective = effective_call(call);
            let (name, arguments) = (&effective.function.name, &effective.function.arguments);
            if refused {
                guard.record_refused(name, arguments);
            } else {
                guard.record_call(name, arguments, &output);
            }
        }
        self.messages.push(ChatMessage::Tool {
            tool_call_id: call.id.clone(),
            content: output,
        });
        self.scope_tool_result(planned);
        if effective_call(call).function.name == "await_tasks" {
            self.scope_reports();
        }
        // A result is on disk before the next call runs: no call that has one is run again.
        self.keep_progress(run.interrupted_model);
    }

    /// The folder a call that worked opened, and whether the call was a `tool_search`. Only a
    /// call that worked counts as opening the directory: not one that was denied, refused by a
    /// hook, or failed. The arguments are the ones the call ran with (a hook may have
    /// rewritten them), and a call through `call_tool` is the tool it ran.
    fn call_dir(&self, call: &ToolCall) -> (Option<PathBuf>, bool) {
        let effective = effective_call(call);
        let ran_with = lock(&self.ran_rewritten)
            .clone()
            .unwrap_or_else(|| effective.function.arguments.clone());
        let dir = if self.last_tool_ok.load(Ordering::SeqCst) {
            instructions::touched_dir(&self.workspace, &effective.function.name, &ran_with)
        } else {
            None
        };
        (dir, effective.function.name == TOOL_SEARCH)
    }

    /// The loop guard's verdict on the finished round: a nudge joins the conversation as a
    /// user message, a stop ends the turn.
    fn end_round(&mut self, run: &mut TurnRun, round_text: &str) -> ControlFlow<TurnOutcome> {
        match run.guard.end_round(round_text) {
            Some(crate::loop_guard::Detection::Nudge(what)) => {
                self.emit(SessionEvent::Notice {
                    message: format!("loop guard: {what}; the agent is told to change approach"),
                });
                let (content, spans) = join_parts(vec![(
                    Category::Notice,
                    crate::loop_guard::nudge_text(&what),
                )]);
                self.spans.insert(self.messages.len(), spans);
                self.messages.push(ChatMessage::User {
                    content,
                    images: Vec::new(),
                });
                ControlFlow::Continue(())
            }
            Some(crate::loop_guard::Detection::Stop(what)) => {
                let message = crate::loop_guard::stop_message(&what);
                ControlFlow::Break(self.fail_unfinished(message, run.total))
            }
            None => ControlFlow::Continue(()),
        }
    }
}
