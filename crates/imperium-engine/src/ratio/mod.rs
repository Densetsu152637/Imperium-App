//! RatioHost: Imperium as a host of Ratio, the language the Emperor, Consul and worker
//! harnesses are written in. [`RatioHost`] implements Ratio's
//! [`Host`] trait over the engine, so a Ratio package can be an agent's loop while Imperium keeps
//! every authority decision: the frame records (`open_frame` checks every child against
//! Imperium's own record of its parent), the budgets ([`BudgetGate`] before every model call),
//! the approvals (refused unattended) and the secrecy sinks.
//!
//! Stage 1 is the smallest slice that runs Consul end to end: models (`generate` and `stream`
//! over the rendered request, with the stream bounds and the usage of a cancelled request),
//! token counting, model cards, frames, approvals, events, the clock, the seed and timers, and
//! the engine operations of Consul's prepared program (`ops.rs`). Tool calls answer
//! `Unsupported` until dispatch arrives in stage 3, so no command can run before the headless
//! sandbox exists.
//!
//! Stage 2 adds conversations (`conv.rs`: handles, forks, rollback within the turn, a chained
//! digest, labels), `chat` on them, the main system prompt an entry sets (`system` replaces,
//! `system_append` appends to the engine's assembled prompt; a `Replace` only from the `std`
//! and `user` sources), deadlines as request timeouts, and the model request seam (a schema as
//! `response_format` or a grammar, log probabilities, the temperature and the other sampling
//! fields, the completions route).
//! A prompt Imperium would have to render itself (`context.append_user`, the `instructions` of
//! `model.chat` and `model.chat_as`) answers `Unsupported` until Ratio's render function is in
//! the pin.
//!
//! Stage 3 dispatches tool calls through the agent's own path (`gate.rs`): a program's own
//! (`tools.call_tool`, `tools.mcp_call`) and, on host API 5, a model's on a conversation
//! (`model.chat` offers the agent's tools and returns the model's calls; `tools.dispatch`,
//! `tools.dispatch_all` and `tools.refuse` answer them, each result paired with its call).
//!
//! Stage 7 answers `memory.*` and `session.*` (`ops.rs`). What has authority there is decided by
//! the agent under a tool's or pseudo-tool's name and run by the host ([`HostTool`]); a memory the
//! user keeps private is a labelled value while `ratio.secrets` is on; and a headless session
//! checkpoints, rewinds and branches only a throwaway copy of its files.
//!
//! A program's `effort` and `thinking` reach the model (`thinking.rs`); a local model's thinking
//! is counted and ended at its cap (`resend.rs` says what follows), so the cap is enforced there
//! and advisory on a hosted model.
//!
//! `model.generate_watched` is answered for a local model (`call.rs`): its reasoning is fed, in
//! memory only, to Ratio's loop detector, which ends the request or has it answered with
//! thinking off. A hosted model's card says it does not stream reasoning, so Ratio reports the
//! call `Unsupported`.
//!
//! Stage 8 answers the typed tool built-ins, each with its own record, and `eval.run_tests`
//! (`typed/mod.rs`), and the pins and artefacts of `context.*` (`ops.rs`). Every one is decided as
//! the tool it stands for; a program's install of an extension is asked every time and refused
//! where nobody attends (`gate.rs`).
//!
//! `commitments.*` (`ops.rs`) is answered from the session's [`CommitmentStore`], where a host has
//! one ([`HostConfig::commitments`]), within the keys Imperium's own record of the frame allows.
//! Imperium's harnesses grant no commitment keys yet: no session shares a store between its agents.
//!
//! Stage 10, in part: a model writes harness packages into the session's authored area
//! (`authored.rs`) and runs one of their harnesses, or an offered package's (`harness/called.rs`).
//! Contained, it has no tool, no main conversation, no secret, the caller's own model and a small
//! budget. At the caller tier it has the caller's own tools, once the user approved that version
//! at that authority (`authored/approval.rs`). `meta.harness` loads only the packages declared
//! when the turn was prepared, and an untrusted one runs contained (`declared.rs`). The host
//! offers no scoped context
//! (`Host::offers_scoped_context` keeps its default), so Ratio refuses `context.scope_open`,
//! `scope_close`, `recall`, `cull_candidates` and `cull` without asking it.
//!
//! **Executors.** Ratio polls host futures from its own scheduler, with no tokio context, so
//! every asynchronous call runs as a task on Imperium's runtime and the returned future only
//! awaits it.

// The host this module is written for (Ratio chapter 10, "Versions").
const _: () = assert!(::ratio::HOST_API_VERSION == 13);

