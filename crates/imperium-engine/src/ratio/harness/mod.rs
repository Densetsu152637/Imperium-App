//! A session's Ratio harness: the package its root agent's turns run instead of the native loop,
//! and the driver that runs one turn of it on a [`RatioHost`]
//! built from the agent's effective authority at that moment.
//!
//! Stage 1b runs the root agent of an evaluation session (`imperium run --headless --harness`):
//! one model, the run's own endpoint, which the names a program uses (`princeps`, `default`)
//! resolve to through the run's aliases. Stage 3 gives it the agent's tools: its calls, and
//! its model's, are dispatched through the agent's own path.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use ::ratio::frame::{
    Amounts, BudgetKind, Caps, Card, Context, Ledgers, Location, NodeId, Reservation, Scope,
    Structured, ToolPat, ToolSet,
};
use ::ratio::host::Usage as RatioUsage;
use ::ratio::{CancelToken, Limits};
use imperium_api::{Priority, Usage};
use imperium_protocol::session::SessionEvent;

use super::{
    AgentStore, ConvMessage, EntryInput, HostConfig, Keys, ModelEntry, Observer, Program,
    RatioHost, Reply, RunRecord, StoreJournal, TapeMode, TapeReport, TextSink, TurnExtras,
    TurnInput, TurnSetup, UsageSink,
};
use crate::BudgetGate;

/// The name the run's own model has in a harness session; `default` (a frame that names no
/// model) is always an alias of it.
pub const ROOT_MODEL: &str = "root";

/// What a session runs as its root agent's loop.
#[derive(Debug, Clone)]
pub struct Harness {
    pub program: Program,
    /// Where the package came from, as runs report it (`std`, `user (shipped)`, `user`,
    /// `project`).
    pub source: String,
    /// Model names the program uses, each to the run's own model (`None`) or to another model id
    /// at the run's own endpoint (`--model-alias <name>=root` or `=<base url>#<id>`).
    pub aliases: BTreeMap<String, Option<String>>,
    /// `[harness.settings."<package>"]` of the user's configuration (`meta.setting`).
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// Whether the session is a headless run (`eval.is_headless`).
    pub headless: bool,
    /// The run's cost cap, in micro-units of money (Ratio refuses an unpriced hosted model under
    /// it); its budgets are checked by the session's budget gate on every call besides.
    pub cost_cap: Option<u64>,
    /// The run's token cap.
    pub token_cap: Option<u64>,
    /// The card of the run's own model (its window and prices).
    pub card: Card,
    /// Told how every turn ended.
    pub watch: Option<Arc<dyn HarnessWatch>>,
    /// The session's purpose keys (from its secret key).
    pub keys: Keys,
    /// Where the root agent's store is journalled and its head kept.
    pub journal: Arc<dyn StoreJournal>,
    /// A tape to record each turn on, or to replay the first turn from.
    pub tape: Option<HarnessTape>,
    /// The root agent's store, opened (and restored) on its first turn.
    pub store: Arc<Mutex<Option<AgentStore>>>,
    /// The interpreter's limits for a turn (`ratio.limits`).
    pub limits: Limits,
}

/// A run's tape (`imperium run --ratio-tape`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessTape {
    Record,
    /// As `Record`, with a digest-only entry for every output-only effect.
    RecordFull,
    /// The tape's text, as recorded.
    Replay(String),
    /// As `Replay`, with a live call where a request differs from the tape's.
    Lenient(String),
}

/// The agent a session's harness runs as.
pub(crate) const ROOT: &str = "root";

mod called;
mod cancel;
mod carve;
mod run;
mod scope;
mod subagent;

pub(crate) use called::{
    CalledRun, CallerSide, Tier, caller_scope, contained_scope, provider_tools_off, run_called,
};
pub(crate) use cancel::{CancelEntry, RunEntries};
pub use carve::{Carve, FrameLedger, RunFrame};
pub(crate) use run::run;
pub(crate) use scope::authority;
pub use subagent::{
    CandidateAnswer, HarnessNamer, RunChoice, SubagentHarness, SubagentHarnesses, scope_meet,
    subagent_scope, within_caller,
};
#[cfg(test)]
mod tests;

