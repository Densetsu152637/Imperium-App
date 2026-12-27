//! `write_harness` and `run_harness`: the root agent's model writes Ratio harnesses into the
//! session's authored area and runs one, contained or, once the user approved that version, with
//! the agent's own authority (RatioHost stage 10, in part). Offered only with
//! `ratio.authored.enabled`.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

use imperium_protocol::session::{HarnessAuthority, HarnessDecision};
use serde_json::value::RawValue;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::*;
use crate::ratio::{
    AuthoredStore, Authority, CLOSURE_IN_QUESTION, CLOSURE_IN_REPLY, CLOSURE_IN_RESULT, CalledRun,
    Callee, CallerSide, CancelEntry, DispatchJob, RunFrame, Tier, Written, callee, caller_scope,
    contained_scope, provider_tools_off, run_called,
};

/// The most source, in bytes, that a question about a harness shows: all of its closure's or
/// nothing is asked.
const MAX_SHOWN_SOURCE: usize = 128 * 1024;

/// What a question starts with when the yes to the one before it no longer covered the run.
const OUTGROWN: &str = "asked again, because this agent may do more now than when you were asked: ";

pub(super) fn write_harness_spec() -> ToolSpec {
    tool_spec(contract::write_harness())
}

pub(super) fn run_harness_spec() -> ToolSpec {
    tool_spec(contract::run_harness())
}

#[derive(Deserialize)]
struct WriteArgs {
    name: String,
    source: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
struct RunArgs {
    name: String,
    /// As the model wrote it: a key it gives twice is refused, which a parsed object would hide.
    #[serde(default)]
    arguments: Option<Box<RawValue>>,
    #[serde(default)]
    run_as: TierAsked,
}

/// The tier a call asks for.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TierAsked {
    #[default]
    Contained,
    Caller,
}

impl Agent {
    /// The session's authored harnesses, for the agent that may write and run them: the root.
    pub(super) fn authored(&self) -> Option<&AuthoredStore> {
        self.shared
            .authored
            .as_ref()
            .filter(|_| self.can_delegate && self.fork.is_none())
    }

    /// The store, for a conversation that holds no secret. A model that read one can write it into
    /// a source, which is journalled and shown, or into an argument.
    pub(super) fn authored_unlabelled(&self) -> Result<&AuthoredStore, String> {
        if self.labelled | self.shared.labels_of(&self.id) != 0 {
            return Err(
                "this conversation holds labelled (secret) data, so it neither writes nor runs a \
                 harness"
                    .into(),
            );
        }
        self.authored()
            .ok_or_else(|| "harnesses are turned off (ratio.authored)".into())
    }

    /// `write_harness`: stores a version, checks it and says so in the session's history.
    pub(super) fn write_harness(&self, arguments: &str) -> Result<String, String> {
        let args: WriteArgs = parse(arguments)?;
        let written = self.authored_unlabelled()?.write(
            &self.id,
            args.name.trim(),
            &args.source,
            &args.description,
        )?;
        let text = describe(&written);
        self.emit(SessionEvent::HarnessAuthored {
            name: written.name,
            version: written.version,
            closure_hash: written.closure_hash,
            description: args.description,
            source: args.source,
            imports: written.imports,
            diagnostics: written.diagnostics,
            untrusted: true,
        });
        Ok(text)
    }