mod accounting;
mod approvals;
mod authored;
mod call;
mod candidates;
mod chat;
mod conv;
mod declared;
mod fit;
mod frames;
mod gate;
mod harness;
mod hooks;
mod host_impl;
mod journal;
pub use declared::Declarable;
pub use host_impl::EMBEDDING_ALIAS;
mod models;
mod observe;
mod ops;
mod program;
mod program_scopes;
mod replay;
mod requests;
mod resend;
mod resume;
mod store;
mod subagents;
mod thinking;
mod thought;
mod turn;
mod typed;
mod variants;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use ::ratio::frame::{FrameCtx, FrameKind, FrameOrigin, Location, Mode, Scope};
use ::ratio::host::{
    ApprovalKind, ApprovalRequest, ChatRequest as RatioChatRequest, ConvId, ConvSelector,
    CountMethod, Countable, DeniedBy, Digest, EffectCtx, FrameOutcome, Host, HostError, HostFuture,
    Labelled, ModelCard, ModelRef, ModelRequest, ModelResponse, ModelStream, OpFamily, Operation,
    RatioEvent, SinkRule, StreamItem, TokenCount, ToolClass, ToolInvocation, ToolOutcome,
    WallClock, operation_rule,
};
use ::ratio::{Labels, Prepared, Value};

use imperium_api::ChatMessage;
use imperium_models::{Enforced, RequestSeam, TokenLogprob};

use crate::{BudgetGate, BudgetVerdict};

/// The pinned Ratio library itself, for the daemon's registry (its sources and packages).
pub use ::ratio as lang;

pub(crate) use accounting::ContextAccounting;
pub use approvals::{Answer, ApprovalDesk, ApprovalInfo};
pub use authored::{AuthoredConfig, CLOSURE_LEADS, harnesses_dir};
pub(crate) use authored::{
    AuthoredStore, Authority, Callee, RUN_HARNESS, Started, WRITE_HARNESS, Written, callee,
};
pub(crate) use authored::{CLOSURE_IN_QUESTION, CLOSURE_IN_REPLY, CLOSURE_IN_RESULT};
pub(crate) use candidates::{BARRED_TOOLS, CANDIDATE_TOOLS};
pub use candidates::{
    CandidateDisk, CandidateTargets, Candidates, Evidence, Record, Trial, builtin_canary_pin,
    range_allows, trial,
};
pub use conv::{ConvCall, ConvMessage, ConvView, Conversations, MAIN_CONVERSATION, chain};
pub(crate) use gate::{AgentDispatch, DispatchJob, PSEUDO_TOOLS, Questions, holds_less};
pub use gate::{
    BROWSER_BOUND, CallGate, CallOutcome, ClassTable, DispatchCall, DispatchFuture, Dispatched,
    Dispatcher, HostTool, HostToolKind, KeptImages, call_scope, check_secrecy, check_tools,
    is_sink,
};
pub(crate) use harness::{AgentSide, ROOT as HARNESS_ROOT, authority, run as run_harness_turn};
pub(crate) use harness::{
    CalledRun, CallerSide, Tier, caller_scope, contained_scope, provider_tools_off, run_called,
};
pub(crate) use harness::{CancelEntry, HarnessRun, RunEntries, TurnCarve};
pub use harness::{
    CandidateAnswer, Carve, FrameLedger, Harness, HarnessNamer, HarnessTape, HarnessTurn,
    HarnessWatch, ROOT_MODEL, RunChoice, RunFrame, SubagentHarness, SubagentHarnesses, scope_meet,
    subagent_scope, within_caller,
};
pub use hooks::{
    CompactChoice, EngineDefaults, HOOKS_VERSION, HookKind, HookLimits, Hooked, Hooks, PinnedHooks,
    ProfileHook, ReviewChoice, ReviewDecision, SpawnBounds, SpawnChoice, SpawnRequest, ToolVerdict,
};
pub use models::{LastUsage, ModelEntry, UsageSink, chat_messages, estimate_tokens};
pub use observe::{CallDone, Observer, SafePoints, TextSink};
pub use ops::{MAX_SETTING_BYTES, MainMessage, RunRecord};
pub use program::{MainSystemText, Program, ProgramError, compile};
pub(crate) use program_scopes::ProgramScopeState;
pub use program_scopes::ProgramScopes;
pub use replay::{
    ReplayedTurn, SetupModel, TapeReport, TurnSetup, replay_turn, run_entry_durable,
    run_entry_resumed,
};
pub(crate) use resume::{Claimed, Header as ResumeHeader, ResumeFile, claim as claim_resume};
pub use store::{
    AgentCommitments, AgentStore, Batch, BriefSlice, Commitment, CommitmentEntry, CommitmentKind,
    CommitmentRecord, CommitmentStatus, CommitmentStore, DISCARDED, Head, Keys, MAX_BASIS,
    MAX_STATEMENT_CHARS, MemoryJournal, Proposal, StoreJournal, purpose_key,
};
pub(crate) use thinking::EffortNow;
pub use thought::thought_gate;
pub use turn::{
    EntryInput, Reply, TapeMode, TaskStart, TurnExtras, TurnInput, TurnOutcome, run_entry,
    run_turn, run_turn_with,
};
pub use typed::{PluginFact, SessionReads, SkillFact};
pub use variants::{VERIFIER_TOOL, verifier_records};

