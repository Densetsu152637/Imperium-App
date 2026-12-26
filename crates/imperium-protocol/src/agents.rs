//! Persistent agents of an environment: zero or more per environment, each with a name and a
//! role, each keeping one session that is always available (see
//! docs/14-projects-and-automation.md#persistent-agents-implemented).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::initiative::Initiative;
use crate::methods::{Accepted, EnvironmentInfo, Method};

/// Which of a kind of outside tool an agent may use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ToolAccess {
    // Everything the environment and session offer: no extra restriction.
    #[default]
    All,
    // None of them.
    None,
    // Only the ones named next to it.
    Named,
}

/// What an agent may use beyond the environment's own permissions. A profile only narrows: it
/// hides tools the agent would have had and refuses calls to them, and grants nothing the
/// environment, its permission mode or the safety floor deny. The default restricts nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentPermissions {
    // MCP servers (by their names in the configuration).
    #[serde(default)]
    pub mcp: ToolAccess,
    // The servers allowed when `mcp` is `named`.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    // Plugins the agent may activate and use the tools of.
    #[serde(default)]
    pub plugins: ToolAccess,
    // The plugins allowed when `plugins` is `named`.
    #[serde(default)]
    pub plugin_names: Vec<String>,
    // Local files only: no web, browser, search, media, MCP, plugin or other integration tools
    // and no commands, with file tools kept to the environment's folders and the agent's
    // scratch folder. Overrides the two lists above.
    #[serde(default)]
    pub local_files_only: bool,
}

/// One persistent agent of an environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgent {
    pub id: String,
    /// Shown as the agent's session title and in the environment window; unique within the
    /// environment (ignoring case).
    pub name: String,
    /// What the agent is for, added to its instructions ("Keep the roadmap current"); may be
    /// empty.
    #[serde(default)]
    pub role: String,
    /// The agent's session id once it has started; kept when its session is archived.
    #[serde(default)]
    pub session_id: Option<String>,
    /// How much initiative the agent takes: `off` (the default, for new agents too), `suggest`
    /// or `act` (docs/14, Initiative). Nothing proactive happens unless it is turned on.
    #[serde(default)]
    pub initiative: Initiative,
    /// What the agent may use beyond the environment's own permissions; also binds the
    /// sessions and subagents it starts.
    #[serde(default)]
    pub permissions: AgentPermissions,
    /// The model the agent's session runs on: a model table id, an `<endpoint>:<model>` spec or
    /// a model's alias. None (the default) means the default model. An agent whose model cannot
    /// be used is not started, never run on another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    /// Why the agent is not running, when its last start failed; filled in by
    /// `environments.list` and `environments.agent_list`, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start_error: Option<String>,
    /// The permission mode the agent is fixed to; none follows the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(
        optional,
        type = "\"ask\" | \"default\" | \"auto\" | \"accept_edits\" | \"plan\" | \"dont_ask\" | \"full\""
    )]
    pub permission_mode: Option<String>,
    /// The effort the agent is fixed to; none follows the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "\"low\" | \"medium\" | \"high\" | \"max\"")]
    pub effort: Option<String>,
    /// Minutes before an unanswered request of an unattended turn is denied; none is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request_expiry_minutes: Option<u32>,
    /// Sessions it may run at once; none is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_concurrent: Option<u32>,
    /// Sessions it may start in a day; none is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_per_day: Option<u32>,
    /// Where the agent stands; filled in when listed, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub status: Option<PersistentAgentStatus>,
    /// When it was deleted, for a deleted agent listed with `include_deleted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub deleted_at: Option<u64>,
}

/// `environments.agent_list`: the environment's persistent agents.
#[derive(Debug)]
pub struct EnvironmentAgentList;

impl Method for EnvironmentAgentList {
    const NAME: &'static str = "environments.agent_list";
    type Params = EnvironmentAgentListParams;
    type Result = EnvironmentAgentListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgentListParams {
    pub environment_id: String,
    /// Also list deleted agents that can still be restored.
    #[serde(default)]
    pub include_deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgentListResult {
    pub agents: Vec<EnvironmentAgent>,
}

/// `environments.agent_create`: adds a persistent agent. It starts at once (or as soon as the
/// environment has a folder). A new environment has none.
#[derive(Debug)]
pub struct EnvironmentAgentCreate;

impl Method for EnvironmentAgentCreate {
    const NAME: &'static str = "environments.agent_create";
    type Params = EnvironmentAgentCreateParams;
    type Result = EnvironmentAgentCreated;
}

/// The agent that was added, and whether it is running. An agent that could not start (the
/// environment has no folder yet, no model is configured) is still added and starts when the
/// cause is fixed; `reason` says what is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgentCreated {
    #[serde(flatten)]
    #[ts(flatten)]
    pub agent: EnvironmentAgent,
    pub started: bool,
    /// Why it is not running, when `started` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgentCreateParams {
    pub environment_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<String>,
    /// Initiative to start with (`off` when left out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub initiative: Option<Initiative>,
    /// The agent's permission profile; unrestricted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permissions: Option<AgentPermissions>,
    /// The agent's model (id, spec or alias); the default model when absent or empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    /// The permission mode the agent is fixed to; none follows the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(
        optional,
        type = "\"ask\" | \"default\" | \"auto\" | \"accept_edits\" | \"plan\" | \"dont_ask\" | \"full\""
    )]
    pub permission_mode: Option<String>,
    /// The effort the agent is fixed to; none follows the global setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "\"low\" | \"medium\" | \"high\" | \"max\"")]
    pub effort: Option<String>,
    /// Minutes before an unanswered request of an unattended turn is denied; none is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request_expiry_minutes: Option<u32>,
    /// Sessions it may run at once; none is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_concurrent: Option<u32>,
    /// Sessions it may start in a day; none is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_per_day: Option<u32>,
}