/// How a harness turn ended, for whoever runs the session (an evaluation's result).
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessTurn {
    /// The entry's reply, or the raised error's kind and message.
    pub reply: Result<Reply, (String, String)>,
    pub notices: Vec<String>,
    /// What the program recorded through `eval.label` and `eval.metric`.
    pub record: RunRecord,
    /// The turn's tape, when it was recorded.
    pub tape: Option<String>,
    /// What the turn did with its tape, recorded or replayed.
    pub tape_report: Option<TapeReport>,
    /// What a recorded turn was run with, for a replay with no session ([`super::replay_turn`]).
    pub setup: Option<TurnSetup>,
    /// The labels the conversation holds after the turn: the reply's (its value's and the main
    /// conversation's), or the main conversation's when the turn raised.
    pub labels: ::ratio::Labels,
}

/// A harness turn and the state its agent needs at settlement.
pub(crate) struct HarnessRun {
    pub(crate) turn: HarnessTurn,
    pub(crate) usage: Usage,
    /// Whether the entry appended the host-provided turn or task message.
    pub(crate) appended: bool,
    /// Whether a model call was not sent because its conversation does not fit the window.
    pub(crate) context_blocked: bool,
    /// The turn's `model.chat` requests.
    pub(crate) model_calls: u32,
}

/// Told how each turn of a session's harness ended.
pub trait HarnessWatch: std::fmt::Debug + Send + Sync {
    fn turn(&self, turn: &HarnessTurn);