use approvals::Pending;
use frames::FrameRecords;
pub(crate) use models::{EffortNotes, TurnOver};
use models::{StreamRequest, Task, sleep_until};

/// The most output-only events a host keeps for its session's notices and logs.
const MAX_EVENTS: usize = 4096;

/// The most bytes of data a `session.emit` carries, as JSON (Ratio chapter 06).
const MAX_EVENT_BYTES: usize = 16 * 1024;

/// Reads the session's permission mode, which the user may change during a turn.
pub(crate) type ModeNow = Arc<dyn Fn() -> imperium_api::PermissionMode + Send + Sync>;

/// Evaluates one of the session's candidates for `meta.evaluate`, given its handle.
#[derive(Clone)]
pub(crate) struct CandidateEvaluation(pub(crate) Arc<dyn Fn(u64) -> CandidateAnswer + Send + Sync>);

impl std::fmt::Debug for CandidateEvaluation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CandidateEvaluation")
    }
}

/// How a session's `RatioHost` is built.
pub struct HostConfig {
    /// Imperium's runtime: every asynchronous call runs as a task on it.
    pub runtime: tokio::runtime::Handle,
    /// The root of the session's frame paths (`turn` for a `@turn` entry).
    pub root: String,
    /// The session's scope: the agent's effective authority (its tools, rules, paths, location,
    /// budgets and whether anyone attends). A mode in it limits the whole run; an agent's turn
    /// has none there (`mode` below).
    pub scope: Scope,
    /// The models a program may name.
    pub models: Vec<ModelEntry>,
    /// Names that stand for one of `models` (`princeps` for the run's own endpoint).
    pub aliases: BTreeMap<String, String>,
    /// Asked before every model call.
    pub gate: Option<Arc<dyn BudgetGate>>,
    /// Charged with the usage of every model call.
    pub usage: Option<Arc<dyn UsageSink>>,
    /// Whether the session is a headless run (`eval.is_headless`).
    pub headless: bool,
    /// `[harness.settings."<package>"]` of the user's configuration (`meta.setting`).
    pub harness_settings: BTreeMap<String, BTreeMap<String, String>>,
    /// The turn's change set, which `tools.call_tool("turn.changes", ...)` answers (the frame's
    /// scope must also allow the tool).
    pub changes: Option<Arc<dyn crate::turn_changes::ChangeSource>>,
    /// The engine's assembled system prompt for the agent's role (`context.system_default`).
    pub system_default: String,
    /// Categories for the bytes of `system_default`.
    pub(crate) system_default_spans: crate::breakdown::Spans,
    /// What earlier turns left in the main conversation.
    pub history: Vec<ConvMessage>,
    /// Categories recorded by the session, indexed into `history`.
    pub(crate) history_spans: HashMap<usize, crate::breakdown::Spans>,
    /// Session metadata for accounting for the tools actually offered to the model.
    pub(crate) context_accounting: Option<ContextAccounting>,
    /// The package whose entry the session runs, and whether its source (`std`, `user`) may
    /// replace the main system prompt; any other source may only append to it.
    pub entry_package: String,
    pub entry_may_replace: bool,
    /// Where the main conversation's reply text goes as it streams.
    pub text: Option<Arc<dyn TextSink>>,
    /// Told of harness agents' model calls and of a conversation becoming labelled.
    pub observer: Option<Arc<dyn Observer>>,
    /// What waits for the next safe point (steering, background notices).
    pub safe_points: Option<Arc<dyn SafePoints>>,
    /// The pinned package's hooks, asked when to compact ahead of the fit budget. `None` when
    /// early compaction is off (`context.auto_compact_at = 0`) or nothing is pinned.
    pub compact_hook: Option<PinnedHooks>,
    /// The effort the calls of a local model, and of the agent's own model wherever it runs,
    /// have when the program sets none.
    pub(crate) effort: Option<thinking::EffortNow>,
    /// Runs the program's tool calls through the engine's dispatch (the agent whose turn the
    /// harness runs). Without one, a tool call is checked and then answered `Unsupported`.
    pub dispatcher: Option<Arc<dyn Dispatcher>>,
    /// Whether `scope` has fewer tools than the agent `dispatcher` calls: a tool that runs other
    /// tools is then refused in every frame, as in one that has fewer tools than the session.
    pub tools_narrowed: bool,
    /// The class table's entries from the user's configuration (read-only MCP tools, MCP
    /// timeouts).
    pub classes: ClassTable,
    /// The session's `k_redact`: a labelled value the host shows (an approval's summary, an
    /// event's argument) is `[secret: <digest>]` under it. `None`: a key of the host's own,
    /// drawn when it is made.
    pub redact_key: Option<[u8; 32]>,
    /// The specs of the tools the agent has (its universe after its profile and the variant's
    /// edits): what a `model.chat` offers, met with the frame's tool set and the request's.
    pub tool_specs: Vec<imperium_api::ToolSpec>,
    /// What `session.info` answers.
    pub info: SessionFacts,
    /// The session's permission mode now, for `session.info`; `None` for a host no agent built.
    pub(crate) mode: Option<ModeNow>,
    /// The agent's latest plan (`session.plan`).
    pub plan: Option<Arc<Mutex<Option<imperium_protocol::session::Plan>>>>,
    /// What goes before the turn's message when `context.append_turn` or `context.append_task`
    /// appends it (RATIO-CTX-GATE): the load manifest, recalled memories and attached files, as a
    /// native turn's message has them. Empty for a host no agent built.
    pub(crate) preamble: crate::turn_message::TurnPreamble,
    /// Told of each text a model request carries that is labelled secret.
    pub watch: Option<Arc<dyn HarnessWatch>>,
    /// Whether the run's subagents are answered from recordings, which a replay asks before its
    /// tape.
    pub recorded_subagents: bool,
    /// The user's global memory and the environment's `Memory.md` (`memory.*`).
    pub memory: Option<crate::SessionMemory>,
    /// The task scopes of a program, with `harness.task_scope` on.
    pub scopes: Option<ProgramScopes>,
    /// The session's commitments (`commitments.*`); `None` answers them `Unsupported`.
    pub commitments: Option<AgentCommitments>,
    /// The user's secret paths while `ratio.secrets.enabled`; `None` labels nothing.
    pub secrecy: Option<Arc<imperium_policy::permissions::Secrecy>>,
    /// Checkpoints, rewinds and branches of the session (`session.checkpoint`, ...).
    pub checkpoints: Option<Arc<dyn crate::TurnCheckpoints>>,
    /// The harness aids' state as the turn starts, as JSON (`session.state`).
    pub(crate) aid_state: String,
    /// The messages waiting for later turns (`session.queued`).
    pub(crate) queued: Option<Arc<crate::queue::Inbox>>,
    /// The session's skills, plugins, MCP servers, files and artefacts (`tools.skills`, `context.store`,
    /// ...); `None` answers them `Unsupported`.
    pub session: Option<Arc<dyn SessionReads>>,
    /// Whether the session's commands run in a throwaway sandbox: a headless run's
    /// `eval.run_tests` runs nowhere else.
    pub throwaway_commands: bool,
    /// Set in a workflow run: where `session.emit("workflow", ...)` goes.
    pub workflow: Option<Arc<crate::workflow_run::WorkflowGuard>>,
    /// Whether the session has hooks, which may rewrite a call after the host classed it.
    pub hooked: bool,
    /// The testing host that answers a suite run's `eval.task` and `eval.fixture`: a task's
    /// `raw` is a `Json` value, which only Ratio's own host can build. `None` outside a suite.
    pub suite_task: Option<Arc<::ratio::interp::testing::TestingHost>>,
    /// What answers `meta.evaluate`; without it the call is refused.
    pub(crate) evaluation: Option<CandidateEvaluation>,
}