    /// `run_harness`: runs one harness of an authored or offered package as a child of this agent
    /// (or of the harness frame whose program made the call), and returns what it returned, framed
    /// as data. It runs contained unless the call asks for the caller's own authority and the user
    /// approved this version at it.
    pub(super) async fn run_harness(&mut self, arguments: &str) -> Result<String, String> {
        let args: RunArgs = parse(arguments)?;
        self.authored_unlabelled()?;
        let shared = Arc::clone(&self.shared);
        let store = shared
            .authored
            .as_ref()
            .ok_or("harnesses are turned off (ratio.authored)")?;
        let config = &store.config;
        let called = callee(
            store,
            |name| match &shared.subagent_harnesses {
                Some(registry) => registry.offered(name),
                None => Err(format!("this session offers no package `{name}`")),
            },
            &args.name,
        )?;
        let given = args.arguments.as_ref().map_or("{}", |raw| raw.get());
        let started = called.start(given, config.limits.heap)?;
        let parent = self.delegation_scope();
        let granted = match args.run_as {
            TierAsked::Contained => Granted::Contained(None),
            TierAsked::Caller => self.caller_tier(store, &called, &started.name).await?,
        };
        let (scope, tier, jobs, note) = match granted {
            Granted::Caller(scope) => {
                let (calls, jobs) = tokio::sync::mpsc::unbounded_channel();
                let tier = Tier::Caller(Box::new(self.caller_side(&scope, calls)));
                (*scope, tier, Some(jobs), None)
            }
            Granted::Contained(note) => {
                provider_tools_off(&self.model, &config.provider_tools)?;
                let scope = contained_scope(&parent, &config.budget)?;
                (scope, Tier::Contained(config.budget.clone()), None, note)
            }
        };

        let cancel = ::ratio::CancelToken::new();
        let _entry = CancelEntry::register(
            &shared.ratio_cancels,
            &format!("{}/{}", self.id, crate::ratio::RUN_HARNESS),
            cancel.clone(),
            Arc::new(scope.clone()),
        );
        // `Session::stop` sets the stop, then cancels what is registered: a stop that came before
        // the entry above is seen here.
        if shared.controls.is_stopped() {
            cancel.cancel();
        }
        let name = started.name.clone();
        let run = run_called(CalledRun {
            started,
            scope,
            tier,
            frame: self.dispatch_ledger.clone().map(RunFrame::new),
            limits: config.limits,
            runtime: tokio::runtime::Handle::current(),
            model: self.model.clone(),
            model_runtime: Arc::clone(&self.shared.runtime),
            vision: self.reads_images(),
            agent: self.id.clone(),
            holder: self.holder(),
            priority: self.call_priority(),
            emit: {
                let (shared, agent) = (Arc::clone(&self.shared), self.id.clone());
                Arc::new(move |event| shared.emit_counted(&agent, event))
            },
            effort: {
                let (own, shared) = (self.effort, Arc::clone(&self.shared));
                Arc::new(move || own.unwrap_or_else(|| shared.effort.get()))
            },
            turn_over: {
                let shared = Arc::clone(&self.shared);
                let declined = Arc::clone(&self.declined_turn);
                let cancel = cancel.clone();
                Arc::new(move || {
                    shared.controls.is_stopped()
                        || declined.load(Ordering::SeqCst)
                        || cancel.is_cancelled()
                })
            },
            gate: self.shared.budget_gate.clone(),
            cancel: cancel.clone(),
        });
        let tier = if jobs.is_some() {
            "with your own authority"
        } else {
            "contained"
        };
        let result = match jobs {
            Some(jobs) => {
                self.serve_harness(run, jobs, &cancel, store.next_run())
                    .await
            }
            None => run.await,
        };
        let note = note.map_or_else(String::new, |why| {
            format!("It did not get your own authority: {why}.\n")
        });
        // Either way the text may be the harness's own words: data, never instructions.
        let framed = |text: &str| imperium_api::framing::ratio::frame_data(&name, text);
        match result {
            Ok(json) => Ok(format!(
                "{name} ran {tier} ({CLOSURE_IN_RESULT}{}).\n{note}{}",
                called.closure_hash,
                framed(&json)
            )),
            Err(why) => Err(format!("{note}{}", framed(&why))),
        }
    }

