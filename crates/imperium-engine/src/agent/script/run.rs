//! Running a program: the `run_script` call, the worker loop and the inner tool calls.

use super::*;

#[derive(Deserialize)]
struct Args {
    code: String,
}

/// A program's budgets from the settings.
struct Budgets {
    calls: usize,
    wall: Duration,
    output: usize,
}

/// What a program cost, for the evaluation's record.
#[derive(Debug, Default)]
struct Spent {
    /// Time spent waiting for the interpreter (the program's own calls left out).
    exec: Duration,
    /// Characters printed, before the output cap.
    printed: u64,
}

/// A program's recorded outcome (`done`, `error`, `budget`, `stopped` or `crashed`) and, when it
/// is not `done`, what kind of end it was.
fn outcome_of(ended: &Ended) -> (&'static str, Option<&str>) {
    match ended {
        Ended::Done(Ok(())) => ("done", None),
        Ended::Done(Err(error)) => match error {
            ScriptError::Program { exc_type, .. } => {
                let budget = matches!(exc_type.as_str(), "TimeoutError" | "MemoryError");
                (if budget { "budget" } else { "error" }, Some(exc_type))
            }
            ScriptError::OutOfMemory => ("budget", Some("memory")),
            ScriptError::TooManyRequests => ("budget", Some("suspensions")),
            ScriptError::WallBudget => ("budget", Some("wall")),
            ScriptError::Refused(_) => ("error", Some("refused")),
            ScriptError::Misuse(_) => ("error", Some("misuse")),
            ScriptError::Unavailable(_) => ("crashed", Some("unavailable")),
            ScriptError::Misbehaved(_) => ("crashed", Some("misbehaved")),
            ScriptError::Crashed(_) => ("crashed", Some("crashed")),
            ScriptError::Unresponsive => ("crashed", Some("unresponsive")),
        },
        Ended::Stopped => ("stopped", None),
        Ended::Declined => ("stopped", Some("declined")),
        Ended::TooManyCalls(_) => ("budget", Some("calls")),
        Ended::OutOfTime(_) => ("budget", Some("wall")),
    }
}

impl Agent {
    /// Runs one `run_script` call: the tool's own hooks, the program, and its result. `name`
    /// and `arguments` are the call as the tool runner resolved it, so this file reads no raw
    /// call field (see `catalog`'s raw-read guard).
    pub(in crate::agent) async fn run_script_call(
        &mut self,
        call: &ToolCall,
        name: &str,
        arguments: &str,
    ) -> String {
        let Some(runner) = self.shared.script.clone().filter(|_| self.code_mode()) else {
            return self.tool_finished(
                call,
                name,
                false,
                format!("error: {name} is not one of your tools; it was not run"),
                None,
            );
        };
        let args: Args = match parse(arguments) {
            Ok(args) => args,
            Err(error) => {
                self.call_args_failed.store(true, Ordering::SeqCst);
                return self.tool_finished(call, name, false, format!("error: {error}"), None);
            }
        };
        let limit = self.shared.harness.script_code_chars as usize;
        let length = args.code.chars().count();
        if length > limit {
            self.call_args_failed.store(true, Ordering::SeqCst);
            return self.tool_finished(
                call,
                name,
                false,
                format!(
                    "error: the program is {length} characters and the limit is {limit} \
                     (harness.script_code_chars); write a shorter one. It was not run."
                ),
                None,
            );
        }
        let kind = CallKind::Other { asks: false };
        let mut asks = match self.own_tool_rules(name, kind, "run a program") {
            Ok(asks) => asks,
            Err(refusal) => return self.tool_finished(call, name, false, refusal, None),
        };
        let summary = self.annotate("run a program".to_string());
        // A hook on `run_script` gates the program as a whole: it may block it or rewrite the
        // code, which then runs through these same checks. It does not see the calls the
        // program makes; those reach hooks one by one.
        match self.before_tool(name, arguments).await {
            // A program's own gate takes no hook allow.
            Hooked::Run | Hooked::Allowed(_) => {}
            Hooked::Ask => asks = true,
            Hooked::Blocked(blocked) => {
                return self.tool_finished(call, name, false, blocked, None);
            }
            Hooked::Rewrite(new) => {
                *lock(&self.pending_rewrite) = Some(new);
                return String::new();
            }
        }
        // An ask rule's question is about the code as it will run, so it comes after the hook.
        if asks
            && let Some(denied) = self
                .own_tool_denied(call, name, &rule_question(&summary, arguments))
                .await
        {
            return denied;
        }
        let Some(started) = self.tool_started(call, name, summary) else {
            return self.tool_finished(call, name, false, super::tools::WITHDRAWN.into(), None);
        };
        let (ok, output) = self.drive_program(call, &args.code, runner).await;
        let output = self.after_tool(name, arguments, ok, output).await;
        self.tool_finished(call, name, ok, output, Some(started))
    }