/// What `session.info` answers about the session the harness runs in.
#[derive(Debug, Clone, Default)]
pub struct SessionFacts {
    pub id: String,
    pub title: String,
    pub environment: String,
    pub folders: Vec<String>,
    /// The session's scratch folder, where it has one.
    pub scratch: Option<String>,
    pub model: String,
    pub turn_index: i64,
    /// `agents.max_steps`: the model calls a turn may make.
    pub max_steps: u32,
}

impl HostConfig {
    /// A session with no models, rooted at `turn`.
    pub fn new(runtime: tokio::runtime::Handle, scope: Scope) -> HostConfig {
        HostConfig {
            runtime,
            root: "turn".to_owned(),
            scope,
            models: Vec::new(),
            aliases: BTreeMap::new(),
            gate: None,
            usage: None,
            headless: false,
            harness_settings: BTreeMap::new(),
            changes: None,
            system_default: String::new(),
            system_default_spans: Vec::new(),
            history: Vec::new(),
            history_spans: HashMap::new(),
            context_accounting: None,
            entry_package: String::new(),
            entry_may_replace: false,
            text: None,
            observer: None,
            safe_points: None,
            compact_hook: None,
            effort: None,
            dispatcher: None,
            tools_narrowed: false,
            classes: ClassTable::default(),
            redact_key: None,
            tool_specs: Vec::new(),
            info: SessionFacts::default(),
            mode: None,
            plan: None,
            preamble: crate::turn_message::TurnPreamble::default(),
            watch: None,
            recorded_subagents: false,
            memory: None,
            scopes: None,
            commitments: None,
            secrecy: None,
            checkpoints: None,
            aid_state: String::new(),
            queued: None,
            session: None,
            throwaway_commands: false,
            workflow: None,
            hooked: false,
            suite_task: None,
            evaluation: None,
        }
    }
}

