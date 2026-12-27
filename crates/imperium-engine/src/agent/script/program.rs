//! The program an agent is running: its saved per-call state, approval waits and the
//! agent-side bookkeeping that tells a program's calls from direct ones.

use super::*;

/// The six pieces of per-call state of the agent a program saves and puts back.
#[derive(Debug, Default)]
struct Saved {
    pending_rewrite: Option<String>,
    rewritten_from: Option<String>,
    ran_rewritten: Option<String>,
    call_started: bool,
    call_args_failed: bool,
    last_tool_ok: bool,
}

/// The program an agent is running now. Present from the program's start to its end; it says
/// which calls came from a program and carries what the program's approvals may still wait.
#[derive(Debug)]
pub(in crate::agent) struct Program {
    /// The id of the `run_script` call.
    parent: String,
    /// The program's code, for the classifier's input.
    code: String,
    /// What is left of the program's total wait for approvals.
    approval_left: Duration,
    /// How long the program has waited for approvals (its wall budget leaves that out). Shared,
    /// so an inner call's wall deadline can be read while the call holds the agent.
    clock: Arc<Mutex<WaitClock>>,
    saved: Saved,
}

impl Program {
    /// The rewritten `run_script` call this program belongs to was cut short: ending the program
    /// must not mark the calls after it as rewritten.
    pub(in crate::agent) fn forget_rewrite(&mut self) {
        self.saved.rewritten_from = None;
    }
}

/// A program's time spent waiting for approvals, including a wait under way.
#[derive(Debug, Default)]
pub(super) struct WaitClock {
    /// The waits that ended.
    pub(super) waited: Duration,
    /// When the wait under way began.
    pub(super) since: Option<Instant>,
}

impl WaitClock {
    /// The time waited so far, the wait under way included.
    pub(super) fn waited(&self) -> Duration {
        self.waited
            .saturating_add(self.since.map_or(Duration::ZERO, |since| since.elapsed()))
    }
}

impl Agent {
    /// Whether this agent is offered `run_script`: a runner exists, the mode is on for the
    /// agent's model (`auto` means a model on this machine), and the agent is one that may run
    /// programs (not a single-call agent, a fork whose frozen list lacks the tool, or a workspace
    /// that starts no process on this machine, unless the runner's worker is confined).
    pub(in crate::agent) fn code_mode(&self) -> bool {
        self.shared.script.is_some()
            && !self.single_call
            && (self.shared.script_confined || self.shared.workspace.host_processes_allowed())
            && match &self.fork {
                // A question's fork answers with its source's frozen tool list: it runs programs
                // only if the source was offered `run_script` and the setting is still on for
                // the model (a list frozen before the setting was turned off does not count).
                Some(fork) => {
                    fork.program && mode_on(self.shared.harness.code_mode, self.model.local)
                }
                None => mode_on(self.shared.harness.code_mode, self.model.local),
            }
    }

    /// The code-mode sentence for the system prompt: empty unless `run_script` is offered.
    pub(in crate::agent) fn script_prompt(&self) -> String {
        if self.code_mode() {
            SCRIPT_SENTENCE.to_string()
        } else {
            String::new()
        }
    }

    /// Whether a program of this agent is running.
    pub(in crate::agent) fn in_program(&self) -> bool {
        lock(&self.program).is_some()
    }

    /// The id of the running program's own call.
    pub(in crate::agent) fn program_parent(&self) -> Option<String> {
        lock(&self.program)
            .as_ref()
            .map(|program| program.parent.clone())
    }

    /// The running program's code.
    pub(in crate::agent) fn program_code(&self) -> Option<String> {
        lock(&self.program)
            .as_ref()
            .map(|program| program.code.clone())
    }

    /// What is left of the running program's wait for approvals; `None` outside a program.
    pub(in crate::agent) fn program_approval_left(&self) -> Option<Duration> {
        lock(&self.program)
            .as_ref()
            .map(|program| program.approval_left)
    }

    /// The running program starts waiting for an approval: until [`Agent::note_program_wait`]
    /// its wall deadline moves with the wait.
    pub(in crate::agent) fn program_wait_begins(&self) {
        if let Some(program) = lock(&self.program).as_ref() {
            lock(&program.clock).since = Some(Instant::now());
        }
    }

