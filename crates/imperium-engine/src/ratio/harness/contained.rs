//! A harness a model runs with `run_harness`, at the contained tier (Ratio chapter 07, "Running").
//!
//! It holds no tool and no dispatcher, so it cannot write, run a command, reach the network, ask
//! the user or delegate; its scope sees nothing of the session and no secret; the host it runs on
//! has no conversation, memory, plan or setting of the session to answer from; and the one model it
//! can name is its caller's, on a route where the provider runs no tool of its own. Ratio lets a
//! contained harness hold the read tools too: Imperium does not give them yet.

use std::time::Duration;

use ::ratio::frame::{Mode, Sees, Session};
use ::ratio::host::Host;

use super::run::{Spent, alias_card};
use super::*;
use crate::ratio::Started;

/// How long a run may go on past its wall clock budget, which Ratio itself holds it to, before it
/// is dropped.
const WALL_GRACE: Duration = Duration::from_secs(5);

/// What a contained run needs of the agent whose model named it.
pub(crate) struct Contained {
    pub(crate) started: Started,
    /// The caller's authority narrowed to the tier ([`contained_scope`]).
    pub(crate) scope: Scope,
    pub(crate) budget: imperium_config::RatioContainedBudget,
    /// The harness frame whose program made the call, if one did: it is charged for the run.
    pub(crate) frame: Option<RunFrame>,
    pub(crate) limits: Limits,
    pub(crate) runtime: tokio::runtime::Handle,
    /// The caller's model, and how the caller calls it.
    pub(crate) model: crate::ResolvedModel,
    pub(crate) model_runtime: Arc<crate::runtime::ModelRuntime>,
    pub(crate) agent: String,
    pub(crate) holder: String,
    pub(crate) priority: Priority,
    pub(crate) emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    pub(crate) effort: crate::ratio::EffortNow,
    pub(crate) turn_over: crate::ratio::TurnOver,
    pub(crate) gate: Option<Arc<dyn BudgetGate>>,
    pub(crate) cancel: CancelToken,
}

/// Whether nothing on the model's route runs tools of its own (a hosted web search, code
/// execution), which no permission of the session would decide.
///
/// Imperium asks no provider for such a tool, so what is left is a model that has them built in.
/// Only a route known to be without them passes: this machine's runtime, and the clients that
/// build the whole request themselves, for a model whose name is not one known to search.
///
/// # Errors
///
/// Why the route is refused.
pub(crate) fn provider_tools_off(model: &crate::ResolvedModel) -> Result<(), String> {
    /// The clients whose requests Imperium writes whole and that a provider answers as asked.
    const PLAIN_KINDS: [&str; 3] = ["openai", "llamacpp", "imperium"];
    /// Words of the names of hosted models that call their provider's tools on their own.
    const OWN_TOOLS: [&str; 6] = [
        "online",
        "search",
        "sonar",
        "compound",
        "deep-research",
        "grounded",
    ];
    if model.local {
        return Ok(());
    }
    let name = model.model.to_lowercase();
    if PLAIN_KINDS.contains(&model.kind.as_str())
        && !OWN_TOOLS.iter().any(|word| name.contains(word))
    {
        return Ok(());
    }
    Err(format!(
        "the harness was refused: nothing can turn off the tools that the provider of {} may run \
         by itself, and a contained harness must have none; switch to another model",
        model.spec
    ))
}

/// The authority of a contained run started within `parent`: no tool, plan mode, nothing of the
/// session seen, nobody to ask, no commitment, a conversation of its own, and at most `budget`.
/// Every dimension is met with `parent`, so it is never wider.
///
/// # Errors
///
/// When `parent` is at its depth limit.
pub(crate) fn contained_scope(
    parent: &Scope,
    budget: &imperium_config::RatioContainedBudget,
) -> Result<Scope, String> {
    let own = Scope {
        tools: ToolSet::of(std::iter::empty::<ToolPat>()),
        mode: Mode::Plan,
        sees: Sees::NONE,
        attended: false,
        memory_writes: false,
        commitments: Default::default(),
        budget: Caps {
            tokens: Some(budget.tokens),
            model_calls: Some(budget.model_calls),
            // In microseconds.
            wall: Some(budget.wall_s.saturating_mul(1_000_000)),
            ..Caps::NONE
        },
        ..Scope::session()
    };
    Ok(Scope {
        context: Context::Fresh,
        ..subagent_scope(parent, &own)?
    })
}

/// Runs a contained harness to its result, as JSON.
///
/// # Errors
///
/// Why it did not start, or the error it raised. The text may be the harness's own.
pub(crate) async fn run_contained(run: Contained) -> Result<String, String> {
    let name = run.started.name;
    let carve = Arc::new(Carve::new(Caps {
        tokens: Some(run.budget.tokens),
        model_calls: Some(run.budget.model_calls),
        ..Caps::NONE
    }));
    let held = carve
        .begin(run.frame.as_ref())
        .map_err(|why| format!("{name} did not run: {why}"))?;
    let mut scope = run.scope;
    scope.budget = scope.budget.meet(&held.caps);

    let spent = Arc::new(Spent::default());
    let card = alias_card(&run.model, &run.model_runtime);
    let mut config = HostConfig::new(run.runtime, scope);
    config.root = "run_harness".to_owned();
    config.models = vec![
        ModelEntry::new(ROOT_MODEL, run.model, run.model_runtime, card)
            .calling_as(&run.agent, &run.holder, run.priority, run.emit)
            .with_turn_holders(true)
            .until(run.turn_over),
    ];
    // Every name a program may use for its caller's model; any other names no model.
    config.aliases = ["default", "princeps"]
        .map(|alias| (alias.to_owned(), ROOT_MODEL.to_owned()))
        .into();
    config.gate = run.gate;
    config.usage = Some(Arc::clone(&spent) as Arc<dyn UsageSink>);
    config.effort = Some(run.effort);

    let host = RatioHost::new(config);
    host.load(&run.started.prepared);
    host.new_turn();
    host.start_entry(run.started.origin);
    let session = Session {
        scope: host.session_scope(),
        root: Arc::from(host.root()),
    };
    // Dropped with the call (a stopped session, an abandoned program): the evaluation ends.
    let mut cancel_on_drop = cancel::CancelOnDrop(Some(run.cancel.clone()));
    let evaluation = ::ratio::evaluate_with(
        Arc::clone(&run.started.prepared),
        run.started.entry,
        run.started.arguments,
        run.limits,
        run.cancel,
        &session,
        Arc::clone(&host) as Arc<dyn Host>,
    )
    .map_err(|why| format!("{name} did not start: {why}"))?;
    let wall = Duration::from_secs(run.budget.wall_s).saturating_add(WALL_GRACE);
    let Ok(finished) = tokio::time::timeout(wall, evaluation).await else {
        return Err(format!(
            "{name} was stopped after its {} s",
            run.budget.wall_s
        ));
    };
    cancel_on_drop.disarm();
    held.complete(spent.amounts());
    match finished.outcome {
        // Nothing labelled is given to a contained run, so nothing it returns can be: a value that
        // is stays here all the same.
        ::ratio::Outcome::Returned(value) if !value.scan().is_empty() => {
            Err(format!("{name} returned a secret, which stays with it"))
        }
        ::ratio::Outcome::Returned(value) => {
            Ok(::ratio::interp::to_json_text(&run.started.prepared, &value))
        }
        ::ratio::Outcome::Raised(error) => Err(format!(
            "{name} raised `{}`: {}",
            error.kind(&run.started.prepared),
            error.message().unwrap_or_default()
        )),
    }
}