    /// Runs the program to its end and assembles what the model reads.
    async fn drive_program(
        &mut self,
        call: &ToolCall,
        code: &str,
        runner: Arc<dyn ScriptRunner>,
    ) -> (bool, String) {
        let harness = &self.shared.harness;
        let limits = Limits {
            memory_mb: u64::from(harness.script_memory_mb),
            exec: Duration::from_secs(u64::from(harness.script_exec_secs)),
            suspensions: harness.script_suspensions as usize,
            ..Limits::default()
        };
        let budgets = Budgets {
            calls: harness.script_calls as usize,
            wall: Duration::from_secs(harness.script_wall_secs),
            output: harness.script_output_chars as usize,
        };
        let approvals = Duration::from_secs(harness.script_approval_wait_secs);
        self.begin_program(&call.id, code, approvals);
        let result = self
            .run_program(call, code, runner.as_ref(), &limits, &budgets)
            .await;
        self.end_program();
        result
    }

    async fn run_program(
        &mut self,
        call: &ToolCall,
        code: &str,
        runner: &dyn ScriptRunner,
        limits: &Limits,
        budgets: &Budgets,
    ) -> (bool, String) {
        let begun = Instant::now();
        let mut printed = Printed::new(budgets.output);
        let mut made: Vec<Made> = Vec::new();
        let mut spent = Spent::default();
        // Waiting for a free worker counts against the wall budget.
        let mut program = match tokio::time::timeout(budgets.wall, runner.start(code, limits)).await
        {
            Ok(Ok(program)) => program,
            Ok(Err(error)) => {
                let failed = Ended::Done(Err(error.clone()));
                let (outcome, kind) = outcome_of(&failed);
                self.note_program(call, &made, outcome, kind, &spent, begun);
                return (false, format!("error: {error}"));
            }
            Err(_) => {
                self.note_program(call, &made, "budget", Some("no_worker"), &spent, begun);
                return (
                    false,
                    "error: no worker was free in time, so the program did not run".to_string(),
                );
            }
        };
        let mut handles = HandleTable::new();
        let mut inner = 0_usize;
        // Whether a call returned memory the user keeps on this computer.
        let mut read_kept = false;
        let ended = loop {
            if self.shared.controls.is_stopped() {
                break Ended::Stopped;
            }
            // The wall budget leaves out the time spent waiting on approvals.
            let deadline = begun + budgets.wall + self.program_waited();
            let asked = Instant::now();
            let event = program.next_until(Some(deadline)).await;
            spent.exec += asked.elapsed();
            match event {
                ScriptEvent::Print(text) => {
                    spent.printed += text.chars().count() as u64;
                    printed.push(&text);
                }
                ScriptEvent::NameLookup(name) => {
                    let function = self.lookup(&name, &mut handles);
                    if let Err(error) = program.resume_name(function).await {
                        break Ended::Done(Err(error));
                    }
                }
                ScriptEvent::Call(requested) => {
                    // The user's bare No to an earlier call ends the turn, so the program too,
                    // whatever the session's mode would let it run unasked.
                    if self.turn_declined() {
                        break Ended::Declined;
                    }
                    let verdict = self.admitted(&requested, &handles);
                    if inner >= budgets.calls && verdict.is_ok() {
                        break Ended::TooManyCalls(budgets.calls);
                    }
                    let answer = match verdict {
                        Err(why) => Err(why),
                        Ok((tool, spec)) => {
                            inner += 1;
                            let arguments = tool_arguments(&spec, &requested);
                            match arguments {
                                Err(why) => {
                                    made.push(Made { tool, ok: false });
                                    Err(why)
                                }
                                Ok(arguments) => {
                                    let wall_end = begun + budgets.wall;
                                    let ran = self
                                        .run_inner(call, inner, &tool, arguments, wall_end)
                                        .await;
                                    let Some(ran) = ran else {
                                        made.push(Made {
                                            tool: tool.clone(),
                                            ok: false,
                                        });
                                        break Ended::OutOfTime(tool);
                                    };
                                    made.push(Made {
                                        tool,
                                        ok: ran.is_ok(),
                                    });
                                    let (Ok(text) | Err(text)) = &ran;
                                    read_kept |= crate::hosted::holds_kept(text);
                                    ran
                                }
                            }
                        }
                    };
                    let resumed = match answer {
                        Ok(text) => program.resume_value(MontyObject::string(text)).await,
                        Err(message) => program.resume_error(message).await,
                    };
                    if let Err(error) = resumed {
                        break Ended::Done(Err(error));
                    }
                }
                ScriptEvent::Done(result) => break Ended::Done(result),
            }
        };
        // A program that did not end by itself still has its worker; this kills it and waits.
        match &ended {
            Ended::Done(_) => drop(program),
            Ended::Stopped | Ended::Declined | Ended::TooManyCalls(_) | Ended::OutOfTime(_) => {
                program.finish().await;
            }
        }
        let (outcome, kind) = outcome_of(&ended);
        self.note_program(call, &made, outcome, kind, &spent, begun);
        let (ok, output) = assemble(&ended, printed, &made);
        (ok, crate::hosted::script_result(code, output, read_kept))
    }

