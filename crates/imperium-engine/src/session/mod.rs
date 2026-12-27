mod effort;
mod emitter;
mod handle;
mod history;
mod latch;
mod pins;
mod recover;
mod run;
mod shared;
#[cfg(test)]
mod tests;
mod turns;

pub use effort::EffortSent;
pub(crate) use effort::SessionEffort;
use emitter::*;
pub use emitter::{
    ConversationFault, Recovery, conversation_fault, forget_running_turn_of, recover_conversation,
};
pub(crate) use emitter::{Emitter, PermissionBroker, QuestionBroker, Reply, Resolved, lock};
use history::*;
use latch::Latch;
pub use run::cut_off_by_restart;
use run::*;
pub(crate) use shared::Shared;
use shared::*;
use turns::*;
pub use turns::{AGENT_SCHEDULE_SENDER, CANCEL_GRACE};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use imperium_api::{Effort, PermissionMode, ToolProvider};
use imperium_cloud_client::key::StreamRedactor;
use imperium_config::MemoryCloud;
use imperium_config::RoutingSettings;
use imperium_protocol::methods::SessionHold;
use imperium_protocol::session::{
    AgentEvent, AgentSummary, Attachment, ExtensionKind, KnowledgeCard, PauseCause,
    PermissionDecision, QueuedMessage, ROOT_AGENT, ResumePolicy, SendMode, SessionEvent,
    SessionStatus,
};
use imperium_tools::Workspace;
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

use imperium_config::{Enforce, MemorySettings, WritePolicy};
use imperium_extensions::{Extensions, HookEvent, Verdict};
use imperium_memory::environment::EnvironmentMemory;
use imperium_memory::fused;
use imperium_memory::policy::Cloud;
use imperium_memory::retrieval::Embedder;
use imperium_memory::{Scope, Store};
use imperium_models::ChatClients;
use imperium_workflow::ContextIndex;
use serde_json::json;

use imperium_protocol::methods::ContextFit;

use crate::agent::Agent;
use crate::agents::{AgentStore, agents_dir};
use crate::artefacts::Artefacts;
use crate::breakdown::TokenCounter;
use crate::bridge::{BridgeResults, BridgeWait};
use crate::compact::SwitchError;
use crate::journal::Journal;
use crate::queue::{Inboxes, QueueError};
use crate::quiet::{Background, RunNow};
use crate::status::Controls;
use crate::{CatalogModel, ResolvedModel, SessionLauncher};
use imperium_api::LocalModels;

/// Chunk subagents of `delegate_chunks` that run at once in a session; the rest wait.
const MAX_PARALLEL_CHUNKS: usize = 4;
/// Events kept for slow subscribers before they start missing some.
const EVENT_BUFFER: usize = 1024;