    /// Where a running turn of the root keeps its tape so that it can be resumed after a
    /// restart (`ratio.resume`); `None` keeps nothing.
    fn resume_tape(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// A model request of the harness is about to carry `text`, which is labelled secret.
    fn labelled(&self, _text: &str) {}
}

/// What a harness turn needs of its agent.
pub(crate) struct AgentSide {
    /// The session, when this agent writes and runs harnesses (`ratio.authored`), which
    /// `meta.harness` declares its packages from.
    pub(crate) authored: Option<Arc<crate::session::Shared>>,
    /// The task scopes of the program, with `harness.task_scope` on.
    pub(crate) scopes: Option<crate::ratio::ProgramScopes>,
    /// An interrupted turn this one resumes.
    pub(crate) resume: Option<crate::ratio::Claimed>,
    /// Whether the turn is only its message, so a restart can run it again from its tape.
    pub(crate) resumable: bool,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) spec: String,
    /// The run's own model, and the runtime every model call of the turn goes through.
    pub(crate) model: crate::ResolvedModel,
    pub(crate) model_runtime: Arc<crate::runtime::ModelRuntime>,
    /// How the turn's model calls are made: the agent's holder to a local model, its queue
    /// priority, and where the runtime's events go.
    pub(crate) holder: String,
    pub(crate) priority: Priority,
    pub(crate) emit: Arc<dyn Fn(SessionEvent) + Send + Sync>,
    /// Whether the turn's model calls may send nothing more.
    pub(crate) turn_over: crate::ratio::TurnOver,
    /// The agent's effort (its own or the session's), for a call whose program sets none.
    pub(crate) effort: crate::ratio::EffortNow,
    /// Told how the turn's calls carried their effort.
    pub(crate) effort_notes: crate::ratio::EffortNotes,
    /// The models the program's alias ids resolve to (through the session's model table), by
    /// id. An id not in it stays at the run's own endpoint.
    pub(crate) alias_models: BTreeMap<String, crate::ResolvedModel>,
    /// The specs of the model table's rows tagged `vision`, whose models may be sent images.
    pub(crate) vision: std::collections::BTreeSet<String>,
    pub(crate) local: bool,
    /// The session's permission mode as it is now (`session.info`).
    pub(crate) mode: super::ModeNow,
    pub(crate) attended: bool,
    pub(crate) gate: Option<Arc<dyn BudgetGate>>,
    /// The turn's change set, for `turn.changes`.
    pub(crate) changes: Option<Arc<dyn crate::turn_changes::ChangeSource>>,
    /// The engine's assembled system prompt for this agent (`context.system_default`).
    pub(crate) system: String,
    /// Categories for the bytes of the engine's assembled system prompt.
    pub(crate) system_spans: crate::breakdown::Spans,
    /// The user and assistant messages earlier turns left in the conversation.
    pub(crate) history: Vec<ConvMessage>,
    pub(crate) history_spans: HashMap<usize, crate::breakdown::Spans>,
    pub(crate) context_accounting: super::ContextAccounting,
    /// The main conversation's reply text, as it streams, and the harness agents' calls.
    pub(crate) text: Option<Arc<dyn TextSink>>,
    pub(crate) observer: Option<Arc<dyn Observer>>,
    /// The tools the agent may call now (its universe after its profile and the variant's
    /// edits): the session frame's tool set, and what a `model.chat` offers.
    pub(crate) tools: Vec<imperium_api::ToolSpec>,
    /// What `session.info` answers.
    pub(crate) info: super::SessionFacts,
    /// The agent's latest plan (`session.plan`).
    pub(crate) plan: Option<Arc<Mutex<Option<imperium_protocol::session::Plan>>>>,
    /// Runs the program's tool calls through the agent's own path.
    pub(crate) dispatcher: Option<Arc<dyn super::Dispatcher>>,
    /// The agent's id, under which its store is kept (`root` for the session's harness).
    pub(crate) agent: String,
    /// For a subagent: the authority of whoever started it (the frame its `spawn_agent` call
    /// ran in, or the delegating agent's own). The subagent's session scope is the meet of its
    /// own and this, never wider.
    pub(crate) parent: Option<Arc<Scope>>,
    /// For a subagent whose package has a `@task` entry: the task it is started with.
    pub(crate) task: Option<super::TaskStart>,
    /// Cancels the turn's evaluation (a cancelled subagent).
    pub(crate) cancel: CancelToken,
    /// For a harness subagent: its budget, and the frame its turn is charged to.
    pub(crate) carve: Option<TurnCarve>,
    /// What goes before the turn's message in the main conversation, built by the agent as
    /// for a native turn (RATIO-CTX-GATE).
    pub(crate) preamble: crate::turn_message::TurnPreamble,
    /// What waits for the next safe point before a model call on the main conversation.
    pub(crate) safe_points: Option<Arc<dyn super::SafePoints>>,
    /// Whether compaction ahead of the fit budget is on (`context.auto_compact_at` above 0).
    pub(crate) early_compaction: bool,
    /// Whether the session's subagents are answered from recordings (`--subagent-replay`).
    pub(crate) recorded_subagents: bool,
    /// The session's memory, for `memory.*`.
    pub(crate) memory: Option<crate::SessionMemory>,
    /// The user's secret paths while `ratio.secrets.enabled`.
    pub(crate) secrecy: Option<Arc<imperium_policy::permissions::Secrecy>>,
    /// The session's checkpoints, for its root agent's harness.
    pub(crate) checkpoints: Option<Arc<dyn crate::TurnCheckpoints>>,
    /// The harness aids' state, as JSON.
    pub(crate) aid_state: String,
    /// The messages waiting for the agent's later turns.
    pub(crate) queued: Option<Arc<crate::queue::Inbox>>,
    /// The session's skills, MCP servers, files and artefacts.
    pub(crate) session: Arc<dyn crate::ratio::SessionReads>,
    /// The class table with the user's read-only marks on MCP tools.
    pub(crate) classes: crate::ratio::ClassTable,
    /// Whether commands run in a throwaway sandbox.
    pub(crate) throwaway_commands: bool,
    /// The caps of a workflow run, which takes the program's phase and log lines.
    pub(crate) workflow: Option<std::sync::Arc<crate::workflow_run::WorkflowGuard>>,
    /// Whether the session has hooks.
    pub(crate) hooked: bool,
    /// What answers `meta.evaluate`; only the root agent's selected harness has it.
    pub(crate) evaluation: Option<crate::ratio::CandidateEvaluation>,
}

/// A harness subagent's budget for one turn: its own carve, and the frame of its run.
pub(crate) struct TurnCarve {
    pub(crate) carve: Arc<Carve>,
    pub(crate) frame: Option<RunFrame>,
}