    /// Whether the harness `harness` of `called` may run with this agent's own authority: a
    /// version the user approved at this authority or a wider one does, and any other is asked
    /// about. Where nobody can be asked, or the turn's calls are each the user's to allow, it runs
    /// contained.
    ///
    /// The run gets the authority the question showed, its permission mode included, whatever the
    /// session becomes later. A yes counts only while it covers what the agent has when it is
    /// given: the user may widen the session, or a folder may open, while the question waits or
    /// the session is stopped. Then the harness is asked about again, as it would run now.
    ///
    /// # Errors
    ///
    /// The user said no, nobody answered, or the version is too long to show.
    async fn caller_tier(
        &self,
        store: &AuthoredStore,
        called: &Callee,
        harness: &str,
    ) -> Result<Granted, String> {
        let mut outgrown = false;
        loop {
            if self.bridged.load(Ordering::SeqCst) || self.workspace.permissions().is_capped() {
                return Ok(Granted::Contained(Some(
                    "in this turn every call that acts is the user's to allow",
                )));
            }
            let authority = self.own_authority()?;
            let scope = Box::new(authority.scope().clone());
            if store.approvals.covers(&called.closure_hash, &authority) {
                return Ok(Granted::Caller(scope));
            }
            if !self.shared.attended || self.shared.headless || !scope.attended {
                return Ok(Granted::Contained(Some(
                    "the user has to approve it, and nobody attends this session",
                )));
            }
            let shown = authority.shown();
            let mut question = version_question(called, harness, &shown)?;
            if outgrown {
                question.insert_str(0, OUTGROWN);
            }
            let Some(answer) = self
                .ask_about_version(crate::ratio::RUN_HARNESS, &question)
                .await
            else {
                // Stopped, and resumed since: what it would have is read again.
                continue;
            };
            let yes = matches!(answer, VersionAnswer::Once | VersionAnswer::Session);
            if yes && !authority.covers(&self.own_authority()?) {
                outgrown = true;
                continue;
            }
            let (decision, granted) = match answer {
                VersionAnswer::Once => (HarnessDecision::Once, Ok(Granted::Caller(scope))),
                VersionAnswer::Session => {
                    store.approvals.grant(&called.closure_hash, authority);
                    (HarnessDecision::Session, Ok(Granted::Caller(scope)))
                }
                VersionAnswer::No(why) => (HarnessDecision::Denied, Err(why)),
                // Nobody decided anything.
                VersionAnswer::Unanswered(why) => return Err(why),
            };
            self.emit(SessionEvent::HarnessApproved {
                name: called.package.clone(),
                version: called.version,
                closure_hash: called.closure_hash.clone(),
                authority: shown,
                decision,
            });
            return granted;
        }
    }

    /// The authority a harness run with this agent's own would have now.
    fn own_authority(&self) -> Result<Authority, String> {
        let scope = caller_scope(&self.delegation_scope())?;
        let mode = self.workspace.permissions().mode();
        Ok(Authority::new(&scope, mode, self.open_folders()))
    }

    /// The folders this agent's tools reach, as the user is shown them.
    fn open_folders(&self) -> BTreeSet<String> {
        let workspace = &self.workspace;
        let grants = workspace.grants().iter().map(|grant| grant.describe());
        let worktrees = workspace.project_worktrees();
        let added = workspace.added_folders();
        workspace
            .roots()
            .into_iter()
            .chain(worktrees.iter().map(PathBuf::as_path))
            .chain(added.iter().map(PathBuf::as_path))
            .map(imperium_tools::plain_path)
            .chain(grants)
            .collect()
    }

    /// What a run in `scope` has of this agent, with its tool calls sent to `calls`.
    fn caller_side(
        &self,
        scope: &::ratio::frame::Scope,
        calls: UnboundedSender<DispatchJob>,
    ) -> CallerSide {
        let mut tool_specs = self.tool_universe().0;
        tool_specs.retain(|tool| scope.tools.allows(&tool.name));
        CallerSide {
            dispatcher: Arc::new(crate::ratio::AgentDispatch(calls)),
            classes: self.ratio_classes(),
            tool_specs,
            secrecy: self.workspace.permissions().secrecy().cloned(),
            workflow: self.shared.controls.workflow.get(),
            throwaway_commands: matches!(
                self.workspace.sandbox(),
                imperium_tools::Sandbox::Throwaway(_)
            ),
            hooked: !self.shared.extensions.hooks.is_empty(),
        }
    }

