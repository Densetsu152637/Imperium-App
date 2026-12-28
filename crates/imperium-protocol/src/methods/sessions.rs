use super::*;

method!(
    /// `session.create`: starts a session in a project folder. The calling connection receives the
    /// session's `session.event` notifications.
    pub SessionCreate("session.create"): SessionCreateParams => SessionCreateResult
);

method!(
    /// `session.prepare_envelope`: the local user registers an expiring, single-use approval.
    pub SessionPrepareEnvelope("session.prepare_envelope"): SessionPrepareEnvelopeParams => SessionPrepareEnvelopeResult
);

wire!(
    /// The reviewed permission envelope and the project it applies to.
    pub struct SessionPrepareEnvelopeParams {
        /// Absolute path of the local project folder.
        pub project_dir: String,
        /// The local user's explicitly approved scope and expiry.
        pub permission_envelope: PermissionEnvelope,
    }
);

wire!(
    /// Returned to the local user when the daemon registers the approval.
    pub struct SessionPrepareEnvelopeResult {
        /// Opaque reference for one `session.create` in the same project.
        pub approval_id: String,
    }
);

method!(
    /// `session.send`: sends a user message to the root agent or one of its running subagents.
    /// While the agent is busy (a turn running, paused on a usage limit, or waiting for a
    /// permission answer) the message is queued and runs as a new turn after the current one; with
    /// `mode: "steer"` it joins the running turn instead. See `message_queued` and `steered`.
    pub SessionSend("session.send"): SessionSendParams => SessionSendResult
);

method!(
    /// `session.queue`: list, edit, or remove an agent's queued messages before they are
    /// delivered.
    pub SessionQueue("session.queue"): SessionQueueParams => SessionQueueResult
);

method!(
    /// `session.agents`: a session's agents (the root and every subagent) with their kept state.
    pub SessionAgents("session.agents"): SessionAgentsParams => SessionAgentsResult
);

method!(
    /// `session.agent_cancel`: ends a paused (or otherwise finished) subagent without resuming it.
    /// It emits `task_finished` (not ok, reported as cancelled) and is no longer listed as paused;
    /// its conversation is kept, so it can still be resumed later. Fails while it is running, except
    /// for a subagent on a Ratio harness (0.107): its running turn is cancelled, and it emits
    /// `task_finished` (not ok, reported as cancelled) when it stops.
    pub SessionAgentCancel("session.agent_cancel"): SessionAgentCancelParams => SessionAgentCancelResult
);

wire!(
    pub struct SessionAgentCancelParams {
        pub session_id: String,
        /// A subagent's task id, such as `t1`.
        pub agent_id: String,
    }
);

wire_default!(
    pub struct SessionAgentCancelResult {}
);

method!(
    /// `session.agent_resume`: gives a finished (idle, failed, interrupted, or paused) subagent a
    /// follow-up. It works again with its earlier conversation, emitting `task_resumed` and then
    /// `task_finished`; while it runs, `session.send` with its `agent_id` steers or queues for it.
    pub SessionAgentResume("session.agent_resume"): SessionAgentResumeParams => SessionAgentResumeResult
);

// `session.agent_knowledge`: the user keeps a finished, read-only subagent as a knowledge agent
// (`topic`) or retires one (`retire`), as the root agent does with `keep_as_knowledge`
// (docs/21-knowledge-agents.md). Refused with the reason when the agent cannot be kept.
method!(
    pub SessionAgentKnowledge("session.agent_knowledge"): SessionAgentKnowledgeParams => SessionAgentKnowledgeResult
);

wire!(
    pub struct SessionAgentKnowledgeParams {
        pub session_id: String,
        pub agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub topic: Option<String>,
        #[serde(default)]
        pub retire: bool,
    }
);

wire_float!(
    pub struct SessionAgentKnowledgeResult {
        pub agent_id: String,
        // The card after the change; absent once the agent is retired.
        pub card: Option<crate::session::KnowledgeCard>,
    }
);

// `session.agent_ask`: the user asks a knowledge agent a question (docs/21-knowledge-agents.md),
// as an agent does with `ask_agent`: it runs in a fork, may time out (`timeout_s`, default 300, at
// most 600), is journalled as `question_asked` and `question_answered`, and answers with the
// outcome and the answer text (the reason when it was not answered).
method!(
    pub SessionAgentAsk("session.agent_ask"): SessionAgentAskParams => SessionAgentAskResult
);

wire!(
    pub struct SessionAgentAskParams {
        pub session_id: String,
        // A knowledge agent's id or title.
        pub agent_id: String,
        pub question: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub timeout_s: Option<u32>,
    }
);