/// `environments.agent_update`: renames an agent, changes its role, model or permission profile. A
/// changed role applies from the agent's next start, which happens at once; its conversation
/// continues. A changed profile applies from the agent's next tool call, without a restart. The
/// result is the agent and whether it is running, like `environments.agent_create`'s.
#[derive(Debug)]
pub struct EnvironmentAgentUpdate;

impl Method for EnvironmentAgentUpdate {
    const NAME: &'static str = "environments.agent_update";
    type Params = EnvironmentAgentUpdateParams;
    type Result = EnvironmentAgentCreated;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgentUpdateParams {
    pub environment_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<String>,
    /// A new initiative; it applies from the agent's next look and restarts nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub initiative: Option<Initiative>,
    /// Replaces the agent's permission profile; it applies at once, to the agent's running
    /// session and to the sessions it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permissions: Option<AgentPermissions>,
    /// A new model (id, spec or alias); an empty string goes back to the default model, absent
    /// leaves it as it is. It applies from the agent's next turn and keeps its session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    /// A permission mode, or `follow` for the global setting. Only the user sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permission_mode: Option<String>,
    /// An effort, or `follow` for the global setting. Only the user sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub effort: Option<String>,
    /// 0 goes back to the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request_expiry_minutes: Option<u32>,
    /// 0 goes back to the default. Only the user raises it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_concurrent: Option<u32>,
    /// 0 goes back to the default. Only the user raises it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_per_day: Option<u32>,
}

/// `environments.agent_delete`: removes an agent. Its session stops and is archived, so its
/// history stays listed with the other archived sessions.
#[derive(Debug)]
pub struct EnvironmentAgentDelete;

impl Method for EnvironmentAgentDelete {
    const NAME: &'static str = "environments.agent_delete";
    type Params = EnvironmentAgentRef;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EnvironmentAgentRef {
    pub environment_id: String,
    pub agent_id: String,
}

/// The agent whose session is `session_id`, if the environment has one.
pub fn agent_of_session<'a>(
    env: &'a EnvironmentInfo,
    session_id: &str,
) -> Option<&'a EnvironmentAgent> {
    env.agents
        .iter()
        .find(|agent| agent.session_id.as_deref() == Some(session_id))
}

/// What a persistent agent is doing (protocol 0.131).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PersistentAgentState {
    #[default]
    NotRunning,
    Idle,
    Working,
    /// Work waits for the model or a quiet machine.
    Queued,
    WaitingForYou,
    Paused,
    Blocked,
    ContextBlocked,
    BudgetStopped,
}

/// A persistent agent's status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PersistentAgentStatus {
    /// The state.
    #[serde(default)]
    pub state: PersistentAgentState,
    /// Why, in a sentence (names the budget for `budget_stopped`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// Something wrong that does not stop the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub warning: Option<String>,
    /// The interrupted work item the user must continue or discard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_item: Option<WaitingWorkItem>,
}

/// Work that was interrupted too often to be retried on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WaitingWorkItem {
    pub item_id: String,
    pub summary: String,
    /// Calls the interrupted attempts completed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub completed_calls: Vec<String>,
}

/// Notification: an agent's status changed; params are [`AgentStatusChanged`].
pub const AGENT_STATUS_CHANGED: &str = "environments.agent_status";

/// Parameters of `environments.agent_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentStatusChanged {
    pub environment_id: String,
    pub agent_id: String,
    pub status: PersistentAgentStatus,
}

/// What an entry of an agent's activity record is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AgentActivityKind {
    TurnStarted,
    TurnEnded,
    SessionStarted,
    RequestAsked,
    RequestExpired,
    Compaction,
    RoundsDropped,
    Failure,
    ItemDiscarded,
    ConversationArchived,
}

/// One entry of an agent's activity record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentActivityEntry {
    #[ts(type = "number")]
    pub at_ms: u64,
    pub kind: AgentActivityKind,
    /// A line to show.
    #[serde(default)]
    pub text: String,
    /// The session started or the archived conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// Tokens the turn used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub tokens: Option<u64>,
}

/// `environments.agent_activity`: an agent's activity record, in order. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentActivity;

impl Method for EnvironmentAgentActivity {
    const NAME: &'static str = "environments.agent_activity";
    type Params = AgentActivityParams;
    type Result = AgentActivityResult;
}