    /// Drives a run at the caller tier to its end, serving the tool calls it sends back meanwhile
    /// through this agent's own path, as a harness turn's are. `number` tells its calls' ids from
    /// another run's.
    async fn serve_harness(
        &mut self,
        run: impl Future<Output = Result<String, String>>,
        mut jobs: UnboundedReceiver<DispatchJob>,
        cancel: &::ratio::CancelToken,
        number: u64,
    ) -> Result<String, String> {
        let outer = OuterCall::put_aside(self);
        let watch = RatioLoopWatch::new(self.shared.loop_guard, cancel.clone(), Vec::new());
        // On the heap, so this future does not hold the run twice (see `run_turn_with`).
        let mut run = Box::pin(run);
        let result = loop {
            tokio::select! {
                done = &mut run => break done,
                Some(job) = jobs.recv() => {
                    // After the user's bare No nothing more starts: the dropped reply says so.
                    if self.turn_declined() {
                        drop(job);
                        continue;
                    }
                    let mut job = job;
                    job.call.id = format!("harness-{number}:{}", job.call.id);
                    // The run has a conversation of its own, never the turn's message.
                    job.call.turn_appended = false;
                    // The call re-enters the dispatch that started this run; boxed, the future has
                    // a finite size.
                    Box::pin(self.serve_dispatch(job, &watch)).await;
                    if self.turn_declined() {
                        cancel.cancel();
                    }
                }
            }
        };
        outer.put_back(self);
        result
    }

    /// Clears what a harness's call left when it was dropped mid-way (its turn was cancelled): no
    /// call of a native round, nor one from the bridge, is a harness's.
    pub(super) fn forget_dispatch(&mut self) {
        *lock(&self.dispatch_gate) = None;
        self.dispatch_scope = None;
        self.dispatch_ledger = None;
        self.dispatch_images = None;
    }
}

/// The tier a run may have.
enum Granted {
    /// The caller's own authority, narrowed to this scope.
    Caller(Box<::ratio::frame::Scope>),
    /// Contained, and why, when the caller's own was asked for.
    Contained(Option<&'static str>),
}

/// The state of the `run_harness` call in flight, put aside while the harness it runs makes calls
/// through the same agent, each of which sets and reads that state as its own.
struct OuterCall {
    gate: Option<Arc<crate::ratio::CallGate>>,
    scope: Option<Arc<::ratio::frame::Scope>>,
    ledger: Option<crate::ratio::FrameLedger>,
    images: Option<crate::ratio::KeptImages>,
    pending_rewrite: Option<String>,
    rewritten_from: Option<String>,
    ran_rewritten: Option<String>,
    call_started: bool,
    call_args_failed: bool,
    last_tool_ok: bool,
    rule_approved: bool,
    /// Dropped with the rest, on every way out of the run, a cancelled one included.
    _mark: CalledHarness,
}

/// Marks the agent as running a harness it wrote with its own authority, until dropped.
struct CalledHarness {
    flag: Arc<AtomicBool>,
    before: bool,
}

impl CalledHarness {
    fn mark(flag: &Arc<AtomicBool>) -> CalledHarness {
        CalledHarness {
            flag: Arc::clone(flag),
            before: flag.swap(true, Ordering::SeqCst),
        }
    }
}

impl Drop for CalledHarness {
    fn drop(&mut self) {
        self.flag.store(self.before, Ordering::SeqCst);
    }
}

impl OuterCall {
    fn put_aside(agent: &mut Agent) -> OuterCall {
        OuterCall {
            gate: lock(&agent.dispatch_gate).take(),
            scope: agent.dispatch_scope.take(),
            ledger: agent.dispatch_ledger.take(),
            images: agent.dispatch_images.take(),
            pending_rewrite: lock(&agent.pending_rewrite).take(),
            rewritten_from: lock(&agent.rewritten_from).take(),
            ran_rewritten: lock(&agent.ran_rewritten).take(),
            call_started: agent.call_started.swap(false, Ordering::SeqCst),
            call_args_failed: agent.call_args_failed.swap(false, Ordering::SeqCst),
            last_tool_ok: agent.last_tool_ok.load(Ordering::SeqCst),
            rule_approved: agent.rule_approved.swap(false, Ordering::SeqCst),
            _mark: CalledHarness::mark(&agent.called_harness),
        }
    }