wire!(
    pub struct SessionAgentAskResult {
        pub question_id: String,
        pub outcome: crate::session::QuestionOutcome,
        pub answer: String,
        // The marks the answer carries: its sources changed since they were read, and it may hold
        // web material or tool results.
        pub degraded: bool,
        pub untrusted_web: bool,
        pub untrusted_tools: bool,
    }
);

wire!(
    pub struct SessionAgentsParams {
        pub session_id: String,
    }
);

wire_float!(
    /// The root first, then subagents in the order they were started.
    pub struct SessionAgentsResult {
        pub agents: Vec<crate::session::AgentSummary>,
    }
);

wire!(
    pub struct SessionAgentResumeParams {
        pub session_id: String,
        /// A subagent's task id, such as `t1`.
        pub agent_id: String,
        /// The follow-up message.
        pub text: String,
    }
);

wire!(
    pub struct SessionAgentResumeResult {
        pub agent_id: String,
        /// The model it runs on.
        pub model: String,
    }
);

method!(
    /// `session.respond`: answers a `permission_requested` event.
    pub SessionRespond("session.respond"): SessionRespondParams => Accepted
);

method!(
    /// `session.answer`: answers a `questions_asked` event, one answer per question in order.
    pub SessionAnswer("session.answer"): SessionAnswerParams => Accepted
);

method!(
    /// `session.tools`: the tools `session.run_tool` can run for an outside caller, with their
    /// definitions. Used by the MCP server bridge (`imperium mcp-serve --tools`); not part of the
    /// desktop app's protocol, so it has no generated TypeScript type, and a paired phone cannot
    /// call it.
    pub SessionTools("session.tools"): SessionToolsParams => SessionToolsResult
);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolsParams {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionToolsResult {
    /// Read tools first.
    pub tools: Vec<BridgedToolInfo>,
}

/// A tool the bridge can run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgedToolInfo {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments object.
    pub parameters: serde_json::Value,
    /// Whether it changes files, runs commands or saves memory: only run when `allow_write`.
    pub writes: bool,
}

