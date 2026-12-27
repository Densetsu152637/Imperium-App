use super::*;

/// `schedules.list`: configured schedules and stored tasks, with their next and last runs.
#[derive(Debug)]
pub struct ScheduleList;

impl Method for ScheduleList {
    const NAME: &'static str = "schedules.list";
    type Params = ScheduleListParams;
    type Result = ScheduleListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleListParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleListResult {
    pub schedules: Vec<ScheduleRow>,
    /// Whether the kill switch holds every trigger; absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub paused: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleRow {
    pub id: String,
    pub enabled: bool,
    /// The trigger as written, such as `cron 0 8 * * MON-FRI`.
    pub trigger: String,
    /// `prompt`, `command` or `workflow`.
    pub action: String,
    pub project: String,
    /// The environment the schedule runs in (`action.environment`); none for a schedule that
    /// works in a bare `project` folder.
    #[serde(default)]
    pub environment: Option<String>,
    /// RFC 3339 local times.
    pub next_run: Option<String>,
    pub last_run: Option<String>,
    pub last_ok: Option<bool>,
    pub running: bool,
    /// Set while a run waits for a quiet machine (`prefer_quiet`, `when_quiet`): why. Run it
    /// now with `schedules.run`.
    pub deferred: Option<String>,
    /// Why the schedule cannot run, if it cannot.
    pub problem: Option<String>,
    /// A stored task's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// Who made it; absent from a daemon without stored tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin: Option<ScheduleOrigin>,
    /// The whole task, for a stored one; a paired phone is not sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub task: Option<ScheduleTask>,
    /// What became of the last message the schedule sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_outcome: Option<ScheduleOutcome>,
    /// Why it was not delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_outcome_reason: Option<String>,
    /// The hash of the fields an approval would cover, sent back with `schedules.approve`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hash: Option<String>,
    /// Whether those fields are approved, so that the task may start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approved: Option<bool>,
}

/// Where a schedule's message to an agent went (protocol 0.131).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleOutcome {
    Delivered,
    /// Kept for a stopped or paused agent.
    Held,
    NotDelivered,
}

/// `schedules.run`: start a schedule now.
#[derive(Debug)]
pub struct ScheduleRun;

impl Method for ScheduleRun {
    const NAME: &'static str = "schedules.run";
    type Params = ScheduleRunParams;
    type Result = ScheduleRunResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleRunParams {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleRunResult {
    /// False when the schedule was already running and does not allow overlap.
    pub started: bool,
}

/// Who made a schedule: a `[[schedules]]` entry of the user's configuration (read-only in
/// clients), the user in a client, or an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleOrigin {
    Config,
    User,
    Agent,
}

/// When a stored task is due. `cron` has five fields, in the time zone `tz` (local time when
/// absent); `interval` is a length of time such as `30m`; `time` is a local time such as
/// `2026-11-08 15:00`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[ts(export)]
pub enum ScheduleTrigger {
    Cron {
        expression: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tz: Option<String>,
    },
    Every {
        interval: String,
    },
    At {
        time: String,
    },
    OnDaemonStart,
}

/// The permission mode a stored task's runs start in. `full` is not one of them: it is refused
/// wherever a task is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SchedulePermission {
    #[default]
    Auto,
    Default,
    AcceptEdits,
    Plan,
    DontAsk,
}

impl<'de> Deserialize<'de> for SchedulePermission {
    /// Written out so that `full` is refused with the reason, not as an unknown word.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        const USE: &str = "use auto, default, accept_edits, plan or dont_ask";
        match String::deserialize(deserializer)?.as_str() {
            "auto" => Ok(SchedulePermission::Auto),
            "default" => Ok(SchedulePermission::Default),
            "accept_edits" => Ok(SchedulePermission::AcceptEdits),
            "plan" => Ok(SchedulePermission::Plan),
            "dont_ask" => Ok(SchedulePermission::DontAsk),
            "full" => Err(serde::de::Error::custom(format!(
                "a scheduled task never runs with permission full; {USE}"
            ))),
            other => Err(serde::de::Error::custom(format!(
                "unknown permission {other:?} for a scheduled task; {USE}"
            ))),
        }
    }
}