/// Everything a session needs to start.
#[derive(Debug)]
pub struct SessionConfig {
    pub id: String,
    pub workspace: Workspace,
    /// How hard models that can reason think, until [`Session::set_effort`] changes it.
    pub effort: Effort,
    /// The root agent's model, and the fallback for subagents. `None` starts the session
    /// without one: messages wait (status `needs_model`) until [`Session::set_model`] gives it
    /// one.
    pub model: Option<ResolvedModel>,
    /// Models subagents may be routed to.
    pub catalog: Vec<CatalogModel>,
    pub routing: RoutingSettings,
    /// Model clients by endpoint kind.
    pub clients: ChatClients,
    /// The supervised local runtime, when one is configured.
    pub local: Option<Arc<dyn LocalModels>>,
    /// Tools beyond the agent's own (web, browser, media, MCP servers), in the order offered.
    pub tools: Vec<Arc<dyn ToolProvider>>,
    /// Shown to the user when the session starts, such as servers that were left out.
    pub notices: Vec<String>,
    /// Skills, hooks, and slash commands.
    pub extensions: Extensions,
    /// Global memory and the session's environment memory, when enabled.
    pub memory: Option<SessionMemory>,
    /// Workflow packs and project instructions, when enabled.
    pub context: Option<Arc<ContextIndex>>,
    pub enforce: Enforce,
    /// Tools that run without asking, as if the user had allowed them for the session (for
    /// unattended sessions such as auto-fix, in their own worktree).
    pub pre_approved: Vec<String>,
    /// For a project agent: starts sessions with the `start_session` tool.
    pub launcher: Option<Arc<dyn SessionLauncher>>,
    /// Extra instructions for the root agent, after its standard ones.
    pub instructions: Option<String>,
    /// The root agent's personality block (`imperium_workflow::Personality::instructions`),
    /// placed after its reply rules. Subagents and side calls never get it. Fixed for the
    /// session's run; a resumed session gets the one current when it resumes.
    pub personality: Option<String>,
    /// Continue a session from its journal and saved conversation (after a daemon restart).
    pub resume: bool,
    /// How turns wait when usage runs out, unless the session overrides it.
    pub resume_policy: ResumePolicy,
    /// Model calls one turn may make; 0 is no cap (`agents.max_steps`).
    pub max_steps: u32,
    /// Loop detection for each turn (`agents.loop_*`).
    pub loop_guard: crate::LoopGuardConfig,
    /// Compact the root conversation at the start of a turn when it has grown past the model's
    /// context budget (for long-lived sessions such as an environment's persistent agent).
    pub auto_compact: bool,
    /// Compact an agent's conversation mid-turn when the next model call would read this share
    /// of its model's context window (`context.auto_compact_at`); `None` or 0 turns it off.
    pub auto_compact_at: Option<f64>,
    /// The harness aids for small models: de-referencing, state, hints, asking (`[harness]`).
    pub harness: imperium_config::HarnessSettings,
    /// Describing images for models that cannot see them (`[attachments]`).
    pub attachments: imperium_config::AttachmentSettings,
    /// The classifier behind the `auto` permission mode (`[permissions.auto]`).
    pub auto_permissions: imperium_config::AutoPermissionSettings,
    /// Whether a person reads the session's turns. False for background sessions, ones with
    /// pre-approved tools, and project or persistent agents: the aids that talk to a person
    /// (the rewrite, hints, `request_clarification`) stay off there.
    pub attended: bool,
    /// Keep every agent's state (a subagent's conversation included) in
    /// `<journal>.agents/`, so finished subagents can be resumed after a restart
    /// (`sessions.agent_state_keep`). Off, it is kept in memory while the session runs.
    pub keep_agent_state: bool,
    pub journal_path: PathBuf,
    /// Set for a session a schedule or a project agent started: its local model calls rank below
    /// the user's, and it pauses at a step boundary while the machine is busy.
    pub background: Option<Background>,
    /// Told when each root turn starts and ends, so the daemon can checkpoint the session's
    /// files (`None`: no checkpoints).
    pub checkpoints: Option<Arc<dyn crate::TurnCheckpoints>>,
    /// Asked before every model call and subagent spawn, so a used-up budget stops a turn
    /// that is already running (`None`: no budgets).
    pub budget_gate: Option<Arc<dyn crate::BudgetGate>>,
    /// Knowledge agents: their settings, and a check of their models (`[knowledge]`).
    pub knowledge: crate::KnowledgeConfig,
}

/// Hooks beyond [`SessionConfig`] that only an evaluation harness uses.
#[derive(Debug, Clone, Default)]
pub struct SessionOptions {
    /// A turn a restart cut off is not continued: whatever held it to its limits is gone.
    pub end_cut_off: bool,
    /// Answers every subagent from recordings instead of running it (no model calls for
    /// subagents).
    pub replay: Option<Arc<dyn crate::SubagentReplay>>,
    /// Optional host-owned storage for Doctrine result pointers.
    pub report_inbox: Option<Arc<dyn crate::ReportInbox>>,
    /// Keeps the root agent's waiting messages outside the journal (a persistent agent's inbox).
    pub queue_store: Option<Arc<dyn crate::QueueStore>>,
    /// A local creator's scoped approval, held in memory for this session.
    pub permission_envelope: Option<imperium_protocol::methods::PermissionEnvelope>,
    /// The canonical workspace root frozen when the host authorized the envelope.
    pub permission_envelope_root: Option<std::path::PathBuf>,
    /// Runs this agent file as the root agent instead of the standard one.
    pub root_agent: Option<imperium_extensions::AgentDef>,
    /// A harness variant's edits of the root agent's tools (drops, renames, descriptions and
    /// the core), applied where the engine builds a request and reversed where a reply
    /// arrives.
    pub tool_edits: imperium_protocol::methods::ToolEdits,
    /// Told what the root agent's tools are and which of them it reaches on demand.
    pub tool_watch: Option<Arc<dyn crate::ToolWatch>>,
    /// Whether nobody can answer a permission request in this session: the host answers each
    /// with a deny (a headless evaluation). The model is then told that, not that a user
    /// declined.
    pub headless: bool,
    /// Runs the root agent's turns as this Ratio harness instead of the native loop.
    pub ratio_harness: Option<Arc<crate::ratio::Harness>>,
    /// The user's binding of escalation, a takeover of a subagent task that keeps being rejected.
    /// `None` (the default) binds nothing: the engine records and emits nothing for it.
    pub escalation: Option<crate::escalation::EscalationConfig>,
    /// Resolves the Ratio harness a subagent names (`spawn_agent`'s `harness`, an agent file's
    /// `harness`). Without one, no subagent runs a harness.
    pub subagent_harnesses: Option<Arc<dyn crate::ratio::SubagentHarnesses>>,
    /// Lets the root agent write harnesses and run them contained (`write_harness`,
    /// `run_harness`). Without it, the default, neither tool exists.
    pub authored: Option<crate::ratio::AuthoredConfig>,
    /// The folder of the environment's harness candidates. Without it, the default, no
    /// candidate tool exists.
    pub candidate_dir: Option<PathBuf>,
    /// Starts the programs of `run_script` (code mode). Without one the tool is never offered,
    /// whatever `harness.code_mode` says.
    pub script: Option<Arc<dyn imperium_script::ScriptRunner>>,
    /// The runner's worker is OS-confined, so programs start even where the workspace allows no
    /// host process (evaluation sessions). Commands a program calls stay refused there.
    pub script_confined: bool,
    /// Held by every read a step runs ahead together before it reads (tests only).
    #[cfg(feature = "testing")]
    pub read_gate: Option<Arc<dyn crate::ReadGate>>,
}