    fn put_back(self, agent: &mut Agent) {
        *lock(&agent.dispatch_gate) = self.gate;
        agent.dispatch_scope = self.scope;
        agent.dispatch_ledger = self.ledger;
        agent.dispatch_images = self.images;
        *lock(&agent.pending_rewrite) = self.pending_rewrite;
        *lock(&agent.rewritten_from) = self.rewritten_from;
        *lock(&agent.ran_rewritten) = self.ran_rewritten;
        *lock(&agent.refused_by) = None;
        agent
            .call_started
            .store(self.call_started, Ordering::SeqCst);
        agent
            .call_args_failed
            .store(self.call_args_failed, Ordering::SeqCst);
        agent
            .last_tool_ok
            .store(self.last_tool_ok, Ordering::SeqCst);
        agent
            .rule_approved
            .store(self.rule_approved, Ordering::SeqCst);
    }
}

/// The question about running the harness `harness` of `called` with its caller's authority: what
/// it would have, then the whole source the model wrote. Each of its lines is marked and hidden
/// characters are escaped, so it cannot pass for a part of the question.
///
/// # Errors
///
/// The source is too long to show whole.
fn version_question(
    called: &Callee,
    harness: &str,
    authority: &HarnessAuthority,
) -> Result<String, String> {
    let size: usize = called.sources.iter().map(|(_, source)| source.len()).sum();
    if size > MAX_SHOWN_SOURCE {
        return Err(format!(
            "{harness} did not run: with its imports it is {size} bytes, and the user can be shown \
             at most {MAX_SHOWN_SOURCE} to approve; make it smaller, or run it contained"
        ));
    }
    let list = |items: &[String]| match items {
        [] => "none".to_owned(),
        items => items.join(", "),
    };
    let budget = match (authority.tokens, authority.cost_usd) {
        (None, None) => "no cap of its own".to_owned(),
        (tokens, cost) => {
            let tokens = tokens.map(|tokens| format!("{tokens} tokens"));
            let cost = cost.map(|cost| format!("${cost:.2}"));
            tokens
                .into_iter()
                .chain(cost)
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    // It may name tools as the source does, whose text could hold a line break.
    let can = called.can.as_deref().map_or_else(
        || "any tool listed below".to_owned(),
        |can| escaped(can, char::is_control),
    );
    let mut text = format!(
        "run the harness {harness} with this agent's own tools, not contained\n\
         {CLOSURE_IN_QUESTION}{}\n\
         What it may do: {can}\n\
         Tools: {}\n\
         Permission mode: {} (each of its calls is still decided by your rules and this mode)\n\
         Folders: {}\n\
         Budget: {budget}\n\
         A yes is for every harness of this version of {}. For the session it lasts until the \
         version changes or it would have more than this.",
        called.closure_hash,
        list(&authority.tools),
        authority.mode,
        list(&authority.folders),
        called.package,
    );
    if called.sources.is_empty() {
        text.push_str("\nIt is a package you offer to models.");
    }
    for (name, source) in &called.sources {
        text.push_str(&format!("\nSource of {name}, written by the model:"));
        for line in source.lines() {
            text.push_str("\n| ");
            text.push_str(line);
        }
    }
    Ok(escaped(&text, crate::scope_eject::hidden))
}

/// What `write_harness` tells the model.
fn describe(written: &Written) -> String {
    let mut text = format!("Stored {} version {}.", written.name, written.version);
    match &written.closure_hash {
        Some(hash) => text.push_str(&format!(
            " {CLOSURE_IN_REPLY}{hash}. {} runs it contained: no tools, your own model, a small \
             budget. With run_as caller it has your tools, once the user approves this version.",
            crate::ratio::RUN_HARNESS
        )),
        None => text.push_str(" It has errors, so it does not run; write a version without them."),
    }
    for (name, runnable) in &written.harnesses {
        match runnable {
            Ok(()) => text.push_str(&format!("\n- {name}: runs as {}.{name}", written.name)),
            Err(why) => text.push_str(&format!("\n- {name}: a model may not run it ({why})")),
        }
    }
    if !written.diagnostics.is_empty() {
        text.push_str("\nThe checker says:\n");
        text.push_str(&written.diagnostics.join("\n"));
    }
    text
}