/// What to do about runs that fell while the daemon was not running; `run_all` runs at most
/// `catchup_max` of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleMissed {
    Skip,
    #[default]
    RunOnceOnWake,
    RunAll,
}

/// What to do when a run is due while the previous one is still going.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleOverlap {
    #[default]
    Skip,
    Allow,
}

/// `os` shows a system notification when a run ends; with `failure_only`, only for a run that
/// did not complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScheduleNotify {
    Os,
    FailureOnly,
}

/// Whether each run gets a git worktree of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ScheduleWorktree {
    pub enabled: bool,
    /// The worktree's name, with `{run}` where the run number goes, such as `nightly-{run}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
}

/// What one run may use. An absent `tokens` or `cost_usd` is no limit of the task's own; the
/// `[budgets]` limits still apply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ScheduleBudget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number", optional)]
    pub tokens: Option<u64>,
    /// The longest a run may take (default 3600).
    #[serde(default = "schedule_seconds")]
    #[ts(as = "Option<u32>", optional)]
    pub seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cost_usd: Option<f64>,
}

fn schedule_seconds() -> u32 {
    3600
}

impl Default for ScheduleBudget {
    fn default() -> Self {
        ScheduleBudget {
            tokens: None,
            seconds: schedule_seconds(),
            cost_usd: None,
        }
    }
}

/// A stored task: what `schedules.create` made, in `<data>/schedules/tasks.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleTask {
    /// Made by the daemon.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub triggers: Vec<ScheduleTrigger>,
    /// The most a due time is moved by at random, such as `5m`; absent for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub jitter: Option<String>,
    pub prompt: String,
    /// The environment's id.
    pub environment: String,
    /// The folders a run may touch, each inside one of the environment's; the first is the
    /// working folder. Empty only for an environment that has no folders.
    pub folders: Vec<String>,
    /// The Ratio profile; the environment's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub profile: Option<String>,
    /// `<endpoint>:<model>`; `models.default` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<SessionMode>,
    pub permission: SchedulePermission,
    /// Tools a run may use without asking, written as in `permissions.allow`.
    pub allow: Vec<String>,
    pub worktree: ScheduleWorktree,
    pub budget: ScheduleBudget,
    pub missed: ScheduleMissed,
    pub catchup_max: u32,
    pub overlap: ScheduleOverlap,
    pub notify: Vec<ScheduleNotify>,
    pub prefer_quiet: bool,
    /// The longest a `prefer_quiet` run waits, such as `2h`; 2 h when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_defer: Option<String>,
    /// Set by the daemon.
    pub origin: ScheduleOrigin,
    /// Set by the daemon when the task is approved, and cleared by every change; absent for a
    /// task that is not approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approved_hash: Option<String>,
    /// Run this workflow in place of the prompt (action `workflow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow: Option<ScheduleWorkflow>,
    /// The id of the persistent agent the prompt is delivered to, in place of a run of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to_agent: Option<String>,
}

/// The fields of a stored task a client sets. When a task is made, `name`, `triggers`, `prompt`
/// and `environment` are needed and every other absent field takes its default; when one is
/// changed, an absent field stays as it is. An empty `jitter`, `profile`, `model` or `max_defer`
/// clears it. A field the daemon does not know is refused.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ScheduleTaskFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub triggers: Option<Vec<ScheduleTrigger>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub jitter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prompt: Option<String>,
    /// An environment's id or name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub environment: Option<String>,
    /// Folders inside the environment's; its first folder only when absent or empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folders: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<SessionMode>,
    /// Takes the stored mode away: an absent `mode` leaves it as it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub clear_mode: bool,
    /// `auto` for a new task that names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permission: Option<SchedulePermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allow: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub worktree: Option<ScheduleWorktree>,
    /// Replaces the whole budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub budget: Option<ScheduleBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub missed: Option<ScheduleMissed>,
    /// 1 to 100 (default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub catchup_max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overlap: Option<ScheduleOverlap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notify: Option<Vec<ScheduleNotify>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prefer_quiet: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_defer: Option<String>,
    /// Run this workflow in place of the prompt (action `workflow`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow: Option<ScheduleWorkflow>,
    /// A persistent agent's id (never its name); empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to_agent: Option<String>,
}