/// The answer to a model switch or a compaction.
type FitReply = oneshot::Sender<Result<ContextFit, SwitchError>>;

#[derive(Debug)]
enum Command {
    /// A message for the root agent: it starts a turn when the agent is idle, and otherwise
    /// waits in its queue (or, steering, joins the running turn).
    Message(QueuedMessage),
    Respond {
        request_id: u64,
        decision: PermissionDecision,
    },
    /// Switch the root agent's model before the next turn.
    SetModel {
        model: Box<ResolvedModel>,
        /// Ask the model switched from to summarise before the switch, once.
        summarize_with_previous: bool,
        reply: FitReply,
    },
    /// Wakes an idle session to take the model waiting in its controls; a busy one takes it
    /// at the turn boundary.
    ApplyNextModel,
    /// Lift the secret labels of the root agent's conversation, as the user confirmed. Refused
    /// while a turn runs.
    Declassify {
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Compact the root agent's conversation now.
    Compact { reply: FitReply },
    /// Run the root agent's next turns as this Ratio harness (`None`: the native loop).
    /// Refused while a turn runs.
    SetHarness {
        harness: Option<Arc<crate::ratio::Harness>>,
        reply: oneshot::Sender<Result<(), SwitchError>>,
    },
    Answer {
        request_id: u64,
        answers: Vec<String>,
    },
    /// A tool call an outside caller sent through the MCP bridge: it runs between turns.
    RunTool(BridgedRun),
    /// End the root agent's running turn now. `reply` hears whether there was one, once it has
    /// ended and its conversation is saved.
    CancelTurn {
        cause: imperium_protocol::session::StopCause,
        reply: oneshot::Sender<bool>,
    },
}

/// A bridged tool call, queued for the root agent. Its result goes to the session's
/// [`BridgeResults`] under `id`.
#[derive(Debug)]
struct BridgedRun {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the session has stopped")]
pub struct SessionClosed;

/// Why a bridged tool call was not started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BridgeError {
    /// The tool is not one the bridge runs, or writes are not allowed.
    #[error("{0}")]
    NotBridged(String),
    #[error("the session has stopped")]
    Closed,
    #[error("too many bridged calls are waiting; try again when they finish")]
    TooMany,
}

/// Handle to a running session. Its root agent and every subagent are separate tasks on the
/// daemon's multi-threaded runtime, so agents run in parallel across cores. Dropping every
/// handle stops the session after its current turn.
#[derive(Debug)]
pub struct Session {
    id: String,
    /// The root agent's model spec, updated when it is switched; `None` until it has one.
    model: Arc<Mutex<Option<String>>>,
    effort: SessionEffort,
    project_dir: String,
    isolation: String,
    envelope_expiry: Option<u64>,
    /// The folders, grants, and sandbox the session's tools work in.
    workspace: Workspace,
    controls: Arc<Controls>,
    emitter: Arc<Emitter>,
    commands: mpsc::UnboundedSender<Command>,
    events: broadcast::Sender<AgentEvent>,
    /// Every event so far, so late subscribers can catch up.
    history: History,
    /// The last id a request of an earlier run may have; 0 in a new session.
    requests_before: u64,
    /// How many events of the history an earlier run recorded; 0 in a new session.
    replayed: usize,
    background: bool,
    inboxes: Arc<Inboxes>,
    agents: Arc<AgentStore>,
    shared: SharedSlot,
    /// Bridged tool calls: the ones running and the results waiting to be collected.
    bridge: Arc<BridgeResults>,
    /// Where the session's scopes are stored, beside which its kept turns lie.
    scopes_dir: PathBuf,
    _task: JoinHandle<()>,
}

/// The session's shared state, once its task has started its tool providers.
#[derive(Clone, Default)]
struct SharedSlot(Arc<OnceLock<Arc<Shared>>>);

impl std::fmt::Debug for SharedSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedSlot")
            .field("started", &self.0.get().is_some())
            .finish()
    }
}

