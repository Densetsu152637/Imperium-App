//! `workflows.*`: workflow runs, a kind of session (protocol 0.131).

use serde_json::Value;

use super::*;

/// The notification about a workflow run, ordered by `seq`.
pub const WORKFLOW_EVENT: &str = "workflow.event";
/// The version of the notification's payload, `workflow.event/1`.
pub const WORKFLOW_EVENT_VERSION: u32 = 1;
/// [`crate::methods::SessionSummary::kind`] of a workflow run.
pub const WORKFLOW_SESSION_KIND: &str = "workflow";

/// What a run that states no limits gets; neither a model nor the workflow can raise them.
pub const WORKFLOW_DEFAULT_LIMIT: u32 = 8;
pub const WORKFLOW_DEFAULT_MAX_AGENTS: u32 = 64;
pub const WORKFLOW_DEFAULT_BUDGET_TOKENS: u64 = 2_000_000;
pub const WORKFLOW_DEFAULT_WALL_SECONDS: u64 = 4 * 60 * 60;

fn event_version() -> u32 {
    WORKFLOW_EVENT_VERSION
}

wire_copy!(
    /// Where a workflow package comes from.
    #[serde(rename_all = "snake_case")]
    pub enum WorkflowSource {
        Std,
        User,
        Project,
    }
);

wire_copy!(
    /// The state of a run or of one agent in it. A client ignores a state it does not know.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum WorkflowStatus {
        Queued,
        Running,
        Completed,
        Failed,
        Stopped,
        BudgetExceeded,
        #[default]
        #[serde(other)]
        Unknown,
    }
);

wire_default!(
    /// A run's caps. An absent one takes the default; a value only narrows.
    pub struct WorkflowLimits {
        /// Agents running at once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub max_agents: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number", optional)]
        pub budget_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number", optional)]
        pub wall_seconds: Option<u64>,
    }
);

method!(
    /// `workflows.list`: the `std` packages with an `@task` entry, and approved user and project
    /// packages.
    pub WorkflowsList("workflows.list"): WorkflowsListParams => WorkflowsListResult
);

wire_default!(
    pub struct WorkflowsListParams {
        /// Include this environment's project packages.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
    }
);

wire_float!(
    #[derive(Default)]
    pub struct WorkflowsListResult {
        pub workflows: Vec<WorkflowInfo>,
    }
);

wire_float!(
    pub struct WorkflowInfo {
        pub name: String,
        pub source: WorkflowSource,
        /// The package's `meta`; null when unknown.
        #[serde(default)]
        #[ts(type = "unknown")]
        pub meta: Option<Value>,
        /// The JSON Schema of its arguments; null when unknown.
        #[serde(default)]
        #[ts(type = "unknown")]
        pub args_schema: Option<Value>,
    }
);

method!(
    /// `workflows.run`: start a session of kind `workflow` whose root runs the package's `@task`
    /// entry. The run inherits the starter's permissions, folders, mode and envelope, and only
    /// narrows them.
    pub WorkflowsRun("workflows.run"): WorkflowsRunParams => WorkflowsRunResult
);

wire_float!(
    #[derive(Default)]
    pub struct WorkflowsRunParams {
        pub workflow: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "unknown", optional)]
        pub args: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        /// The session that starts the run, whose authority it inherits.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub limits: Option<WorkflowLimits>,
        /// Let `strong` calls use a hosted model. The user's own choice for this run; off, they
        /// resolve to a local model and no hosted request is made.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        pub hosted_strong: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        pub read_only: bool,
        /// Resume this stopped run from its journal.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub resume: Option<String>,
        /// Run in the environment of this absolute folder (made temporary when none has it), in
        /// place of `environment_id` and `session_id`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub project_dir: Option<String>,
        /// A local operator's approval reference for `project_dir`, as in `session.create`. Only the
        /// user's own connection may use it; the run takes no other override and cannot be resumed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub permission_envelope_ref: Option<String>,
        /// Ask for the right to answer the run's permission requests, as `session.create`
        /// `caller_key`: given only to a connection that passes the same person check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub caller_key: Option<bool>,
    }
);

wire!(
    pub struct WorkflowsRunResult {
        pub session_id: String,
        /// The run's caller key, when it was asked for and may be given. Secret.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub caller_key: Option<String>,
    }
);

method!(
    /// `workflows.get`: a run's phases and agent tree.
    pub WorkflowsGet("workflows.get"): WorkflowRunRef => WorkflowsGetResult
);

wire!(
    pub struct WorkflowRunRef {
        pub session_id: String,
    }
);

wire_float!(
    pub struct WorkflowsGetResult {
        pub run: WorkflowRun,
    }
);

wire_float!(
    pub struct WorkflowRun {
        pub session_id: String,
        pub workflow: String,
        #[serde(default)]
        pub status: WorkflowStatus,
        /// In program order.
        #[serde(default)]
        pub phases: Vec<WorkflowPhase>,
        #[serde(default)]
        pub limits: WorkflowLimits,
        #[serde(default)]
        pub hosted_strong: bool,
        /// The last event this answer includes.
        #[serde(default)]
        #[ts(type = "number")]
        pub last_seq: u64,
    }
);

wire_float!(
    pub struct WorkflowPhase {
        pub name: String,
        #[serde(default)]
        pub agents: Vec<WorkflowAgent>,
    }
);

wire_float!(
    pub struct WorkflowAgent {
        pub agent_id: String,
        #[serde(default)]
        pub label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub profile: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub model: Option<String>,
        #[serde(default)]
        pub status: WorkflowStatus,
        #[serde(default)]
        #[ts(type = "number")]
        pub tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub cost_usd: Option<f64>,
    }
);

method!(
    /// `workflows.stop`.
    pub WorkflowsStop("workflows.stop"): WorkflowRunRef => WorkflowsStopResult
);

wire!(
    pub struct WorkflowsStopResult {
        /// False when the run was already over.
        pub stopped: bool,
    }
);

wire!(
    /// What a session list says of a workflow run.
    pub struct WorkflowSummary {
        pub workflow: String,
        #[serde(default)]
        pub status: WorkflowStatus,
    }
);

wire_float!(
    /// The payload of [`WORKFLOW_EVENT`].
    pub struct WorkflowEventParams {
        pub session_id: String,
        #[ts(type = "number")]
        pub seq: u64,
        #[serde(default = "event_version")]
        pub version: u32,
        #[serde(flatten)]
        pub event: WorkflowEvent,
    }
);

wire_float!(
    /// What happened in a run. A client ignores a kind it does not know. Phase, label and log text
    /// is untrusted and is shown as plain text.
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum WorkflowEvent {
        RunStarted {
            workflow: String,
        },
        Phase {
            name: String,
        },
        AgentQueued {
            agent_id: String,
            #[serde(default)]
            label: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            profile: Option<String>,
        },
        AgentStarted {
            agent_id: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            model: Option<String>,
        },
        AgentFinished {
            agent_id: String,
            #[serde(default)]
            status: WorkflowStatus,
            #[serde(default)]
            #[ts(type = "number")]
            tokens: u64,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            cost_usd: Option<f64>,
        },
        Log {
            text: String,
        },
        RunFinished {
            #[serde(default)]
            status: WorkflowStatus,
        },
        #[serde(other)]
        Unknown,
    }
);
