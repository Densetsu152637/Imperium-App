use super::*;

/// A row of the model table, resolved and ready to call.
#[derive(Debug, Clone)]
pub struct CatalogModel {
    pub id: String,
    pub model: ResolvedModel,
    pub tier: Tier,
    pub location: Location,
    pub tags: Vec<String>,
    /// Only a rule or a name sends work to the row, never the ranking by tier: a row pinned to
    /// the CPU lane (`placement = "cpu"`, slow and for work that can wait), and a local model
    /// outside the model table, which `list_models` offers by name.
    pub named_only: bool,
    /// The row is pinned to the CPU lane (`placement = "cpu"`): the one the built-in rules for
    /// `critique`, `review` and `verify` tasks prefer.
    pub cpu_lane: bool,
}

/// Whether a catalog row is Emperor, Imperium's house root model: tagged `emperor`, or with the
/// table id `emperor` (no looser match: another model's name may contain the word).
pub(super) fn is_emperor(row: &CatalogModel) -> bool {
    row.tags.iter().any(|tag| tag == "emperor") || row.id.eq_ignore_ascii_case("emperor")
}

/// A row of the Princeps deployment model, which knowledge agents prefer over Emperor.
pub(super) fn is_princeps(row: &CatalogModel) -> bool {
    row.tags.iter().any(|tag| tag == "princeps") || row.id.eq_ignore_ascii_case("princeps")
}

/// What a delegating agent asked for.
#[derive(Debug, Clone, Copy, Default)]
pub struct TaskRequest<'a> {
    /// A model table id or `<endpoint>:<model>` spec.
    pub named: Option<&'a str>,
    pub tier: Tier,
    pub location: Option<Location>,
    pub tags: &'a [String],
    /// The delegating session: local models other sessions are using are not available to it.
    pub session: Option<&'a str>,
    /// The subagent will call tools, so a model that cannot (`no-tools` on its row) is skipped.
    /// False for a `single_call` subagent, which gets none.
    pub needs_tools: bool,
    /// The longest, in seconds, the delegator can wait for the report: a local row whose load,
    /// queue wait and expected run (`routing.deadline_tokens` at its measured speed) exceed it
    /// is skipped. A model named in the call is never skipped for it (an agent file's model is
    /// not named here: the caller warns about it instead).
    pub deadline_s: Option<u32>,
}

/// A routing choice and what routing said about it on the way.
#[derive(Debug, Clone)]
pub struct Routed {
    pub model: ResolvedModel,
    /// Sentences for the user: the rule that sent the task to the CPU lane, and the models that
    /// were skipped, with the reason (a missing capability, a backed-up queue). Empty when
    /// routing had nothing out of the ordinary to say.
    pub notes: Vec<String>,
    /// Nothing fit, so `model` is the session's model that routing falls back to. False when
    /// `model` is a table row or a named model, even one that is also the session's model.
    pub fell_back: bool,
}