method!(
    /// `session.run_tool`: starts one of the session's own tools for an outside caller (the MCP
    /// server bridge), between turns, and returns its id at once. The call runs exactly as a call
    /// the session's agent makes does: the launcher's tool limits, the agent's permission profile
    /// and local-files-only lock, the permission rules and safety floor, the user's approval (a
    /// `permission_requested` event nobody but a person or the caller's `session.respond` answers),
    /// hooks and the journal; no model is called. Collect the result with `session.tool_result`.
    /// Not part of the desktop app's protocol, so it has no generated TypeScript type, and a paired
    /// phone cannot call it.
    pub SessionRunTool("session.run_tool"): SessionRunToolParams => SessionRunToolResult
);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRunToolParams {
    pub session_id: String,
    pub tool: String,
    /// The tool's arguments, an object.
    #[serde(default)]
    pub arguments: serde_json::Value,
    /// Allow the tools that change things (`writes` in `session.tools`). Off, only read tools
    /// run.
    #[serde(default)]
    pub allow_write: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRunToolResult {
    /// Names the call in `session.tool_result` and in the session's `tool_started` and
    /// `tool_finished` events.
    pub call_id: String,
}

method!(
    /// `session.tool_result`: waits up to `wait_ms` (at most 5000) for a call started with
    /// `session.run_tool` and takes its result: it is handed over once. A call still running
    /// (including one waiting for a permission answer) answers `done: false`.
    pub SessionToolResult("session.tool_result"): SessionToolResultParams => SessionToolResultResult
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolResultParams {
    pub session_id: String,
    pub call_id: String,
    #[serde(default)]
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolResultResult {
    pub done: bool,
    /// Whether the tool ran and succeeded; a refusal or denial is `false` with the reason in
    /// `output`. Meaningless until `done`.
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub output: String,
}

method!(
    /// `session.list`: the sessions running in this daemon.
    pub SessionList("session.list"): SessionListParams => SessionListResult
);

method!(
    /// `session.subscribe`: receive a session's `session.event` notifications on this connection.
    pub SessionSubscribe("session.subscribe"): SessionSubscribeParams => SessionSubscribeResult
);

wire_default!(
    pub struct SessionListParams {}
);

wire!(
    pub struct SessionListResult {
        pub sessions: Vec<SessionSummary>,
    }
);

wire!(
    pub struct SessionSummary {
        pub session_id: String,
        /// The session's working directory: its environment's first folder.
        pub project_dir: String,
        /// The environment the session works in, when it has one (sessions a schedule, a project
        /// agent, or auto-fix start work in a bare folder).
        #[serde(default)]
        pub environment_id: Option<String>,
        /// Every folder the session's tools may use, the working directory first.
        #[serde(default)]
        pub folders: Vec<String>,
        /// The root agent's model spec; `None` while the session waits for one to be chosen.
        pub model: Option<String>,
        /// The session's reasoning effort (`session.control` `set_effort`), kept across restarts.
        /// Sent only to models that can reason; absent from daemons that predate it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "\"low\" | \"medium\" | \"high\" | \"max\"")]
        pub effort: Option<String>,
        /// The level a local model is sent in place of `effort`, because its chat template does not
        /// know that one: the nearest it does (`xhigh` may be one), or `default` when it is sent
        /// none. Absent when `effort` goes as it is, and from daemons that predate it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub effort_sent: Option<String>,
        /// How the session's calls are approved beside the permission rules (`session.control`
        /// `set_permission_mode`), kept across restarts; absent from daemons that predate it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(
            optional,
            type = "\"ask\" | \"default\" | \"auto\" | \"accept_edits\" | \"plan\" | \"dont_ask\" | \"full\""
        )]
        pub permission_mode: Option<String>,
        /// Whether the session's model can reason, so its effort applies (clients show the effort
        /// control only then).
        #[serde(default)]
        pub reasoning: bool,
        /// Where the session's commands run, such as `tier 0 · folder policy`.
        pub isolation: String,
        /// Set when the session's commands run with the user's own rights because the default tier
        /// fell back to `policy` (`isolation.tier` unset and the OS sandbox not available here): the
        /// notice to show in the session's header, which names the reason. Absent when the user
        /// chose the tier, and from daemons that predate it. Added in 0.121.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub isolation_notice: Option<String>,
        /// The session's title: one the user gave it (`session.control` `rename`), else one
        /// generated after its first exchange, else its first message.
        pub title: String,
        pub status: crate::session::SessionStatus,
        /// What it watches, when watching or merged.
        pub status_detail: Option<String>,
        pub resume_policy: crate::session::ResumePolicy,
        /// Started by a schedule or a project agent: it gives way to the user's own sessions.
        #[serde(default)]
        pub background: bool,
        /// Why background work is waiting (deferred before it started, or paused at a step
        /// boundary), until the machine is quiet or the user runs it now.
        #[serde(default)]
        pub hold: Option<SessionHold>,
        /// True for an environment's persistent agent session, which is always running, resumes
        /// after restarts, and is listed first among its environment's sessions.
        #[serde(default)]
        pub persistent: bool,
        /// Git worktrees the session works in instead of its environment's folders.
        #[serde(default)]
        pub worktrees: Vec<SessionWorktree>,
        /// Pinned sessions are listed first; set with `session.control` `set_pinned`.
        #[serde(default)]
        pub pinned: bool,
        /// Archived: the session no longer runs or resumes, but its journal is kept and
        /// `session.subscribe` still returns its history. `session.control` `unarchive` resumes it.
        #[serde(default)]
        pub archived: bool,
        /// When it was archived, in milliseconds since the Unix epoch.
        #[serde(default)]
        #[ts(type = "number | null")]
        pub archived_at: Option<u64>,
        /// When the session was created, in milliseconds since the Unix epoch; none when unknown.
        #[serde(default)]
        #[ts(type = "number | null")]
        pub created_at: Option<u64>,
        /// The session this one was branched from (`session.branch`, `session.compare`), and the
        /// event it was branched at.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub branched_from: Option<BranchOrigin>,
        /// Set on the branches of one `session.compare`: the same id on each.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub comparison_id: Option<String>,
        /// The session's folders are a read-only mount (`session.create` `read_only`).
        #[serde(default)]
        pub read_only: bool,
        /// Set when a persistent agent started the session (or the user started one of its
        /// suggestions): shown as "started by <agent>" with the reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub started_by: Option<crate::initiative::StartedBy>,
        /// The pull request the session is bound to (`pull_requests.bind`, or opened by
        /// `session.review_pull_request`), as `https://github.com/<owner>/<repo>/pull/<n>`. Kept
        /// across restarts; absent from daemons that predate it and while nothing is bound. The
        /// `status_detail` `repo#n` watch string keeps its format.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub pull_request_url: Option<String>,
        /// `true` while every call that is not a read asks, whatever the mode or the rules say: a
        /// session the daemon started from review comments written by other people (capped for its
        /// whole life, and the user cannot lift it: start a new session or branch to work
        /// uncapped), or a session during a turn woken by such comments.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub capped: Option<bool>,
        /// Whether a turn in the session runs with more than a plain session's rights: a persistent
        /// or project agent's session, one bound to an agent, or one in an environment whose own
        /// permissions allow more (a path grant or an allow rule). Starting or steering a turn in it
        /// (`session.send`, `session.builtin`, `session.agent_resume`, `session.agent_ask`,
        /// `session.compare`, `session.queue` `edit`/`steer`, `session.control`
        /// `resume`/`resume_now`/`unarchive`) is the user's own call (`-32005` to anyone else), so a
        /// client makes it on the user's own connection. Absent from daemons that predate it.
        #[serde(default)]
        pub reaches_further: bool,
        /// Set when `reaches_further` holds for the permission mode alone. A paired phone that may
        /// send still steers such a session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub further_by_mode_only: Option<bool>,
        /// What the root agent runs: `{ name: "native" }` or the pinned package. Absent from
        /// daemons before 0.103.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub harness: Option<super::HarnessInfo>,
        /// The session's mode: `chat` (the native loop) or `code` (a Ratio harness). Absent from
        /// daemons before 0.120; a client then derives it from `harness`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub mode: Option<super::SessionMode>,
        /// [`WORKFLOW_SESSION_KIND`](crate::methods::WORKFLOW_SESSION_KIND) for a workflow run; absent for
        /// an ordinary session. A client lists a kind it does not know as a plain session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kind: Option<String>,
        /// The run, when the session is a workflow run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub workflow: Option<crate::methods::WorkflowSummary>,
        /// Set for a session made from a bundle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub imported_from: Option<super::ImportedFrom>,
        /// Set while the conversation is on another computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub away: Option<super::SessionAway>,
        /// How many of the user's requests are still open in the session (`session.requests`);
        /// absent with none, and from daemons that predate it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub open_requests: Option<u32>,
    }
);

wire!(
    /// Where a branched session came from.
    pub struct BranchOrigin {
        pub session_id: String,
        /// The index, in the source's `session.subscribe` history, of the event it was branched at.
        pub at: u32,
    }
);

wire!(
    /// A background session that is waiting for a quiet machine.
    pub struct SessionHold {
        pub cause: crate::session::PauseCause,
        pub reason: String,
    }
);

wire!(
    /// A git worktree a session was started on: its tools use `path` instead of `folder`.
    pub struct SessionWorktree {
        /// The environment folder it stands in for.
        pub folder: String,
        /// The worktree's folder.
        pub path: String,
        /// The new branch it is on, such as `imperium/3fa2c1d0`.
        pub branch: String,
        /// The repository it belongs to.
        pub repo: String,
        /// The commit the branch was made from, so ahead and behind need no guess. Absent from
        /// worktrees recorded before it existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub base: Option<String>,
    }
);

method!(
    /// `session.delete`: stops a session and forgets it, so it does not continue after a restart.
    /// With `remove_worktrees`, its git worktrees are removed too (their branches are kept). An
    /// environment's persistent agent is turned off with `environments.update` instead.
    pub SessionDelete("session.delete"): SessionDeleteParams => SessionDeleteResult
);

wire_default!(
    pub struct SessionDeleteParams {
        pub session_id: String,
        #[serde(default)]
        pub remove_worktrees: bool,
    }
);

wire_default!(
    pub struct SessionDeleteResult {
        /// Worktree folders removed.
        pub removed_worktrees: Vec<String>,
        /// Worktrees that could not be removed, with why.
        pub failed: Vec<String>,
    }
);

method!(
    /// `session.erase`: permanently deletes a session, running or archived. A running session is
    /// stopped first, and given a short time to end its turn; then everything the daemon stored for
    /// it is removed: its journal (the transcript), its record, its saved tool results, its agents'
    /// kept state, its attachments, its checkpoints and its scratch folder. The call fails, naming
    /// the paths, when a file could not be removed. Nothing outside the session's own storage is touched: its git
    /// worktrees and the project's files stay, and no branch is removed. Announced to every client
    /// as `session.deleted`. It is the desktop app's alone (the app asks over its own local-socket
    /// connection after the user confirms): an agent, a mod, a paired phone, any other local
    /// process or a plain token holder is refused with `-32005`, and a daemon running as a server
    /// refuses it with `-32010` (feature `session_erase`). An environment's persistent agent is
    /// turned off with `environments.update` instead. `session.delete` stays for the command line,
    /// and is now the user's own process's alone too (`-32005` for an agent's command, a mod, a
    /// phone or a plain token holder; `-32010`, feature `session_delete`, on a server).
    pub SessionErase("session.erase"): SessionEraseParams => Accepted
);

wire_default!(
    pub struct SessionEraseParams {
        pub session_id: String,
    }
);

/// Notification sent to every client when a session is deleted; the payload is
/// [`SessionDeleteParams`] (without `remove_worktrees`' effect).
pub const SESSION_DELETED: &str = "session.deleted";
