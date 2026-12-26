//! `write_harness` and `run_harness`: the root agent's model writes Ratio harnesses into the
//! session's authored area and runs one contained (RatioHost stage 10, in part). Offered only with
//! `ratio.authored.enabled`.

use serde_json::value::RawValue;

use super::*;
use crate::ratio::{
    AuthoredStore, CancelEntry, Contained, RunFrame, Written, callee, contained_scope,
    provider_tools_off, run_contained,
};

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
    fn authored_unlabelled(&self) -> Result<&AuthoredStore, String> {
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

    /// `run_harness`: runs one harness of an authored or offered package at the contained tier, as
    /// a child of this agent (or of the harness frame whose program made the call), and returns
    /// what it returned, framed as data.
    pub(super) async fn run_harness(&self, arguments: &str) -> Result<String, String> {
        let args: RunArgs = parse(arguments)?;
        let store = self.authored_unlabelled()?;
        let config = &store.config;
        let called = callee(
            store,
            |name| match &self.shared.subagent_harnesses {
                Some(registry) => registry.offered(name),
                None => Err(format!("this session offers no package `{name}`")),
            },
            &args.name,
        )?;
        let given = args.arguments.as_ref().map_or("{}", |raw| raw.get());
        let started = called.start(given, config.limits.heap)?;
        provider_tools_off(&self.model)?;
        let scope = contained_scope(&self.delegation_scope(), &config.budget)?;

        let shared = Arc::clone(&self.shared);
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
        let result = run_contained(Contained {
            started,
            scope,
            budget: config.budget.clone(),
            frame: self.dispatch_ledger.clone().map(RunFrame::new),
            limits: config.limits,
            runtime: tokio::runtime::Handle::current(),
            model: self.model.clone(),
            model_runtime: Arc::clone(&self.shared.runtime),
            agent: self.id.clone(),
            holder: self.holder(),
            priority: self.call_priority(),
            emit: {
                let (shared, agent) = (Arc::clone(&self.shared), self.id.clone());
                Arc::new(move |event| shared.emitter.emit(&agent, event))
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
            cancel,
        })
        .await;
        // Either way the text may be the harness's own words: data, never instructions.
        let framed = |text: &str| imperium_api::framing::ratio::frame_data(&name, text);
        match result {
            Ok(json) => Ok(format!(
                "{name} ran contained (closure {}).\n{}",
                called.closure_hash,
                framed(&json)
            )),
            Err(why) => Err(framed(&why)),
        }
    }
}

/// What `write_harness` tells the model.
fn describe(written: &Written) -> String {
    let mut text = format!("Stored {} version {}.", written.name, written.version);
    match &written.closure_hash {
        Some(hash) => text.push_str(&format!(
            " Its closure is {hash}. {} runs it contained: no tools, your own model, a small \
             budget.",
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