/// Imperium's host for Ratio turns.
pub struct RatioHost {
    runtime: tokio::runtime::Handle,
    root: String,
    scope: Scope,
    frames: FrameRecords,
    models: Vec<ModelEntry>,
    aliases: BTreeMap<String, String>,
    gate: Option<Arc<dyn BudgetGate>>,
    usage: Option<Arc<dyn UsageSink>>,
    headless: bool,
    settings: ops::Settings,
    desk: Arc<ApprovalDesk>,
    seed: Mutex<[u8; 32]>,
    events: Mutex<Vec<String>>,
    notices: Mutex<Vec<String>>,
    /// The kinds of dropped request options already noticed this session.
    dropped: Mutex<std::collections::BTreeSet<&'static str>>,
    record: Mutex<RunRecord>,
    convs: Conversations,
    fits: fit::Fits,
    compact_hook: Option<PinnedHooks>,
    system_default: (String, crate::breakdown::Spans),
    entry_package: String,
    entry_may_replace: bool,
    /// Whether this turn's message was appended to the main conversation.
    turn_appended: Mutex<bool>,
    /// The main conversation's latest reply was an answer, with no tool call: a harness agent's
    /// call from here on checks it, which the session is told once.
    answered: AtomicBool,
    /// This turn's `model.chat` requests.
    requests: Arc<call::TurnRequests>,
    text: Option<Arc<dyn TextSink>>,
    observer: Option<Arc<dyn Observer>>,
    safe_points: Option<Arc<dyn SafePoints>>,
    effort: Option<thinking::EffortNow>,
    /// Conversations whose labelling the observer was told of.
    announced: Mutex<std::collections::BTreeSet<i64>>,
    prepared: Mutex<Option<Arc<Prepared>>>,
    changes: Option<Arc<dyn crate::turn_changes::ChangeSource>>,
    dispatcher: Option<Arc<dyn Dispatcher>>,
    tools_narrowed: bool,
    classes: ClassTable,
    /// Set by `session.control stop`: every call in flight then drains.
    stopped: Arc<AtomicBool>,
    /// Numbers a program's own calls (`ratio-<n>`).
    calls: AtomicU64,
    /// The subagents the program started, by task id.
    subagents: Mutex<std::collections::BTreeMap<String, subagents::SubagentTask>>,
    redact_key: [u8; 32],
    tool_specs: Vec<imperium_api::ToolSpec>,
    context_accounting: Option<ContextAccounting>,
    info: SessionFacts,
    mode: Option<ModeNow>,
    plan: Option<Arc<Mutex<Option<imperium_protocol::session::Plan>>>>,
    preamble: crate::turn_message::TurnPreamble,
    watch: Option<Arc<dyn HarnessWatch>>,
    recorded_subagents: bool,
    /// The keys of the effects this host was asked for, while a replay watches
    /// ([`replay`]): those its tape did not answer.
    asked: Mutex<Option<std::collections::BTreeSet<String>>>,
    scopes: Option<ProgramScopes>,
    memory: Option<crate::SessionMemory>,
    commitments: Option<AgentCommitments>,
    secrecy: Option<Arc<imperium_policy::permissions::Secrecy>>,
    checkpoints: Option<Arc<dyn crate::TurnCheckpoints>>,
    aid_state: Mutex<serde_json::Value>,
    queued: Option<Arc<crate::queue::Inbox>>,
    approvals: approvals::TurnApprovals,
    /// The names of the memories this turn read (`memory.used`).
    memories_used: Mutex<Vec<String>>,
    /// The turn's input, as its `@turn` entry was given it (`session.turn`).
    turn_input: Mutex<Option<Value>>,
    session: Option<Arc<dyn SessionReads>>,
    throwaway_commands: bool,
    hooked: bool,
    suite_task: Option<Arc<::ratio::interp::testing::TestingHost>>,
    workflow: Option<Arc<crate::workflow_run::WorkflowGuard>>,
    evaluation: Option<CandidateEvaluation>,
    /// The artefacts this turn stored: how many, and their characters.
    stored: Mutex<(usize, usize)>,
}

impl std::fmt::Debug for RatioHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RatioHost")
            .field("models", &self.models)
            .field("headless", &self.headless)
            .finish_non_exhaustive()
    }
}

/// The key of the root agent's harness turn in [`RunEntries`]. No agent has this id, so
/// cancelling an agent by its id never reaches the root's turn: only [`cancel_runs`] does.
pub(crate) const ROOT_TURN: &str = "@turn";

/// Cancels every harness run of a session: the root's turn and each subagent's.
pub(crate) fn cancel_runs(runs: &RunEntries) {
    for run in lock(runs).values() {
        run.token.cancel();
    }
}