/// Which entries to return.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentActivityParams {
    pub environment_id: String,
    pub agent_id: String,
    /// Only entries later than this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub after_ms: Option<u64>,
    /// At most this many.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// Activity entries, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentActivityResult {
    pub entries: Vec<AgentActivityEntry>,
}

/// `environments.agent_pause`: stops the agent and everything it started, and holds its queued work. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentPause;

impl Method for EnvironmentAgentPause {
    const NAME: &'static str = "environments.agent_pause";
    type Params = EnvironmentAgentRef;
    type Result = AgentPauseResult;
}

/// The result of a pause.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentPauseResult {
    /// What was stopped, one line each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub stopped: Vec<String>,
}

/// `environments.agent_resume`: runs a paused agent's held work; only the user may. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentResume;

impl Method for EnvironmentAgentResume {
    const NAME: &'static str = "environments.agent_resume";
    type Params = EnvironmentAgentRef;
    type Result = Accepted;
}

/// `environments.agent_restart`: cancels a running turn and starts the agent's session again. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentRestart;

impl Method for EnvironmentAgentRestart {
    const NAME: &'static str = "environments.agent_restart";
    type Params = EnvironmentAgentRef;
    type Result = Accepted;
}

/// `environments.agent_fresh_conversation`: archives the conversation and starts an empty one; only the user may. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentFreshConversation;

impl Method for EnvironmentAgentFreshConversation {
    const NAME: &'static str = "environments.agent_fresh_conversation";
    type Params = AgentFreshConversationParams;
    type Result = Accepted;
}

/// Which agent, and whether its notes go too.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentFreshConversationParams {
    pub environment_id: String,
    pub agent_id: String,
    /// Also clear the agent's notes.
    #[serde(default)]
    pub clear_notes: bool,
}

/// `environments.agent_restore`: returns a deleted agent, paused; only the user may. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentRestore;

impl Method for EnvironmentAgentRestore {
    const NAME: &'static str = "environments.agent_restore";
    type Params = EnvironmentAgentRef;
    type Result = Accepted;
}

/// `environments.agent_item_continue`: continues an interrupted work item. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentItemContinue;

impl Method for EnvironmentAgentItemContinue {
    const NAME: &'static str = "environments.agent_item_continue";
    type Params = AgentItemParams;
    type Result = Accepted;
}

/// `environments.agent_item_discard`: removes an interrupted work item. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentItemDiscard;

impl Method for EnvironmentAgentItemDiscard {
    const NAME: &'static str = "environments.agent_item_discard";
    type Params = AgentItemParams;
    type Result = Accepted;
}

/// Names one work item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentItemParams {
    pub environment_id: String,
    pub agent_id: String,
    pub item_id: String,
}

/// One entry of an agent's notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentNote {
    pub id: String,
    pub text: String,
    #[ts(type = "number")]
    pub written_at: u64,
    /// The turn that wrote it; none for the user's own edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn: Option<String>,
}

/// A note that reaches no prompt until the user accepts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NoteProposal {
    pub id: String,
    pub text: String,
    #[ts(type = "number")]
    pub created_at: u64,
    /// The turn or review that proposed it.
    #[serde(default)]
    pub source: String,
}

/// `environments.agent_notes`: the agent's notes. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentNotes;

impl Method for EnvironmentAgentNotes {
    const NAME: &'static str = "environments.agent_notes";
    type Params = EnvironmentAgentRef;
    type Result = AgentNotes;
}

/// An agent's notes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentNotes {
    pub entries: Vec<AgentNote>,
    /// The size cap of the notes file.
    #[serde(default)]
    pub max_bytes: u32,
}

/// `environments.agent_note_write`: adds, edits or removes a note; only the user may. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentNoteWrite;

impl Method for EnvironmentAgentNoteWrite {
    const NAME: &'static str = "environments.agent_note_write";
    type Params = AgentNoteWriteParams;
    type Result = AgentNotes;
}

/// A user's edit of a note.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentNoteWriteParams {
    pub environment_id: String,
    pub agent_id: String,
    /// The entry to change; a new one when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub entry_id: Option<String>,
    /// The new text; empty removes the entry.
    #[serde(default)]
    pub text: String,
}

/// `environments.agent_notes_clear`: removes all notes; only the user may. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentNotesClear;

impl Method for EnvironmentAgentNotesClear {
    const NAME: &'static str = "environments.agent_notes_clear";
    type Params = EnvironmentAgentRef;
    type Result = Accepted;
}

/// `environments.agent_note_decide`: accepts or rejects a proposed note; only the user may. Added in protocol 0.131.
#[derive(Debug)]
pub struct EnvironmentAgentNoteDecide;

impl Method for EnvironmentAgentNoteDecide {
    const NAME: &'static str = "environments.agent_note_decide";
    type Params = AgentNoteDecideParams;
    type Result = Accepted;
}

/// A decision on a proposed note.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentNoteDecideParams {
    pub environment_id: String,
    pub agent_id: String,
    pub proposal_id: String,
    /// Keep it; false rejects.
    #[serde(default)]
    pub accept: bool,
}
