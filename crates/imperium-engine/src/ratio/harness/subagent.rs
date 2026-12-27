//! Starting a subagent's harness: who names it, and the authority it may have.

use ::ratio::interp::commitments::{CommitmentCaps, KeySet};

use super::*;

/// Who names a subagent's harness, which decides what it may name.
#[derive(Debug, Clone, Copy)]
pub enum HarnessNamer<'a> {
    /// The delegating model, through `spawn_agent`'s `harness`: only a package
    /// `harness.offered` lists.
    Model,
    /// An agent file's `harness` field, from the file's `origin` (`user`, `builtin`, `project`,
    /// `plugin:<name>`, `pack:<name>`), with the file's `harness_settings`.
    AgentFile {
        origin: &'a str,
        settings: &'a BTreeMap<String, String>,
    },
}

/// A subagent's harness, resolved.
#[derive(Debug, Clone)]
pub struct SubagentHarness {
    pub harness: Harness,
    /// What the user is told about the selection (settings that were ignored).
    pub notices: Vec<String>,
}

/// The loop a run gives a new subagent.
#[derive(Debug, Clone)]
pub enum RunChoice {
    /// The run has no say: what the call or the agent file names, else the native loop.
    AsNamed,
    Native,
    Harness(Box<SubagentHarness>),
}

/// The answer of [`SubagentHarnesses::evaluate_candidate`], or why there is none.
pub type CandidateAnswer =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>;

/// Resolves the harness a subagent runs (`spawn_agent`'s `harness`, an agent file's
/// `harness`): the daemon's registry, under `ratio.enabled`, `harness.offered` and the trust of
/// the file that names it. The engine never resolves a package itself.
pub trait SubagentHarnesses: std::fmt::Debug + Send + Sync {
    /// `meta.evaluate`: evaluates the stored candidate `id` against its pinned suite and
    /// answers with the held-out totals only.
    fn evaluate_candidate(&self, _id: &str) -> CandidateAnswer {
        Box::pin(std::future::ready(Err(
            "this session evaluates no candidate".to_owned(),
        )))
    }

    /// What the run itself chose for its subagents (`imperium run --subagent-harness`).
    /// `named`: the call or the agent file names the subagent's loop, the native one included.
    ///
    /// # Errors
    ///
    /// Why the run's choice cannot start.
    fn of_run(&self, _named: bool) -> Result<RunChoice, String> {
        Ok(RunChoice::AsNamed)
    }

    /// The harness package `name` (without the `ratio:` prefix) as `by` names it.
    ///
    /// # Errors
    ///
    /// Why it is refused: Ratio harnesses off, a package that is unknown, not offered, from a
    /// source that is not trusted, or that has no entry a subagent can start.
    fn resolve(&self, name: &str, by: HarnessNamer<'_>) -> Result<SubagentHarness, String>;

    /// The package `name` for a model's `run_harness`: only one `harness.offered` lists. It
    /// needs no entry: `run_harness` starts one of its public harnesses.
    ///
    /// # Errors
    ///
    /// Why it is refused, as [`Self::resolve`] would for a model.
    fn offered(&self, name: &str) -> Result<Program, String> {
        Err(format!("this session offers no package `{name}`"))
    }

    /// The registry a model may propose candidates against: that of `name` when it is a
    /// `user:` package that is the session's `selected` one or offered.
    ///
    /// # Errors
    ///
    /// Why the package takes no candidates.
    fn candidate_registry(
        &self,
        name: &str,
        selected: Option<&str>,
    ) -> Result<Box<dyn ::ratio::Registry>, String> {
        let _ = selected;
        Err(format!("this session takes no candidates of `{name}`"))
    }
}

/// A scope no wider than `parent` in any dimension: each is the meet of `own` and `parent`,
/// as Ratio's attenuation takes it. The subagent's conversation is its own, so it keeps the
/// main context; it never writes memory (only the root agent's turn does). Its frame is one
/// deeper than the parent's, so a chain of delegations never escapes the depth limit.
///
/// # Errors
///
/// When the parent is already at its depth limit.
pub fn subagent_scope(parent: &Scope, own: &Scope) -> Result<Scope, String> {
    if parent.depth >= parent.max_depth {
        return Err(format!(
            "a subagent harness at frame depth {} passes the depth limit {}",
            parent.depth.saturating_add(1),
            parent.max_depth
        ));
    }
    Ok(Scope {
        depth: parent.depth + 1,
        memory_writes: false,
        context: Context::Main,
        ..scope_meet(own, parent)
    })
}

/// The meet of two scopes in every dimension Ratio attenuates: what both allow. The deeper
/// depth is kept, and `a`'s context.
#[must_use]
pub fn scope_meet(a: &Scope, b: &Scope) -> Scope {
    let mut rules = a.rules.clone();
    // No allow rule `b` lacks; every ask and deny rule `b` has.
    rules.allow.retain(|rule| b.rules.allow.contains(rule));
    rules.ask.extend(b.rules.ask.iter().cloned());
    rules.deny.extend(b.rules.deny.iter().cloned());
    let heap = match (a.heap, b.heap) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    };
    let keys_in_both = |a: &KeySet, b: &KeySet| match (a, b) {
        (KeySet::All, keys) | (keys, KeySet::All) => keys.clone(),
        (KeySet::Keys(a), KeySet::Keys(b)) => KeySet::of(a.intersection(b).cloned()),
    };
    Scope {
        tools: a.tools.meet(&b.tools),
        mode: a.mode.meet(b.mode),
        rules,
        paths: a.paths.meet(&b.paths),
        location: a.location.meet(b.location),
        budget: a.budget.meet(&b.budget),
        sees: a.sees.meet(b.sees),
        depth: a.depth.max(b.depth),
        max_depth: a.max_depth.min(b.max_depth),
        width: a.width.min(b.width),
        heap,
        attended: a.attended && b.attended,
        memory_writes: a.memory_writes && b.memory_writes,
        context: a.context,
        commitments: CommitmentCaps {
            reads: keys_in_both(&a.commitments.reads, &b.commitments.reads),
            writes: keys_in_both(&a.commitments.writes, &b.commitments.writes),
        },
    }
}

/// Whether a frame of scope `caller` may send a running harness subagent a message
/// (`queue_agent`, `steer_agent`): only when the subagent's run is no wider than the caller in
/// any dimension (its parent's authority within the caller's; depth, context and memory
/// writes, which a subagent's own frame sets, are not compared).
///
/// # Errors
///
/// The first dimension in which the subagent's run is wider.
pub fn within_caller(caller: &Scope, parent: &Scope) -> Result<(), String> {
    let mut run = parent.clone();
    run.depth = caller.depth;
    run.memory_writes = false;
    run.context = Context::Fresh;
    ::ratio::frame::check_within(caller, &run, ::ratio::frame::FrameKind::Block)
        .map_err(|dimension| format!("its run is wider than this frame in {dimension:?}"))
}