/// Cancels the root's harness turn, if one runs, and no subagent's run.
pub(crate) fn cancel_root_turn(runs: &RunEntries) {
    if let Some(run) = lock(runs).get(ROOT_TURN) {
        run.token.cancel();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 32 bytes from the operating system's generator.
fn fresh_seed() -> [u8; 32] {
    let mut seed = [0u8; 32];
    // A failed draw leaves zeros, and the seed carries no authority (it is on the tape).
    let _ = getrandom::fill(&mut seed);
    seed
}

/// The text a labelled value is shown as outside the daemon: `[secret: <digest>]`, the digest
/// HMAC-SHA-256 under the session's `k_redact` of the value's text, so the same secret is the
/// same placeholder within a session without revealing it, and a client cannot test a guess
/// without the key.
pub fn redacted(key: &[u8; 32], text: &str) -> String {
    format!(
        "[secret: {}]",
        ::ratio::tape::redaction_digest(key, text.as_bytes()).hex()
    )
}

/// The text a value stands for when it is redacted: its text, else its rendering.
fn value_text(value: &Value) -> String {
    match value.as_text() {
        Some(text) => text.to_owned(),
        None => format!("{value:?}"),
    }
}

fn ready<T: Send + 'static>(r: Result<T, HostError>) -> HostFuture<Result<T, HostError>> {
    Box::pin(std::future::ready(r))
}

fn labelled_args(args: &[(Arc<str>, Value)]) -> bool {
    args.iter().any(|(_, v)| !v.scan().is_empty())
}

/// What a host without a dispatcher answers for a tool call: nothing could run it.
fn no_tools(tool: &str) -> HostError {
    HostError::unsupported(format!(
        "`{tool}`: this session runs no Ratio program's tool calls (it has no dispatcher)"
    ))
}

impl RatioHost {
    /// `turn.changes`: the files the turn has changed, from the session's checkpoint. Read
    /// only; the frame's scope must allow the tool, and the source leaves out what the agent
    /// could not read through its tools.
    fn turn_changes(&self) -> HostFuture<Result<ToolOutcome, HostError>> {
        let tool = crate::turn_changes::TOOL;
        let Some(source) = self.changes.clone() else {
            return ready(Err(HostError::NotFound {
                message: format!("no tool `{tool}`: this session has no change set"),
            }));
        };
        self.spawn(async move {
            let report = source
                .changes()
                .await
                .map_err(|message| HostError::Invalid {
                    message: format!("`{tool}`: {message}"),
                })?;
            let value = Value::record(vec![
                ("call_id", Value::text(tool)),
                ("name", Value::text(tool)),
                ("text", Value::text(&report.to_json())),
            ])
            .map_err(|fault| HostError::Invalid {
                message: format!("`{tool}`: the result is too large to return ({fault:?})"),
            })?;
            Ok(ToolOutcome { value })
        })
    }

    pub(super) fn has_changes(&self) -> bool {
        self.changes.is_some()
    }

    pub fn new(config: HostConfig) -> Arc<RatioHost> {
        let convs = Conversations::new_with_system_spans(
            config.system_default.clone(),
            config.system_default_spans.clone(),
        );
        convs.seed_main_with_spans(config.history, config.history_spans);
        Arc::new(RatioHost {
            runtime: config.runtime,
            frames: FrameRecords::new(&config.root, config.scope.clone()),
            root: config.root,
            scope: config.scope,
            models: config.models,
            aliases: config.aliases,
            gate: config.gate,
            usage: config.usage,
            headless: config.headless,
            settings: Arc::new(config.harness_settings),
            desk: Arc::new(ApprovalDesk::default()),
            seed: Mutex::new(fresh_seed()),
            events: Mutex::new(Vec::new()),
            notices: Mutex::new(Vec::new()),
            dropped: Mutex::new(std::collections::BTreeSet::new()),
            record: Mutex::new(RunRecord::default()),
            convs,
            fits: fit::Fits::default(),
            compact_hook: config.compact_hook,
            system_default: (config.system_default, config.system_default_spans),
            entry_package: config.entry_package,
            entry_may_replace: config.entry_may_replace,
            turn_appended: Mutex::new(false),
            answered: AtomicBool::new(false),
            requests: Arc::default(),
            text: config.text,
            observer: config.observer,
            safe_points: config.safe_points,
            effort: config.effort,
            announced: Mutex::new(std::collections::BTreeSet::new()),
            prepared: Mutex::new(None),
            changes: config.changes,
            dispatcher: config.dispatcher,
            tools_narrowed: config.tools_narrowed,
            classes: config.classes,
            stopped: Arc::new(AtomicBool::new(false)),
            calls: AtomicU64::new(0),
            subagents: Mutex::default(),
            redact_key: config.redact_key.unwrap_or_else(fresh_seed),
            tool_specs: config.tool_specs,
            context_accounting: config.context_accounting,
            info: config.info,
            mode: config.mode,
            plan: config.plan,
            preamble: config.preamble,
            watch: config.watch,
            recorded_subagents: config.recorded_subagents,
            asked: Mutex::new(None),
            scopes: config.scopes,
            memory: config.memory,
            commitments: config.commitments,
            secrecy: config.secrecy,
            checkpoints: config.checkpoints,
            aid_state: Mutex::new(serde_json::from_str(&config.aid_state).unwrap_or_default()),
            queued: config.queued,
            approvals: approvals::TurnApprovals::default(),
            memories_used: Mutex::new(Vec::new()),
            turn_input: Mutex::new(None),
            session: config.session,
            throwaway_commands: config.throwaway_commands,
            workflow: config.workflow,
            hooked: config.hooked,
            suite_task: config.suite_task,
            evaluation: config.evaluation,
            stored: Mutex::new((0, 0)),
        })
    }

    /// `session.control stop`: every call in flight drains, whatever its class.
    pub fn stop_session(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// The class table this host answers `tool_class` from.
    pub fn classes(&self) -> &ClassTable {
        &self.classes
    }

    /// The session's scope, as the host was made with it.
    pub fn session_scope(&self) -> Scope {
        self.scope.clone()
    }

    /// The root of the session's frame paths.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The session's approvals, for its clients.
    pub fn desk(&self) -> &ApprovalDesk {
        &self.desk
    }

    /// Imperium pins what it loaded: packages by name and IR hash (imports included), the
    /// harnesses their frames may enter and their `with` block sites. Only these open harness
    /// and block frames.
    pub fn load_packages(
        &self,
        packages: impl IntoIterator<Item = (Arc<str>, [u8; 32])>,
        harnesses: impl IntoIterator<Item = FrameOrigin>,
        blocks: impl IntoIterator<Item = ([u8; 32], u32)>,
    ) {
        self.frames.load(packages, harnesses, blocks);
    }

    /// Pins everything a prepared program loads (`Prepared::loaded`).
    pub fn load(&self, prepared: &Arc<Prepared>) {
        let loaded = prepared.loaded();
        self.load_packages(loaded.packages, loaded.harnesses, loaded.blocks);
        *lock(&self.prepared) = Some(Arc::clone(prepared));
    }

    /// Imperium starts a harness entry (the turn's): its frame, which opens on the evaluation's
    /// first step, is accepted once, at the session's path.
    pub fn start_entry(&self, origin: FrameOrigin) {
        self.frames.start_entry(origin);
    }

    /// Whether a model call of this turn was not sent because its conversation does not fit the
    /// context window.
    pub(crate) fn context_blocked(&self) -> bool {
        self.requests.blocked()
    }

    /// The `model.chat` requests of this turn.
    pub(crate) fn model_calls(&self) -> u32 {
        self.requests.made()
    }

    /// A new turn: a fresh seed from the operating system's generator.
    pub fn new_turn(&self) {
        *lock(&self.seed) = fresh_seed();
        *lock(&self.turn_appended) = false;
        self.answered.store(false, Ordering::SeqCst);
        self.requests.clear();
        lock(&self.memories_used).clear();
        *lock(&self.turn_input) = None;
        *lock(&self.stored) = (0, 0);
        self.approvals.new_turn();
        self.convs.new_turn();
    }

    /// Seeds this turn's random draws, for a suite run seeded by Ratio's `run_seed`. Call it
    /// after [`new_turn`](Self::new_turn), which draws a fresh seed.
    pub fn seed_turn(&self, seed: [u8; 32]) {
        *lock(&self.seed) = seed;
    }

    /// What the turn's `@turn` entry is started with, for `session.turn`.
    fn note_turn_input(&self, turn: Value) {
        *lock(&self.turn_input) = Some(turn);
    }

    /// The session's conversations.
    pub fn conversations(&self) -> &Conversations {
        &self.convs
    }

    /// Every frame opened so far, with the permission mode it opened with.
    pub fn opened_frames(&self) -> Vec<(String, Mode)> {
        self.frames.opened()
    }

    /// The output-only events shown so far (logs, traces), labelled parts redacted.
    pub fn events(&self) -> Vec<String> {
        lock(&self.events).clone()
    }

    /// The notices the host left for the session (a refused main system prompt).
    pub fn notices(&self) -> Vec<String> {
        lock(&self.notices).clone()
    }

    /// The notices left since the last call, taken: a turn's outcome carries only its own.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.notices))
    }

    /// What the program recorded through `eval.label` and `eval.metric`.
    pub fn run_record(&self) -> RunRecord {
        lock(&self.record).clone()
    }

    /// The labels the main conversation holds now.
    pub fn main_labels(&self) -> Labels {
        self.convs.labels(MAIN_CONVERSATION).unwrap_or(Labels::NONE)
    }

    /// The main conversation as the program appended to it.
    pub fn main_conversation(&self) -> Vec<MainMessage> {
        self.convs
            .main_messages()
            .into_iter()
            .map(|m| MainMessage {
                role: m.role,
                text: m.text,
            })
            .collect()
    }

    fn record(&self) -> MutexGuard<'_, RunRecord> {
        lock(&self.record)
    }

    fn append_main(&self, role: &'static str, text: String, labels: Labels) {
        let _ = self
            .convs
            .append("", MAIN_CONVERSATION, ConvMessage::new(role, text, labels));
        self.note_labelled(MAIN_CONVERSATION);
    }

    /// Tells the observer when a conversation holds its first labelled message.
    fn note_labelled(&self, conv: i64) {
        if let Some(observer) = &self.observer
            && let Some((message, labels)) = self.convs.first_labelled(conv)
            && lock(&self.announced).insert(conv)
        {
            observer.conversation_labelled(conv, message, labels.bits());
        }
    }

    /// Tells the watch each text of a chat request that is labelled secret: the labelled
    /// messages, or the whole conversation when the label is on it and on no message.
    fn tell_labelled(&self, view: &ConvView) {
        let Some(watch) = self.watch.as_ref().filter(|_| !view.labels.is_empty()) else {
            return;
        };
        let whole = view.messages.iter().all(|m| m.labels.is_empty());
        if whole {
            watch.labelled(&view.system);
        }
        for message in &view.messages {
            if whole || !message.labels.is_empty() {
                watch.labelled(&message.text);
                for call in &message.calls {
                    watch.labelled(&call.arguments);
                }
            }
        }
    }

    /// The size of an event's `data`, as JSON.
    fn event_bytes(&self, event: &RatioEvent) -> usize {
        let Some((_, data)) = event.args.iter().find(|(n, _)| &**n == "data") else {
            return 0;
        };
        match lock(&self.prepared).clone() {
            Some(prepared) => ::ratio::interp::to_json_text(&prepared, data).len(),
            None => value_text(data).len(),
        }
    }

    fn notice(&self, message: String) {
        let mut notices = lock(&self.notices);
        if notices.len() < MAX_EVENTS {
            notices.push(message);
        }
    }

    /// The entry a program names, by its name or an alias of it.
    fn model(&self, name: &str) -> Result<&ModelEntry, HostError> {
        let name = self.aliases.get(name).map_or(name, String::as_str);
        self.models
            .iter()
            .find(|m| m.name == name)
            .ok_or_else(|| HostError::NotFound {
                message: format!("no model `{name}` in this session"),
            })
    }

    /// A model's name from a `ModelRef` value (its text, or a `Named { id }`).
    fn model_name(&self, value: &Value) -> Option<String> {
        if let Some(text) = value.as_text() {
            return Some(text.to_owned());
        }
        let prepared = lock(&self.prepared).clone()?;
        let json = ::ratio::interp::to_json_text(&prepared, value);
        serde_json::from_str::<serde_json::Value>(&json)
            .ok()
            .as_ref()
            .and_then(ops::model_name_of)
    }

    /// The frame's model, else the session's first.
    fn frame_model(&self, frame: &FrameCtx) -> Option<&ModelEntry> {
        frame
            .settings
            .model
            .as_ref()
            .and_then(|v| self.model_name(v))
            .and_then(|n| self.model(&n).ok())
            .or_else(|| self.models.first())
    }

    /// Whether the frame at `path` has someone to ask, by Imperium's record.
    fn attended(&self, frame: &FrameCtx) -> bool {
        self.frames
            .scope_of(&frame.path)
            .is_some_and(|s| s.attended)
    }

    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, HostError>> + Send + 'static,
    ) -> HostFuture<Result<T, HostError>> {
        let task = Task {
            handle: self.runtime.spawn(work),
            abort_on_drop: true,
        };
        Box::pin(async move {
            task.await.unwrap_or_else(|e| {
                Err(HostError::Invalid {
                    message: format!("the host's task ended: {e}"),
                })
            })
        })
    }

    /// Waits for the user's answer, or withdraws the request (atomically with the answer)
    /// when the token fires or the deadline passes.
    async fn wait_for_answer(
        &self,
        pending: Pending,
        cx: &EffectCtx,
        what: &str,
    ) -> Result<Answer, HostError> {
        let Pending { id, mut receiver } = pending;
        let answered = tokio::select! {
            a = &mut receiver => Some(a.ok()),
            () = cx.cancel.cancelled() => None,
            () = sleep_until(cx.deadline) => None,
        };
        let answer = match answered {
            Some(a) => a,
            None if self.desk.withdraw(id) => {
                return Err(if cx.cancel.is_cancelled() {
                    HostError::Cancelled(::ratio::host::CancelOutcome::Withdrawn)
                } else {
                    HostError::Timeout {
                        message: format!("`{what}` passed its deadline"),
                    }
                });
            }
            // The answer won the race.
            None => receiver.await.ok(),
        };
        answer.ok_or_else(|| HostError::Denied {
            by: DeniedBy::User,
            message: format!("the approval of `{what}` was dropped"),
        })
    }
}

/// Removes a pending approval from the desk when its call is dropped unanswered (an answered
/// or withdrawn one is already gone, and this does nothing).
struct Withdraw {
    host: Arc<RatioHost>,
    id: u64,
}

impl Drop for Withdraw {
    fn drop(&mut self) {
        self.host.desk.withdraw(self.id);
    }
}