/// A random 16-hex-digit session id.
pub fn new_session_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A restart ends what the earlier run left open: the browser goes back to the agent (the user's
/// takeover does not survive it) and the preview's page, whose server stopped with the old
/// run, is closed. Clients replaying the history then see neither as still in force.
fn reset_after_restart(emitter: &Emitter, history: &History) {
    let (mut user_drives, mut previewing) = (false, false);
    for event in history.lock().iter() {
        match &event.event {
            SessionEvent::BrowserControl { user } => user_drives = *user,
            SessionEvent::PreviewChanged { url, .. } => previewing = url.is_some(),
            _ => {}
        }
    }
    if user_drives {
        emitter.emit_raw(ROOT_AGENT, SessionEvent::BrowserControl { user: false });
    }
    if previewing {
        emitter.emit_raw(
            ROOT_AGENT,
            SessionEvent::PreviewChanged {
                url: None,
                command: None,
            },
        );
    }
}

/// A session's memory: the global store, its environment's `Memory.md`, and the user's memory settings.
#[derive(Debug, Clone)]
pub struct SessionMemory {
    pub store: Store,
    pub settings: MemorySettings,
    /// The `Memory.md` of the session's environment, when it is in one on this machine.
    pub environment: Option<EnvironmentMemory>,
    /// The embedding model of `memory.embedding_model`, for the vector arm of retrieval.
    pub embedder: Option<Arc<dyn Embedder>>,
}

/// How long a retrieval waits for the embedding model before it goes on without it.
const EMBED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The vectors of `texts`, or `None` when the call fails or takes too long. It runs on a thread
/// of its own, since retrieval is called from the runtime's threads.
fn embed_within(embedder: &Arc<dyn Embedder>, texts: &[String]) -> Option<Vec<Vec<f32>>> {
    let (answer, answered) = std::sync::mpsc::channel();
    let runtime = tokio::runtime::Handle::try_current().ok();
    let (embedder, texts) = (Arc::clone(embedder), texts.to_vec());
    std::thread::spawn(move || {
        let _runtime = runtime.as_ref().map(tokio::runtime::Handle::enter);
        let _ = answer.send(embedder.embed(&texts));
    });
    match answered.recv_timeout(EMBED_TIMEOUT) {
        Ok(Ok(vectors)) => Some(vectors),
        _ => {
            tracing::warn!("the embedding model did not answer; memories are searched without it");
            None
        }
    }
}

impl SessionMemory {
    /// What `entry` names that is gone ([`imperium_memory::stale`]). Only in an environment on
    /// this machine.
    pub(crate) fn missing(
        &self,
        entry: &imperium_memory::Entry,
        workspace: &Workspace,
    ) -> Option<String> {
        if self.environment.is_none() || workspace.runtime().is_some() {
            return None;
        }
        let sessions = self
            .store
            .dir(Scope::Global)
            .and_then(std::path::Path::parent)
            .and_then(std::path::Path::parent)
            .map(|data| data.join("sessions"));
        imperium_memory::stale::missing(entry, &workspace.roots(), sessions.as_deref())
    }

    /// Those of `pool` that bear on `text` ([`fused::retrieve`]). `send` says whether this
    /// conversation's text may reach the embedding model at all; `memory.cloud` decides too.
    pub(crate) fn retrieve(
        &self,
        pool: &[imperium_memory::Entry],
        text: &str,
        limit: usize,
        send: bool,
    ) -> Vec<imperium_memory::Entry> {
        let cloud = match self.settings.cloud {
            MemoryCloud::Allow => Cloud::Allow,
            MemoryCloud::IndexOnly => Cloud::IndexOnly,
            MemoryCloud::Deny => Cloud::Deny,
        };
        let query = fused::Query {
            text,
            paths: &[],
            limit,
            cloud,
        };
        let embedder = self.embedder.as_ref().filter(|_| send);
        let cache = self
            .store
            .dir(Scope::Global)
            .and_then(std::path::Path::parent)
            .map(|memory| memory.join("vectors.json"));
        let Some((embedder, cache)) = embedder.zip(cache) else {
            return fused::retrieve(pool, &query, None);
        };
        let embed = |texts: &[String]| embed_within(embedder, texts);
        let vectors = fused::Vectors {
            model: embedder.model(),
            cache,
            embed: &embed,
        };
        fused::retrieve(pool, &query, Some(&vectors))
    }

    pub(crate) fn environment_policy(&self) -> WritePolicy {
        self.settings.write.environment
    }

    pub(crate) fn policy(&self, scope: Scope) -> WritePolicy {
        let write = &self.settings.write;
        match scope {
            Scope::Global => write.global,
            Scope::Environment => write.environment,
        }
    }
}

/// Roughly four characters a token, for budgets given in tokens.
const CHARS_PER_TOKEN: usize = 4;