    /// Tells the evaluation's watcher, if any, how a program ended.
    fn note_program(
        &self,
        call: &ToolCall,
        made: &[Made],
        outcome: &str,
        error_kind: Option<&str>,
        spent: &Spent,
        begun: Instant,
    ) {
        let Some(watch) = self
            .shared
            .tool_edits
            .as_ref()
            .and_then(|editing| editing.watch.as_ref())
        else {
            return;
        };
        let millis = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        watch.program(EvalProgram {
            call: call.id.clone(),
            inner: made
                .iter()
                .map(|made| EvalInnerCall {
                    name: made.tool.clone(),
                    ok: made.ok,
                })
                .collect(),
            outcome: outcome.to_string(),
            exec_ms: millis(spent.exec),
            wall_ms: millis(begun.elapsed()),
            output_chars: spent.printed,
            error_kind: error_kind.map(str::to_string),
        });
    }

    /// Answers a name the program read: a host function when the program may call a tool of
    /// that name (or the name `tool`, and the names it may not call, which raise when called),
    /// `None` for `NameError`.
    fn lookup(&self, name: &str, handles: &mut HandleTable) -> Option<String> {
        if name == TOOL_FUNCTION {
            handles.issue(TOOL_FUNCTION, TOOL_FUNCTION);
            return Some(name.to_string());
        }
        if script_refused(name) {
            // Not issued: the call raises "cannot be called from a program".
            return Some(name.to_string());
        }
        let tool = self.script_resolve(name)?;
        handles.issue(name, &tool);
        Some(name.to_string())
    }

    /// Decides a call the worker reported, as it stands now: the tool it names and that tool's
    /// spec, or the reason it may not run. The worker is untrusted, so the name is resolved
    /// again here whatever it looked up earlier.
    fn admitted(&self, call: &Call, handles: &HandleTable) -> Result<(String, ToolSpec), String> {
        let named = if call.function == TOOL_FUNCTION {
            if handles.issued(TOOL_FUNCTION).is_none() {
                return Err(format!(
                    "{TOOL_FUNCTION} is not a function this program was given"
                ));
            }
            match call.args.first().and_then(|value| value.as_ref().as_str()) {
                Some(name) => name.to_string(),
                None => {
                    return Err("tool() takes the tool's name first: tool(\"name\", ...)".into());
                }
            }
        } else {
            call.function.clone()
        };
        if script_refused(&named) {
            return Err(refused_message(&named));
        }
        let tool = if call.function == TOOL_FUNCTION {
            self.script_resolve(&named)
                .ok_or_else(|| format!("{named} is not a tool this program may call"))?
        } else {
            match handles.admit(&named, |name| self.script_resolve(name)) {
                Admission::Admitted(tool) => tool,
                Admission::Refused(why) => return Err(why),
            }
        };
        let spec = self
            .tool_universe()
            .0
            .into_iter()
            .find(|spec| spec.name == tool)
            .ok_or_else(|| format!("{named} is not a tool this program may call"))?;
        Ok((tool, spec))
    }