/// `schedules.create`: store a new task. Like the other changes to stored tasks, the user's own
/// call.
#[derive(Debug)]
pub struct ScheduleCreate;

impl Method for ScheduleCreate {
    const NAME: &'static str = "schedules.create";
    type Params = ScheduleCreateParams;
    type Result = ScheduleTaskResult;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleCreateParams {
    pub task: ScheduleTaskFields,
}

/// The task as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleTaskResult {
    pub task: ScheduleTask,
}

/// `schedules.update`: change a stored task. The whole task is checked again. Refused for a
/// `[[schedules]]` entry, which is changed in the configuration file.
#[derive(Debug)]
pub struct ScheduleUpdate;

impl Method for ScheduleUpdate {
    const NAME: &'static str = "schedules.update";
    type Params = ScheduleUpdateParams;
    type Result = ScheduleTaskResult;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleUpdateParams {
    pub id: String,
    pub task: ScheduleTaskFields,
}

/// `schedules.enable`: switch a stored task on or off.
#[derive(Debug)]
pub struct ScheduleEnable;

impl Method for ScheduleEnable {
    const NAME: &'static str = "schedules.enable";
    type Params = ScheduleEnableParams;
    type Result = ScheduleTaskResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleEnableParams {
    pub id: String,
    pub enabled: bool,
}

/// `schedules.delete`: remove a stored task.
#[derive(Debug)]
pub struct ScheduleDelete;

impl Method for ScheduleDelete {
    const NAME: &'static str = "schedules.delete";
    type Params = ScheduleDeleteParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleDeleteParams {
    pub id: String,
}

/// Notification sent to every client when a scheduled run starts or ends.
pub const SCHEDULE_EVENT: &str = "schedule.event";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleEventParams {
    pub schedule_id: String,
    /// One of [`SCHEDULE_RUN_STATUSES`].
    #[ts(
        type = "\"deferred\" | \"started\" | \"needs_you\" | \"completed\" | \"failed\" | \"budget_exceeded\" | \"stopped\" | \"skipped\""
    )]
    pub status: String,
    /// The run it is about (protocol 0.131).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_id: Option<String>,
    /// The session a prompt run created.
    pub session_id: Option<String>,
    pub summary: String,
}

/// Notification sent to every client when unattended work needs a yes or no.
pub const APPROVAL_REQUESTED: &str = "approval.requested";

/// Notification sent to every client when such a request is taken back unanswered: it is no
/// longer pending, and an answer to it finds nothing.
pub const APPROVAL_WITHDRAWN: &str = "approval.withdrawn";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApprovalWithdrawnParams {
    #[ts(type = "number")]
    pub id: u64,
    /// Why the request was taken back, in words for the user.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApprovalInfo {
    #[ts(type = "number")]
    pub id: u64,
    /// What is being approved, such as `push`.
    pub kind: String,
    pub summary: String,
    pub requested_at: String,
    /// For a request whose text may be edited before it is used (a `reply` to a review
    /// thread), the exact text that will be posted; `approvals.respond` may send an edited one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// The session whose call the request stands for, when it is one: a client can say what that
    /// session's harness may do. Absent from daemons that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// The agent of `session_id` whose call it is, `root` for the session's main agent. A
    /// subagent can run a harness of its own, so what the session's may do is not said of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_id: Option<String>,
    /// The request in the session, keying the waiting item (protocol 0.131).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub request_id: Option<u64>,
    /// The environment of the persistent agent whose turn asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub environment_id: Option<String>,
    /// That persistent agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub persistent_agent_id: Option<String>,
    /// Its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_name: Option<String>,
    /// When it is denied unanswered (RFC 3339); none never expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expires_at: Option<String>,
    /// For a `question` request, the questions asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<crate::session::Question>>", optional)]
    pub questions: Vec<crate::session::Question>,
    /// Only the computer may answer this request: a paired phone is refused either way. Set by
    /// `approvals.list`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub computer_only: bool,
}

/// `approvals.list`: pending approval requests.
#[derive(Debug)]
pub struct ApprovalList;

impl Method for ApprovalList {
    const NAME: &'static str = "approvals.list";
    type Params = ApprovalListParams;
    type Result = ApprovalListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApprovalListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApprovalListResult {
    pub approvals: Vec<ApprovalInfo>,
}

/// `approvals.respond`: approve or decline a pending request.
#[derive(Debug)]
pub struct ApprovalRespond;

impl Method for ApprovalRespond {
    const NAME: &'static str = "approvals.respond";
    type Params = ApprovalRespondParams;
    type Result = ApprovalRespondResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApprovalRespondParams {
    #[ts(type = "number")]
    pub id: u64,
    pub approve: bool,
    /// With `approve`, the text to use instead of the proposed one; only for a request that
    /// has `text`, and refused for any other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// With a decline, told to the model (protocol 0.131).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub comment: Option<String>,
    /// With `approve`, the answers to a `question` request, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub answers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApprovalRespondResult {
    /// False when the request was already answered or never existed.
    pub found: bool,
}

/// Notification sent to every client as auto-fix works on a pull request.
pub const AUTOFIX_EVENT: &str = "autofix.event";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AutofixEventParams {
    pub repo: String,
    #[ts(type = "number")]
    pub pull_request: u64,
    /// `started`, `awaiting_approval`, `pushed`, `declined`, `nothing`, `failed`, `stopped`, or
    /// for a reply to a review thread `replied`, `reply_declined` or `held` (over the hourly cap).
    pub status: String,
    pub session_id: Option<String>,
    pub summary: String,
    /// What started the work: `ci` (a failing check), `review` (a review comment or review) or
    /// `conflict`.
    #[serde(default = "ci_trigger")]
    pub trigger: String,
    /// For a `review` trigger, the ids of the comments and reviews that woke the session (their
    /// text is not sent). Empty otherwise.
    #[serde(default)]
    #[ts(type = "Array<number>")]
    pub comment_ids: Vec<u64>,
}

fn ci_trigger() -> String {
    "ci".to_string()
}

/// `projects.list`: projects with a running project agent.
#[derive(Debug)]
pub struct ProjectList;

impl Method for ProjectList {
    const NAME: &'static str = "projects.list";
    type Params = ProjectListParams;
    type Result = ProjectListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectListResult {
    pub agents: Vec<ProjectAgentRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectAgentRow {
    pub project: String,
    /// The agent's own session, which can be opened like any other.
    pub session_id: String,
}

/// `projects.message`: wake a project agent with a message.
#[derive(Debug)]
pub struct ProjectMessage;

impl Method for ProjectMessage {
    const NAME: &'static str = "projects.message";
    type Params = ProjectMessageParams;
    type Result = ProjectMessageResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectMessageParams {
    pub project: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectMessageResult {
    /// False when the project has no running agent.
    pub delivered: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `schedules.list` as clients have read it since before stored tasks: these fields keep
    /// their names and types, and an old row is still a row.
    #[test]
    fn a_schedule_row_keeps_the_fields_it_had_before_stored_tasks() {
        let before = json!({
            "id": "triage",
            "enabled": true,
            "trigger": "cron 0 8 * * MON-FRI",
            "action": "prompt",
            "project": "/work/app",
            "environment": null,
            "next_run": "2026-11-09T08:00:00+00:00",
            "last_run": null,
            "last_ok": null,
            "running": false,
            "deferred": null,
            "problem": null,
        });
        let row: ScheduleRow = serde_json::from_value(before.clone()).unwrap();
        assert_eq!(row.name, None);
        assert_eq!(row.origin, None);
        assert_eq!(row.task, None);
        assert_eq!(serde_json::to_value(row).unwrap(), before);
    }

    #[test]
    fn full_is_refused_by_name_and_an_unknown_field_is_not_dropped() {
        let refused = |fields: serde_json::Value| {
            serde_json::from_value::<ScheduleTaskFields>(fields)
                .unwrap_err()
                .to_string()
        };
        assert!(refused(json!({"permission": "full"})).contains("never runs with permission full"));
        assert!(refused(json!({"permission": "ask"})).contains("unknown permission"));
        // A misspelt restriction must not become the default.
        assert!(refused(json!({"permision": "plan"})).contains("unknown field"));
        assert!(refused(json!({"budget": {"token": 5}})).contains("unknown field"));
        assert!(refused(json!({"origin": "user"})).contains("unknown field"));
        assert!(refused(json!({"approved_hash": "x"})).contains("unknown field"));
        for word in ["auto", "default", "accept_edits", "plan", "dont_ask"] {
            let permission: SchedulePermission = serde_json::from_value(json!(word)).unwrap();
            assert_eq!(serde_json::to_value(permission).unwrap(), json!(word));
        }
    }
}

/// Every status of a scheduled run. A client that predates the last four decodes them as text.
pub const SCHEDULE_RUN_STATUSES: [&str; 8] = [
    "deferred",
    "started",
    "needs_you",
    "completed",
    "failed",
    "budget_exceeded",
    "stopped",
    "skipped",
];

/// The workflow a schedule of action `workflow` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleWorkflow {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown", optional)]
    pub args: Option<serde_json::Value>,
    /// Most agents a run may start; a value only narrows the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_agents: Option<u32>,
    /// Let `strong` calls use a hosted model; approved with the rest of the task.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub hosted_strong: bool,
    /// The package approved, set by the daemon; a client's value is replaced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub package_hash: Option<String>,
}

/// Marks a session as one run of a schedule (saved in the session's metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleRunRef {
    pub task_id: String,
    pub run_id: String,
}

/// `schedules.approve`: the user approves a task; only a user caller can. The answer holds the exact
/// fields approved.
#[derive(Debug)]
pub struct SchedulesApprove;

impl Method for SchedulesApprove {
    const NAME: &'static str = "schedules.approve";
    type Params = SchedulesApproveParams;
    type Result = ScheduleTaskResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesApproveParams {
    pub id: String,
    /// Approve only if the task's run-affecting fields still have this hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hash: Option<String>,
}

/// `schedules.history`: past runs, newest first.
#[derive(Debug)]
pub struct SchedulesHistory;

impl Method for SchedulesHistory {
    const NAME: &'static str = "schedules.history";
    type Params = SchedulesHistoryParams;
    type Result = SchedulesHistoryResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesHistoryParams {
    /// One task's runs; every task's when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesHistoryResult {
    pub runs: Vec<ScheduleRunRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleRunRecord {
    pub run_id: String,
    pub schedule_id: String,
    /// One of [`SCHEDULE_RUN_STATUSES`].
    pub status: String,
    /// Why, such as `auto unavailable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub started_at: Option<String>,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ended_at: Option<String>,
}

/// `schedules.kill_switch`: stop every scheduled run and start none while engaged. Without
/// `engaged` it only reads.
#[derive(Debug)]
pub struct SchedulesKillSwitch;

impl Method for SchedulesKillSwitch {
    const NAME: &'static str = "schedules.kill_switch";
    type Params = SchedulesKillSwitchParams;
    type Result = SchedulesKillSwitchResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesKillSwitchParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub engaged: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesKillSwitchResult {
    pub engaged: bool,
    #[serde(default)]
    /// Runs this call stopped.
    pub stopped: u32,
}

/// `schedules.stop`: end one run. The user's own call, refused to agents, mods and a paired
/// phone.
#[derive(Debug)]
pub struct SchedulesStop;

impl Method for SchedulesStop {
    const NAME: &'static str = "schedules.stop";
    type Params = SchedulesStopParams;
    type Result = SchedulesStopResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesStopParams {
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SchedulesStopResult {
    /// False when there is no such run going or waiting.
    pub stopped: bool,
}