    /// Records time the running program spent waiting for an approval; the wait has ended.
    pub(in crate::agent) fn note_program_wait(&self, waited: Duration) {
        if let Some(program) = lock(&self.program).as_mut() {
            let mut clock = lock(&program.clock);
            clock.waited = clock.waited.saturating_add(waited);
            clock.since = None;
            drop(clock);
            program.approval_left = program.approval_left.saturating_sub(waited);
        }
    }

    /// How long the running program has waited for approvals.
    pub(super) fn program_waited(&self) -> Duration {
        lock(&self.program)
            .as_ref()
            .map_or(Duration::ZERO, |program| lock(&program.clock).waited())
    }

    /// The running program's approval clock, to read while one of its calls holds the agent.
    pub(super) fn program_clock(&self) -> Option<Arc<Mutex<WaitClock>>> {
        lock(&self.program)
            .as_ref()
            .map(|program| Arc::clone(&program.clock))
    }

    /// Marks a hook's payload as one for a call a program made.
    pub(in crate::agent) fn mark_program_call(&self, payload: &mut Value) {
        if let Some(parent) = self.program_parent() {
            payload["parent_call_id"] = Value::from(parent);
            payload["from_program"] = Value::from(true);
        }
    }

    /// The folders the file calls of the latest program worked in, taken for the turn loop.
    pub(in crate::agent) fn take_program_touched(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *lock(&self.program_touched))
    }

    /// Why a call made while a program runs may not run, whatever the program's worker said:
    /// the tool is one programs may not call, or is not among the agent's tools now.
    pub(in crate::agent) fn program_refusal(&self, name: &str) -> Option<String> {
        if !self.in_program() {
            return None;
        }
        if script_refused(name) {
            return Some(refused_message(name));
        }
        (!self.in_universe(name))
            .then(|| format!("{name} is not one of your tools; it was not run"))
    }

    /// The engine's tool a name stands for, when a program may call it now: the name is in the
    /// agent's tools as they are at this moment and is not one a program may not call.
    pub(super) fn script_resolve(&self, name: &str) -> Option<String> {
        let engine = self.engine_name(name).unwrap_or_else(|| name.to_string());
        if script_refused(&engine) || script_refused(name) {
            return None;
        }
        self.in_universe(&engine).then_some(engine)
    }

    /// Starts a program: saves the six per-call fields and clears them, so an inner call sets
    /// and reads them as a direct call does.
    pub(super) fn begin_program(&self, parent: &str, code: &str, approvals: Duration) {
        let saved = Saved {
            pending_rewrite: lock(&self.pending_rewrite).take(),
            rewritten_from: lock(&self.rewritten_from).take(),
            ran_rewritten: lock(&self.ran_rewritten).take(),
            call_started: self.call_started.swap(false, Ordering::SeqCst),
            call_args_failed: self.call_args_failed.swap(false, Ordering::SeqCst),
            last_tool_ok: self.last_tool_ok.load(Ordering::SeqCst),
        };
        lock(&self.program_touched).clear();
        *lock(&self.program) = Some(Program {
            parent: parent.to_string(),
            code: code.to_string(),
            approval_left: approvals,
            clock: Arc::new(Mutex::new(WaitClock::default())),
            saved,
        });
    }

    /// Ends the running program, if any: puts the six fields back and clears the program, so
    /// the agent's next direct call is not taken for one a program made. Safe to call at any
    /// time; a program whose call was dropped mid-way (its turn was cancelled) is ended by the
    /// next round of tool calls before anything runs (the turn loop) and by any call that starts
    /// afresh ([`Agent::run_tool`]).
    pub(in crate::agent) fn end_program(&self) {
        let Some(program) = lock(&self.program).take() else {
            return;
        };
        let saved = program.saved;
        *lock(&self.pending_rewrite) = saved.pending_rewrite;
        *lock(&self.rewritten_from) = saved.rewritten_from;
        *lock(&self.ran_rewritten) = saved.ran_rewritten;
        self.call_started
            .store(saved.call_started, Ordering::SeqCst);
        self.call_args_failed
            .store(saved.call_args_failed, Ordering::SeqCst);
        self.last_tool_ok
            .store(saved.last_tool_ok, Ordering::SeqCst);
    }
}