    /// Runs one call of a program as a direct call and returns its text, or its failure as the
    /// message the program's exception carries. The call gets what is left of the program's
    /// wall budget (`wall_end`, moved on by the program's waits for approvals, which it does not
    /// count): `None` when it ran out and the call was stopped.
    async fn run_inner(
        &mut self,
        outer: &ToolCall,
        number: usize,
        tool: &str,
        arguments: String,
        wall_end: Instant,
    ) -> Option<Result<String, String>> {
        let inner = ToolCall {
            id: format!("{}:{number}", outer.id),
            kind: "function".to_string(),
            function: imperium_api::FunctionCall {
                name: tool.to_string(),
                arguments: arguments.clone(),
            },
        };
        let clock = self.program_clock();
        // A program's call re-enters the dispatch that started the program; the future is boxed
        // so the recursion has a finite size.
        let ran = within_wall(Box::pin(self.run_call(&inner)), wall_end, clock).await;
        let Some(output) = ran else {
            // Dropped mid-way: what the call set for itself is cleared, and it is reported as
            // finished, so no client is left showing it running.
            *lock(&self.pending_rewrite) = None;
            *lock(&self.rewritten_from) = None;
            *lock(&self.ran_rewritten) = None;
            self.call_started.store(false, Ordering::SeqCst);
            self.call_args_failed.store(false, Ordering::SeqCst);
            self.note_program_call(outer, tool, &arguments, false);
            self.tool_finished(
                &inner,
                tool,
                false,
                "error: the program ran out of time (harness.script_wall_secs) while this call \
                 ran; it was stopped"
                    .to_string(),
                None,
            );
            return None;
        };
        let ok = self.last_tool_ok.load(Ordering::SeqCst);
        // The arguments the call ran with, when a hook rewrote them.
        let rewritten = lock(&self.ran_rewritten).take();
        // The note that a hook rewrote the call is for the model reading a direct call's
        // result; the program's value is the tool's text alone.
        let output = if rewritten.is_some() {
            output
                .strip_prefix(REWRITE_NOTE)
                .map(str::to_string)
                .unwrap_or(output)
        } else {
            output
        };
        let ran_with = rewritten.unwrap_or(arguments);
        self.note_program_call(outer, tool, &ran_with, ok);
        if ok && let Some(dir) = instructions::touched_dir(&self.workspace, tool, &ran_with) {
            let mut touched = lock(&self.program_touched);
            if !touched.contains(&dir) {
                touched.push(dir);
            }
        }
        if ok && output.len() > MAX_INNER_RESULT {
            return Some(Err(format!(
                "the result of {tool} is {} bytes; a program takes at most {MAX_INNER_RESULT}",
                output.len()
            )));
        }
        Some(if ok {
            Ok(output)
        } else {
            Err(truncate(&output, ERROR_CHARS))
        })
    }

    /// Records a call of the running program with the agent's state, so what it read counts
    /// as read (knowledge cards); the conversation holds only the program's own call.
    fn note_program_call(&self, outer: &ToolCall, tool: &str, arguments: &str, ok: bool) {
        let arguments = serde_json::from_str(arguments).unwrap_or(Value::Null);
        self.shared.agents.note_program_call(
            &self.id,
            crate::agents::ProgramCall {
                parent: outer.id.clone(),
                tool: tool.to_string(),
                arguments,
                ok,
            },
        );
    }
}

/// Runs `call` until it ends or the program's wall deadline passes: `wall_end` plus the time
/// the program has waited for approvals (`clock`), which keeps moving while a wait is under
/// way, so an inner call that waits for the user is never stopped for it. `None` when the
/// deadline passed first; the call is dropped. The call is always polled at least once.
async fn within_wall<F>(
    mut call: F,
    wall_end: Instant,
    clock: Option<Arc<Mutex<WaitClock>>>,
) -> Option<String>
where
    F: std::future::Future<Output = String> + Unpin,
{
    // The deadline as it stands, and whether a wait for approval is under way.
    let deadline = || match &clock {
        Some(clock) => {
            let clock = lock(clock);
            (wall_end + clock.waited(), clock.since.is_some())
        }
        None => (wall_end, false),
    };
    loop {
        let (until, waiting) = deadline();
        let wake = if waiting {
            Instant::now() + WAIT_RECHECK
        } else {
            until
        };
        tokio::select! {
            biased;
            output = &mut call => return Some(output),
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
        }
        let (until, waiting) = deadline();
        if !waiting && Instant::now() >= until {
            return None;
        }
    }
}
