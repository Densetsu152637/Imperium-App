//! Session events, pushed to subscribed clients as `session.event` notifications.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::escalation::RejectionKind;
use crate::escalation::{
    CriticOutcome, EscalationHandback, EscalationQuestion, EscalationSkipped, EscalationTakeover,
};
use crate::methods::Method;
use crate::subagent_result::SubagentResult;

/// Notification method carrying [`SessionEventParams`].
pub const SESSION_EVENT: &str = "session.event";

wire_float!(
    pub struct SessionEventParams {
        pub session_id: String,
        #[serde(flatten)]
        pub agent_event: AgentEvent,
    }
);

/// The id of a session's root agent; subagents use their task id (`t1`, `t2`, ...).
pub const ROOT_AGENT: &str = "root";

wire_float!(
    /// An event and the agent it came from.
    pub struct AgentEvent {
        pub agent_id: String,
        pub event: SessionEvent,
    }
);

/// The first protocol whose daemon sends `SessionEvent::ScopeEjected`.
pub const SCOPE_EJECTED_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 118,
};

method!(
    /// `scope.pin`: keep a finished piece of work, or one tool result, in an agent's conversation: task
    /// scopes (`harness.task_scope`) do not move it out, and a compaction keeps it as it is, as far as
    /// the model's window allows. Kept across restarts and copied to a branch. The user's own call.
    pub ScopePin("scope.pin"): ScopePinParams => ScopePinResult
);

method!(
    /// `scope.unpin`: take back a `scope.pin`. The results may leave the conversation again from the
    /// agent's next model call on.
    pub ScopeUnpin("scope.unpin"): ScopePinParams => ScopePinResult
);

wire!(
    /// What to pin or unpin: exactly one of `scope` and `call_id`.
    pub struct ScopePinParams {
        pub session_id: String,
        /// The agent whose conversation it is in; the root agent when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub agent_id: Option<String>,
        /// A task scope of that agent, by its number.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub scope: Option<u32>,
        /// One tool result, by the id of the call it answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub call_id: Option<String>,
    }
);

wire!(
    /// What the agent has pinned afterwards.
    pub struct ScopePinResult {
        pub scopes: Vec<u32>,
        pub call_ids: Vec<String>,
    }
);

wire_copy!(
    /// Who stopped the work a turn was part of: `user`, the user's Stop (the turn is shown as
    /// stopped, not failed); `timeout`, a time limit of the daemon's; `disabled`, the daemon because
    /// what was running was switched off; `other`, any other stop the daemon made.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum StopCause {
        User,
        Timeout,
        Disabled,
        #[default]
        Other,
    }
);

wire_copy!(
    /// Why a turn failed, when the daemon knows a reason a client can act on (protocol 0.130).
    /// `context_blocked`: nothing was sent, because what cannot give way (the system prompt, the
    /// tools, the user's own messages and pins, loaded rules and skills, the newest tool results)
    /// does not fit the model's context window with room for a reply; a larger model, releasing
    /// loaded references or a new conversation helps, sending the message again does not.
    #[serde(rename_all = "snake_case")]
    pub enum TurnFailReason {
        ContextBlocked,
    }
);

wire_float!(
    /// Something that happened in a session, in order.
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum SessionEvent {
        /// The agent started working on a user message, with the files attached to it.
        TurnStarted {
            text: String,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[ts(as = "Option<Vec<Attachment>>", optional)]
            attachments: Vec<Attachment>,
        },
        /// A fragment of the agent's reply.
        TextDelta {
            text: String,
        },
        /// A fragment of the model's reasoning, streamed as it thinks. It is for display only: a
        /// client shows it behind a collapsed "Thinking" block, and nothing else reads it (it
        /// never goes back to a model, into a summary, a title, memory, the search index or a
        /// notification).
        ThinkingDelta {
            text: String,
            /// When the fragment was produced, in milliseconds since the Unix epoch; a client
            /// takes a run's start and, if the daemon died before `thinking_finished`, its end
            /// from these. Absent from a client that does not send it.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            at_ms: Option<u64>,
        },
        /// The model stopped thinking: its reply began, or the call ended (with tool calls or
        /// without a reply). One follows each run of `thinking_delta`s, so a turn can hold several
        /// thinking blocks.
        ThinkingFinished {
            /// Time from the run's first fragment to its end.
            #[ts(type = "number")]
            duration_ms: u64,
        },
        /// A tool call is about to run (after any approval).
        ToolStarted {
            call_id: String,
            tool: String,
            summary: String,
            /// The call's JSON arguments as the model wrote them, truncated for display; absent in
            /// history recorded before arguments were sent.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            arguments: Option<String>,
            /// For a call a `run_script` program made: the id of that program's own call. Absent
            /// for every other call.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            parent_call_id: Option<String>,
        },
        /// A tool call needs the user's approval; answer with `session.respond`.
        PermissionRequested {
            #[ts(type = "number")]
            request_id: u64,
            tool: String,
            summary: String,
            /// The rule "always allow" would add (`permissions.add_rule`), when there is a sensible
            /// one: the command and its subcommand, the file's folder, or the whole tool.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            suggested_rule: Option<crate::permissions::PermissionRule>,
            /// The answers the daemon offers, in the order to show them; absent from daemons that
            /// predate it. An answer that is not offered saves, remembers and switches nothing. A
            /// request asked one time only offers `allow` and `deny` alone.
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[ts(as = "Option<Vec<PermissionOption>>", optional)]
            options: Vec<PermissionOption>,
            /// The rules `allow_always` may save, at most five: for a command line one for each command
            /// in it that needed approval. `suggested_rule` is the first when it is the only one.
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[ts(as = "Option<Vec<crate::permissions::PermissionRule>>", optional)]
            suggested_rules: Vec<crate::permissions::PermissionRule>,
            /// The daemon says only the user may answer this request (an extension install or
            /// removal, or a write to a project's extension files, judged on the path the call
            /// resolves to): a harness or other agent-driven client must not. Absent for any other.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            user_only: Option<bool>,
            /// The paired computer whose task asks; none is this one.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            worker: Option<String>,
            /// Set when the request is about a website.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            site: Option<BrowserSiteAsk>,
        },
        /// A permission request is over without the agent moving on. Either the daemon took it back
        /// unanswered (a `run_script` program waited too long: the call was denied, and a
        /// `session.respond` for the request is now refused as expired), or a request raised outside
        /// a tool call, such as a lesson proposal, was answered or abandoned at the session's end.
        /// A client stops asking for `request_id` either way.
        PermissionWithdrawn {
            #[ts(type = "number")]
            request_id: u64,
            reason: String,
        },
        /// A permission request was answered or expired, from any client, so the rest can close
        /// it (protocol 0.131).
        PermissionResolved {
            #[ts(type = "number")]
            request_id: u64,
        },
        /// A finished plan waits for the user's review (protocol 0.131).
        PlanReviewRequested {
            #[ts(type = "number")]
            request_id: u64,
            plan: String,
        },
        /// A plan review is over, however it ended (protocol 0.131).
        PlanReviewResolved {
            #[ts(type = "number")]
            request_id: u64,
        },
        /// A tool call finished, failed, or was denied. `output` is truncated for display.
        ToolFinished {
            call_id: String,
            ok: bool,
            output: String,
            /// The tool's name; absent in history recorded before it was sent.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            tool: Option<String>,
            /// Time from `tool_started` to the end; absent when the call never started (denied,
            /// invalid or blocked).
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional, type = "number")]
            duration_ms: Option<u64>,
        },
        /// One model call finished; emitted after every call, so a turn can have several.
        ModelCallCompleted {
            model: String,
            usage: TokenUsage,
            #[ts(type = "number")]
            duration_ms: u64,
            /// Time the call waited for a slot on a local model before it started, which
            /// `duration_ms` leaves out; absent for hosted models.
            #[ts(type = "number | null")]
            queue_wait_ms: Option<u64>,
            /// Time to the first streamed text; absent when the call produced no text.
            #[ts(type = "number | null")]
            time_to_first_token_ms: Option<u64>,
            /// Completion tokens per second after the first token (or over the whole call).
            tokens_per_sec: Option<f64>,
            cost_usd: Option<f64>,
            /// The currency of `cost_usd` when the Imperium Cloud gateway charged it (`AUD` or
            /// `USD`, the account's billing currency); absent for a cost priced locally, which is in
            /// US dollars. The amount is the gateway's charge, not a conversion.
            #[serde(default)]
            cost_currency: Option<String>,
        },
        /// What the model read on the call just completed, by category, from the request exactly as
        /// sent; follows that call's `model_call_completed`. When the provider reported
        /// `prompt_tokens`, the categories add up to it.
        ContextBreakdown {
            model: String,
            /// Tokens the model can read per request; absent when unknown.
            #[ts(type = "number | null")]
            context_window: Option<u64>,
            method: TokenCountMethod,
            /// The request's parts in a fixed order, leaving out empty ones. The last is
            /// `overhead` (chat template and formatting), which can be negative when the template
            /// drops text the request carried, such as earlier reasoning.
            categories: Vec<ContextCategory>,
            /// The prompt size the provider reported; absent when it reported no usage.
            #[ts(type = "number | null")]
            prompt_tokens: Option<u64>,
            /// Prompt tokens served from the provider's cache.
            #[ts(type = "number")]
            cached_tokens: u64,
            /// The context window the model table's row sets for the model (its `context_window`),
            /// the most the view shows the context filling to. Absent when the row sets none; a
            /// client then falls back to `context_window`.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            configured_window: Option<u64>,
            /// Tokens held back for the reply: the `max_tokens` the call was sent with. Absent when
            /// the call set no cap (hosted models usually set none).
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            reserved_output_tokens: Option<u64>,
            /// Tokens of context a local server holds for this agent (its slot's `n_ctx`, within
            /// the `--ctx-size` pool), used or not. Absent for hosted models and when the server
            /// reported none.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            allocated_context: Option<u64>,
        },
        /// The agent replaced its plan.
        PlanUpdated {
            plan: Plan,
        },
        /// The agent delegated a task to a subagent, whose events carry `task_id` as agent id.
        TaskSpawned {
            task_id: String,
            brief: String,
            model: String,
            /// The subagent's profile (protocol 0.131).
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            profile: Option<String>,
            /// Its reasoning effort.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            effort: Option<String>,
            /// The agent that spawned it; absent for the root agent.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            parent_id: Option<String>,
            /// A short name for the task (3 to 6 words), from the delegator or derived from the
            /// brief; shown instead of the task id. Empty in journals written before titles.
            #[serde(default)]
            title: String,
            /// When it happened, in milliseconds since the Unix epoch; absent in older journals.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            at_ms: Option<u64>,
        },
        /// A subagent finished; its parent receives `report` when it awaits the task.
        TaskFinished {
            task_id: String,
            ok: bool,
            /// The subagent's final reply, truncated for display.
            report: String,
            usage: TokenUsage,
            cost_usd: Option<f64>,
            /// The structured result (`doctrine-result/1`) its final message ended with, when it
            /// held a valid one; absent otherwise. Boxed so the event stays small.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            result: Option<Box<SubagentResult>>,
            /// When it happened, in milliseconds since the Unix epoch; absent in older journals.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            at_ms: Option<u64>,
        },
        /// A subagent stopped at its next safe point because the user steered the root agent (an
        /// in-flight tool call finished first; an in-flight model request was cancelled). Its
        /// conversation is saved up to that point, so `resume_agent` / `session.agent_resume`
        /// continues it, and `resume_agent` with `cancel` / `session.agent_cancel` ends it.
        TaskPaused {
            task_id: String,
            /// What it had done so far, and any messages queued for it that were not delivered.
            progress: String,
            /// When it happened, in milliseconds since the Unix epoch; absent in older journals.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            at_ms: Option<u64>,
        },
        /// A finished subagent was given a follow-up (`resume_agent`, or `session.agent_resume`)
        /// and works again with its earlier conversation; `task_finished` follows as for a new
        /// task. Emitted by the agent that resumed it (`root`).
        TaskResumed {
            task_id: String,
            /// The follow-up message.
            text: String,
            model: String,
            /// When it happened, in milliseconds since the Unix epoch; absent in older journals.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(as = "Option<f64>", optional)]
            at_ms: Option<u64>,
        },
        /// A subagent task collected a counted rejection (protocol 0.108). Emitted under the task's
        /// own agent id, only while the user has bound escalation (`[escalation]`); with nothing
        /// bound no such event exists. `count` is the task's counted rejections in the running turn
        /// (this one included) and `threshold` what fires the escalation hook.
        AgentRejected {
            task_id: String,
            kind: RejectionKind,
            count: u32,
            threshold: u32,
            /// What the task was asked to do, which a task spawned again with the same brief shares:
            /// `count` is the lineage's. Empty in journals written before protocol 0.130.
            #[serde(default)]
            lineage: String,
            /// The session's root turn it was counted in, from 1; 0 in journals written before
            /// protocol 0.130.
            #[serde(default)]
            turn: u32,
        },
        /// The engine started `task_id` as a critic of the task `critiques` (only while escalation is
        /// bound).
        CriticStarted {
            task_id: String,
            critiques: String,
        },
        /// The critic `task_id` finished, and this is the verdict its structured result holds on the
        /// task `critiques`. The engine records it, whatever the dispatcher reports.
        CriticVerdict {
            task_id: String,
            critiques: String,
            /// The lineage of the task it reviewed.
            lineage: String,
            outcome: CriticOutcome,
        },
        /// A task that kept being rejected is taken over as the profile the user bound.
        EscalationTakeover(EscalationTakeover),
        /// A takeover ended and its task is back with the dispatcher.
        EscalationHandback(EscalationHandback),
        /// A takeover is unsure and asks its dispatcher.
        EscalationQuestion(EscalationQuestion),
        /// A task reached the threshold and was not taken over.
        EscalationSkipped(EscalationSkipped),
        /// The agent finished the turn.
        TurnCompleted {
            usage: TokenUsage,
            /// Absent when the model has no configured prices.
            cost_usd: Option<f64>,
            /// Model calls made in this turn.
            steps: u32,
            /// The session's model is local and nothing that could write a file ran in the turn,
            /// so no file was changed, whatever the answer says. Set by the engine for a caller
            /// that is another agent (protocol 0.124).
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            #[ts(as = "Option<bool>", optional)]
            no_file_changed: bool,
        },
        /// The turn ended without an answer: because of an error, or because a stop cancelled it.
        TurnFailed {
            message: String,
            /// Who stopped the turn, when a stop cancelled it. Absent for a turn that failed by
            /// itself, and from an older daemon or journal (protocol 0.129).
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            stopped: Option<StopCause>,
            /// Why it failed, when the daemon knows a reason a client can act on. Absent for any
            /// other failure, and from an older daemon or journal (protocol 0.130).
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            reason: Option<TurnFailReason>,
        },
        /// Something the user should know that is not part of a turn, such as an MCP server that
        /// could not start.
        Notice {
            message: String,
        },
        /// A Ratio harness agent (a harness frame, named by its path) began a model call. Harness
        /// agents are ephemeral: they have no agent record of their own, only these events.
        HarnessCallStarted {
            agent: String,
            harness: String,
            model: String,
        },
        /// A harness agent's model call ended, with what it used. `finish` is `done`,
        /// `max_tokens`, `cancelled` or `failed`.
        HarnessCallCompleted {
            agent: String,
            harness: String,
            model: String,
            usage: TokenUsage,
            finish: String,
            #[ts(type = "number")]
            duration_ms: u64,
        },
        /// A conversation of a Ratio harness holds a labelled (secret) message for the first time.
        /// It names the conversation, the message's index and the label bits, never the text.
        ConversationLabelled {
            #[ts(type = "number")]
            conversation: u64,
            #[ts(type = "number")]
            message: u64,
            #[ts(type = "number")]
            labels: u32,
        },
        /// A model stored a version of a Ratio package (`write_harness`, protocol 0.130). `name` is
        /// `authored:session/<name>`; `closure_hash` is null when the package has errors, and so does
        /// not run; `imports` names the authored packages it imports, each with its version
        /// (`authored:session/tally@2`), whose sources are in events of their own. `untrusted` is
        /// always true: the description, the source and what `diagnostics` quotes are a model's text,
        /// shown as plain text and never followed.
        HarnessAuthored {
            name: String,
            version: u32,
            closure_hash: Option<String>,
            description: String,
            source: String,
            imports: Vec<String>,
            diagnostics: Vec<String>,
            untrusted: bool,
        },
        /// The user answered whether a harness a model named may run with its caller's own authority,
        /// not contained (`run_harness`, protocol 0.130). `name` is the package and `version` an
        /// authored package's (null for one the user offers); the answer is for `closure_hash` at
        /// `authority` and nothing wider. A run that an earlier `session` answer covers has no event.
        HarnessApproved {
            name: String,
            version: Option<u32>,
            closure_hash: String,
            authority: HarnessAuthority,
            decision: HarnessDecision,
        },
        /// One of the agent's task scopes was ejected: its tool results left the conversation for
        /// the scope store (`harness.task_scope`). `scope` names it as its summary block does (`7`,
        /// or `t1/7` for a subagent's) and `fingerprint` is the stored copy's. A resumed session reads
        /// these back, so an id given to two scopes is known after compaction drops the older block.
        ScopeEjected {
            scope: String,
            fingerprint: String,
        },
        /// A task scope opened. `title` is untrusted. This and the four events below carry no
        /// ejected text and go to peers from [`SCOPE_RECORD_PROTOCOL`] on.
        ScopeOpened {
            agent: String,
            id: String,
            title: String,
            kind: String,
        },
        ScopeClosed {
            id: String,
            #[ts(type = "number")]
            ejected_tokens: u64,
            #[ts(type = "number")]
            summary_tokens: u64,
        },
        ScopeRecalled {
            id: String,
            #[ts(type = "number")]
            tokens: u64,
        },
        ItemsCulled {
            dropped: u32,
            indexed: u32,
            #[ts(type = "number")]
            tokens: u64,
            reason: String,
        },
        CompactionFallback {
            reason: String,
        },
        /// The user lifted the conversation's labels.
        ConversationDeclassified {},
        /// The browser needs the user for a step the agent may not do.
        BrowserHandoff {
            reason: String,
        },
        /// Memories recalled into the agent's context for this turn.
        MemoryUsed {
            names: Vec<String>,
        },
        /// The agent saved a memory.
        MemorySaved {
            name: String,
            scope: String,
        },
        /// What the workflow says this agent should load for its role and task.
        ContextManifest {
            role: String,
            items: Vec<ContextItem>,
            documentation: Vec<ContextPointer>,
        },
        /// The agent loaded workflow or documentation references.
        ContextLoaded {
            references: Vec<String>,
        },
        /// A skill's instructions entered this agent's conversation, or a plugin's tools were
        /// activated for the session, on first use. A resumed session replays these to restore
        /// what was loaded: its activated plugins start again, and skills an agent already has are
        /// not loaded twice.
        ExtensionLoaded {
            kind: ExtensionKind,
            name: String,
            /// For a plugin: the tools it added (`mcp__<server>__<tool>`).
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[ts(as = "Option<Vec<String>>", optional)]
            tools: Vec<String>,
        },
        /// With reactive tool loading on, the agent looked up tools it is not offered directly
        /// (`via: search`: a `tool_search` result showed their parameters) or ran one through
        /// `call_tool` (`via: call`). Reported once per tool and agent; only names, never the
        /// schemas, which are outside text.
        ToolsLoaded {
            names: Vec<String>,
            via: ToolLoadVia,
        },
        /// The agent's browser after an action: page, title, and a JPEG screenshot (base64), so
        /// clients can mirror it. `tab` is the tab the page belongs to and `tabs` lists every open
        /// tab, so a client keeps one mirror per tab; both are absent from a daemon older than
        /// protocol 0.35.
        BrowserView {
            url: String,
            title: String,
            screenshot: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            tab: Option<String>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[ts(as = "Option<Vec<crate::methods::BrowserTab>>", optional)]
            tabs: Vec<crate::methods::BrowserTab>,
        },
        /// Who drives the session's browser changed: the user took it over (`user` true; the
        /// agent's browser tools are refused meanwhile) or gave it back.
        BrowserControl {
            user: bool,
        },
        /// The live preview changed: `url` is the loopback page the Preview panel shows, or
        /// absent once it is closed; `command` is the process the session started to serve it.
        PreviewChanged {
            #[serde(default)]
            url: Option<String>,
            #[serde(default)]
            command: Option<String>,
        },
        /// The session waits: a model call hit a usage or rate limit (the turn waits until
        /// `until_unix_ms`, or until resumed early, following the session's resume policy), or
        /// background work is giving way to the user (`until_unix_ms` is 0; it resumes when the
        /// machine is quiet or when the user says to run it now).
        Paused {
            #[ts(type = "number")]
            until_unix_ms: u64,
            reason: String,
            /// Why it waits; older journals have no cause and mean a usage limit.
            #[serde(default)]
            cause: PauseCause,
        },
        /// A model call of `agent_id` waits for local model `model`, and why; sent when the reason
        /// changes while it waits (not for waits under half a second). The call starts without a
        /// further event.
        LocalModelWaiting {
            agent_id: String,
            model: String,
            reason: LocalWaitReason,
            /// For `slot`: how many of the model's slots calls hold now, so a client can say
            /// "waiting for a context slot: 3 in use". Sent again when the count changes while the
            /// call still waits. Absent for any other reason, and from an older daemon.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            slots_in_use: Option<u32>,
        },
        /// The wait ended and the turn continues.
        Resumed {},
        /// The session was stopped, by the user (`session.control` `stop`) or by the daemon: the
        /// root and every subagent halt at their next safe point (a tool call in flight finishes,
        /// but a file search ends at once; a model request in flight is cancelled and is sent
        /// again on resume; a turn a Ratio harness runs is cancelled), their state is kept, local
        /// models may
        /// release their slots, and queued messages wait. The status is `paused` until
        /// `work_resumed`; a restart keeps it stopped. Emitted by the root.
        WorkStopped {},
        /// The user resumed a stopped session (`session.control` `resume`): every agent goes on
        /// from where it halted, and queued messages run. Emitted by the root.
        WorkResumed {},
        /// The session's status changed. `detail` names what it watches, such as `owner/repo#12`.
        StatusChanged {
            status: SessionStatus,
            detail: Option<String>,
        },
        /// An agent generated a media file (relative to the project), with what produced it.
        MediaCreated {
            path: String,
            #[ts(type = "\"image\" | \"speech\"")]
            kind: String,
            prompt: String,
        },
        /// The agent's conversation was compacted to fit `model`'s context window: the system
        /// prompt and the most recent turns were kept verbatim and the older messages replaced by a
        /// summary that `summary_model` wrote.
        ContextCompacted {
            /// The model whose window the conversation was fitted to.
            model: String,
            /// The conversation's size for `model` before and after, counted by `method`.
            #[ts(type = "number")]
            before_tokens: u64,
            #[ts(type = "number")]
            after_tokens: u64,
            /// Messages replaced by the summary.
            summarised_messages: u32,
            /// The tokens the conversation may use: the window less room for the reply.
            #[ts(type = "number")]
            budget: u64,
            #[ts(type = "number | null")]
            context_window: Option<u64>,
            method: TokenCountMethod,
            summary_model: String,
            /// The compaction carried workflow context (loaded skills, workflow references) over
            /// verbatim, so a skill an agent loaded is still loaded. Absent in journals written
            /// before that, whose compactions summarised them.
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            #[ts(as = "Option<bool>", optional)]
            kept_context: bool,
        },
        /// The session's model changed; turns from now on use `to`. `compacted` says whether the
        /// conversation was compacted first (a `context_compacted` event precedes this one). `from`
        /// is empty when the session had no model before.
        ModelChanged {
            from: String,
            to: String,
            compacted: bool,
        },
        /// A message arrived while the agent was busy and waits for it: a queued message runs as
        /// the agent's next turn, a steering one joins its running turn at the next safe point.
        /// `queue_changed` follows with the whole queue.
        MessageQueued {
            id: String,
            text: String,
            steer: bool,
        },
        /// The agent's queue after a message was queued, edited, removed, delivered, or joined the
        /// running turn. The latest one is the queue; a resumed session restores it.
        QueueChanged {
            messages: Vec<QueuedMessage>,
        },
        /// A steering message joined the running turn: the model reads it, as a user message
        /// marked as steering, on its next call. The turn goes on. Subagents the root agent was
        /// running were paused for it (`task_paused`), and `paused` lists them; the root reads
        /// their status with the message and decides whether to resume, re-brief, or cancel them.
        Steered {
            id: String,
            text: String,
            #[serde(default)]
            paused: Vec<String>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            #[ts(as = "Option<Vec<Attachment>>", optional)]
            attachments: Vec<Attachment>,
            /// The preceding assistant reply was cut off by this steer; the interrupted text
            /// remains in the conversation and is not repeated in this event.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            interrupted_model: Option<bool>,
            /// Whether the user typed this message (rather than the app or another agent).
            /// Missing in older events, which recovery treats conservatively as app-authored.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            user_typed: Option<bool>,
        },
        /// The daemon offers to download a local model better suited to what the session needs.
        /// Nothing is downloaded unless the user accepts with `session.suggestion_respond`.
        ModelSuggestion {
            /// Names the suggestion in `session.suggestion_respond` and `model_suggestion_update`.
            id: String,
            /// `local` (a general local model), `vision`, `tools`, `code`, or `context`.
            need: String,
            /// The Hugging Face repository, `owner/name`.
            repo: String,
            /// The GGUF quantisation chosen to fit this machine.
            quant: String,
            /// What the session can switch to once it is downloaded, such as `llamacpp:Qwen3-4B-Q4_K_M`.
            model: String,
            /// The download's size, a vision projector included.
            #[ts(type = "number")]
            size_bytes: u64,
            /// How it would load here: `gpu`, `partial` (split with system memory), or `cpu`.
            #[ts(type = "\"gpu\" | \"partial\" | \"cpu\"")]
            fit: String,
            /// Why it is suggested, in words for the user.
            reason: String,
            /// The multimodal projector is downloaded too.
            mmproj: bool,
        },
        /// What became of a model suggestion.
        ModelSuggestionUpdate {
            id: String,
            /// `downloading` (with `job_id`; follow `models.download_progress`), `ready` (with
            /// `model`; switch with `session.control` `set_model`), `failed` or `cancelled` (with
            /// `message`), `dismissed` (not now), or `disabled` (don't ask again: suggestions are
            /// off).
            #[ts(
                type = "\"downloading\" | \"ready\" | \"failed\" | \"cancelled\" | \"dismissed\" | \"disabled\""
            )]
            state: String,
            job_id: Option<String>,
            model: Option<String>,
            message: Option<String>,
        },
        /// The agent paused to ask the user a batch of questions; answer with `session.answer`.
        /// Subagents already running keep going meanwhile.
        QuestionsAsked {
            #[ts(type = "number")]
            request_id: u64,
            questions: Vec<Question>,
        },
        /// A batch of questions was answered, from any client, so the rest can close it.
        QuestionsAnswered {
            #[ts(type = "number")]
            request_id: u64,
        },
        /// The agent started summarising older messages to fit `model`'s context window; the
        /// agent waits until `context_compacted` (or, on failure, the turn's failure or a notice).
        /// For the root this can come before the turn's `turn_started`, since a message is fitted
        /// before it is added.
        CompactionStarted {
            model: String,
        },
        /// An agent became a knowledge agent (with its card), the card changed (a question was
        /// asked or answered, its sources went stale), or it was retired (`retired`, no card).
        /// Emitted under the knowledge agent's id; a replayed journal rebuilds the cards from these.
        KnowledgeChanged {
            agent_id: String,
            card: Option<Box<KnowledgeCard>>,
            retired: bool,
        },
        /// An agent asked a knowledge agent a question (`ask_agent`). `text` is clipped to 2,000
        /// characters. Emitted under the asker's id.
        QuestionAsked {
            question_id: String,
            from: String,
            to: String,
            text: String,
            #[ts(type = "number")]
            at_ms: u64,
        },
        /// A question ended. `answer` is clipped to 2,000 characters (the asker got the whole
        /// reply, up to 8,000); `usage` and `cost_usd` are what answering cost the knowledge agent,
        /// and `cached_ratio` the share of the prompt the provider or runtime reported as cached.
        /// Emitted under the asker's id.
        QuestionAnswered {
            question_id: String,
            outcome: QuestionOutcome,
            answer: String,
            degraded: bool,
            untrusted_web: bool,
            untrusted_tools: bool,
            usage: TokenUsage,
            cost_usd: Option<f64>,
            cached_ratio: Option<f64>,
            #[ts(type = "number")]
            at_ms: u64,
        },
        /// A piece of the reply to the question `question_id`, as the knowledge agent writes it.
        /// Emitted under the asker's id.
        QuestionDelta {
            question_id: String,
            text: String,
        },
    }
);

wire_copy!(
    /// Who a turn is for (protocol 0.131). Only the daemon sets it, and it never changes the
    /// permission mode a turn runs with.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum TurnPriority {
        /// The user is waiting for it.
        #[default]
        User,
        /// Work nobody is waiting for (a schedule, a review): it gives way to the user.
        Unattended,
    }
);

impl TurnPriority {
    pub fn is_user(&self) -> bool {
        *self == TurnPriority::User
    }
}

wire!(
    /// A message waiting for an agent.
    pub struct QueuedMessage {
        /// `q1`, `q2`, ...: unique in the session.
        pub id: String,
        pub text: String,
        /// Joins the agent's running turn at its next safe point instead of waiting for the turn
        /// to end; when no turn is running it starts one.
        pub steer: bool,
        /// Files attached to the message (`session.attach`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<Attachment>>", optional)]
        pub attachments: Vec<Attachment>,
        /// A person typed it in one of their own clients (`session.send` with `typed`), so a
        /// leading `/<skill>` or `/<command>` is expanded when it starts a turn. False for text
        /// the daemon or an agent wrote (a brief for a session an agent starts, an initiative
        /// suggestion, a message to a persistent agent), which reaches the model as written.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        pub user_typed: bool,
        /// Set by the daemon; `user` when absent.
        #[serde(default, skip_serializing_if = "TurnPriority::is_user")]
        #[ts(as = "Option<TurnPriority>", optional)]
        pub priority: TurnPriority,
        /// Who sent it (a schedule or agent id); only messages of one sender are merged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub sender: Option<String>,
        /// How many merged messages it stands for; 0 and 1 both mean one.
        #[serde(default, skip_serializing_if = "is_zero")]
        #[ts(as = "Option<u32>", optional)]
        pub count: u32,
    }
);

fn is_zero(n: &u32) -> bool {
    *n == 0
}

wire!(
    /// A file attached to a user message: staged with `session.attach`, then sent with
    /// `session.send`. Text files are inlined into the message (up to a limit, with a truncation
    /// marker), a PDF's text is extracted, an image goes to the model as an image when the
    /// session's model has vision, and anything else is a path the agent can read with its tools.
    pub struct Attachment {
        /// `a<time>-<n>`: unique in the session.
        pub id: String,
        /// The file name shown, such as `report.pdf`.
        pub name: String,
        pub kind: AttachmentKind,
        /// The media type, such as `image/png`.
        pub mime: String,
        #[ts(type = "number")]
        pub size: u64,
        /// Where the file is: inside one of the session's folders or path grants, or in the
        /// session's attachments folder under the data directory (`copied`).
        pub path: String,
        /// The file was copied into the session's attachments folder (pasted, uploaded, or dropped
        /// from outside the session's folders).
        #[serde(default)]
        pub copied: bool,
        /// Images (an image, or a PDF's embedded page images) go to the model as images. Set by
        /// the daemon when the message is sent, from whether the session's model has vision;
        /// without it an image is a path reference.
        #[serde(default)]
        pub vision: bool,
        /// A small `data:image/...` thumbnail for transcripts (at most 64 KiB), made by the client.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub preview: Option<String>,
    }
);

wire_copy!(
    /// What an attachment is, which decides how the model receives it.
    #[derive(Hash)]
    #[serde(rename_all = "snake_case")]
    pub enum AttachmentKind {
        /// PNG, JPEG, GIF, or WebP.
        Image,
        Pdf,
        /// UTF-8 text: inlined into the message.
        Text,
        /// Anything else: a path the agent reads with its tools.
        File,
    }
);

wire_copy!(
    /// How `session.send` delivers a message.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum SendMode {
        /// Start a turn now when the agent is idle; otherwise wait in its queue and run as a new
        /// turn after the current one, in order.
        #[default]
        Queue,
        /// Join the running turn after its current model response and tool calls, before the next
        /// model call, without cancelling it. Like `queue` when no turn is running.
        Steer,
    }
);

wire!(
    /// One question for the user, with the answer the agent suggests.
    pub struct Question {
        pub question: String,
        #[serde(default)]
        pub options: Vec<String>,
        pub recommended: String,
    }
);

wire_float!(
    /// The authority a harness would run with, as the user is asked about it: the tools it may call,
    /// the permission mode and folders those calls are held to, and its caps, null where it has none.
    pub struct HarnessAuthority {
        pub tools: Vec<String>,
        pub mode: String,
        pub folders: Vec<String>,
        #[ts(type = "number | null")]
        pub tokens: Option<u64>,
        pub cost_usd: Option<f64>,
    }
);

wire_copy!(
    /// The user's answer about a harness at its caller's authority: this run, every run of the same
    /// version within that authority for the session, or no.
    #[serde(rename_all = "snake_case")]
    pub enum HarnessDecision {
        Once,
        Session,
        Denied,
    }
);

wire!(
    /// An instruction file or section in a context manifest.
    pub struct ContextItem {
        pub reference: String,
        pub reason: String,
        pub required: bool,
        pub tokens: u32,
    }
);

wire!(
    /// A pointer to project documentation in a context manifest.
    pub struct ContextPointer {
        pub reference: String,
        pub reason: String,
        pub summary: String,
    }
);

wire_copy!(
    #[derive(Default)]
    pub struct TokenUsage {
        #[ts(type = "number")]
        pub prompt_tokens: u64,
        #[ts(type = "number")]
        pub completion_tokens: u64,
        #[ts(type = "number")]
        pub cached_tokens: u64,
    }
);

wire!(
    /// One part of a model request in a context breakdown.
    pub struct ContextCategory {
        /// A stable id: `system_base`, `system_skills` (the skill and plugin index),
        /// `skills_loaded` (skill instructions loaded on use, or eagerly), `system_memory`,
        /// `system_citations`, `system_project`, `tools_builtin`, `tools_mcp`, `tools_plugins`
        /// (tools of activated plugins), `summary` (a compacted conversation's
        /// summary), `scope_summaries`, `culled`, `manifest`, `memories`, `user`, `notices`, `assistant`, `tool_results`, or `overhead`.
        /// Clients show unknown keys by their label.
        pub key: String,
        pub label: String,
        /// Only `overhead` can be negative.
        #[ts(type = "number")]
        pub tokens: i64,
    }
);

wire_copy!(
    /// What an `extension_loaded` event loaded.
    #[serde(rename_all = "snake_case")]
    pub enum ExtensionKind {
        Skill,
        Plugin,
    }
);

wire_copy!(
    /// How a `tools_loaded` event came about.
    #[serde(rename_all = "snake_case")]
    pub enum ToolLoadVia {
        /// A `tool_search` result showed the tools' parameters.
        Search,
        /// The tools were run through `call_tool`.
        Call,
    }
);

wire_copy!(
    /// How a context breakdown was counted.
    #[serde(rename_all = "snake_case")]
    pub enum TokenCountMethod {
        /// Each part counted with the model's own tokenizer; the overhead is the provider's
        /// reported prompt size minus the parts.
        Exact,
        /// Each part estimated, then scaled so the parts add up to the provider's reported prompt
        /// size.
        Calibrated,
        /// The provider reported no usage: parts are counted with the tokenizer where one is
        /// available, else estimated, and the formatting overhead is estimated.
        Estimated,
    }
);

wire_copy!(
    /// Where an agent stands, in `session.agents`.
    #[serde(rename_all = "snake_case")]
    pub enum AgentStatus {
        /// Working on a turn.
        Running,
        /// Finished its last turn; a subagent can be resumed with a follow-up.
        Idle,
        /// Its last turn failed; a subagent can still be resumed.
        Failed,
        /// The daemon stopped while it was working; it can be resumed from where it was saved.
        Interrupted,
        /// Paused at a safe point for a steering message to the root agent; it can be resumed
        /// from where it was saved, or cancelled.
        Paused,
    }
);

wire_float!(
    /// An agent of a session and its kept state, from `session.agents`.
    pub struct AgentSummary {
        /// `root`, or a subagent's task id (`t1`, ...).
        pub agent_id: String,
        /// The agent that started it; `None` for the root.
        pub parent: Option<String>,
        /// The workflow role it loads files for: `root`, `leaf`, or what its delegator asked.
        pub role: String,
        /// A short name for lists: the title it was spawned with (or one derived from its brief).
        pub title: String,
        /// Its brief (empty for the root).
        pub task: String,
        /// The model spec it last ran on.
        pub model: String,
        /// Served by a local runtime, which it takes a slot on for each turn.
        pub local: bool,
        pub status: AgentStatus,
        /// Its conversation is kept, so `resume_agent` / `session.agent_resume` can continue it.
        /// Always false for the root, which is continued by sending the session a message.
        pub resumable: bool,
        /// Turns it has run (the brief and every follow-up).
        pub turns: u32,
        /// Messages in its kept conversation.
        pub messages: u32,
        /// Every model call it made, across turns.
        pub usage: TokenUsage,
        pub cost_usd: Option<f64>,
        /// Its latest plan, when it kept one.
        pub plan: Option<Plan>,
        /// Its latest report (a subagent's final reply), truncated.
        pub last_report: Option<String>,
        /// When its state last changed, in milliseconds since the Unix epoch.
        #[ts(type = "number")]
        pub updated_at_ms: u64,
        // Set while the agent is kept as a knowledge agent (protocol 0.38).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub knowledge: Option<KnowledgeCard>,
        // The Ratio harness package a subagent runs instead of the native loop (`user:aedile`),
        // from `spawn_agent`'s `harness` or its agent file's; absent for the native loop
        // (protocol 0.107).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub harness: Option<String>,
        /// The paired computer the subagent runs on; none is this one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub machine: Option<String>,
    }
);

// A knowledge agent's card (docs/21-knowledge-agents.md): an idle subagent kept so other agents
// can ask it questions instead of reading what it read again.
wire_float!(
    pub struct KnowledgeCard {
        pub agent_id: String,
        pub title: String,
        pub model: String,
        pub local: bool,
        // What the promoter said it knows about.
        pub topic: String,
        // What the agent read, newest first, at most 50; `more_sources` counts the rest.
        pub sources: Vec<KnowledgeSource>,
        pub more_sources: u32,
        pub untrusted: KnowledgeUntrusted,
        // The kept conversation's size and the model's window, in tokens.
        #[ts(type = "number")]
        pub context_tokens: u64,
        #[ts(type = "number | null")]
        pub context_window: Option<u64>,
        // What one question is expected to cost; absent when it cannot be told.
        pub est_question_cost: Option<QuestionCost>,
        // The share of the latest fork's prompt that was reported as cached.
        pub last_cached_ratio: Option<f64>,
        // Answers given so far, and what they cost.
        pub questions: u32,
        pub usage: TokenUsage,
        pub cost_usd: Option<f64>,
        pub status: KnowledgeStatus,
        // Questions waiting for a free answer slot.
        pub queued: u32,
        // The share of the file sources that changed since they were read.
        pub stale_fraction: f64,
    }
);

// One thing a knowledge agent read.
wire!(
    pub struct KnowledgeSource {
        pub kind: KnowledgeSourceKind,
        // A path, a search pattern, or a URL.
        pub target: String,
        // For a file: its size and modified time when it was read.
        #[ts(type = "number | null")]
        pub size: Option<u64>,
        #[ts(type = "number | null")]
        pub modified_ms: Option<u64>,
        // The file changed since it was read (checked at each question).
        pub stale: bool,
    }
);

wire_copy!(
    #[serde(rename_all = "snake_case")]
    pub enum KnowledgeSourceKind {
        File,
        Dir,
        Search,
        Url,
    }
);

// Where outside material may be in a knowledge agent's context: `web` for web search and fetch
// results (or a browser tool's), `tools` for MCP and plugin tool results.
wire_copy!(
    #[derive(Default)]
    pub struct KnowledgeUntrusted {
        pub web: bool,
        pub tools: bool,
    }
);

wire_float!(
    #[derive(Copy)]
    pub struct QuestionCost {
        #[ts(type = "number")]
        pub tokens: u64,
        pub cost_usd: Option<f64>,
    }
);

wire_copy!(
    #[serde(rename_all = "snake_case")]
    pub enum KnowledgeStatus {
        Ready,
        // Forks are answering questions.
        Answering,
        // Resumed for more work: questions wait until its turn finishes.
        Busy,
    }
);

wire_copy!(
    #[serde(rename_all = "snake_case")]
    pub enum QuestionOutcome {
        Answered,
        Timeout,
        Cancelled,
        Refused,
        Failed,
    }
);

wire_default!(
    /// A goal and the steps toward it, kept by an agent with the `update_plan` tool.
    pub struct Plan {
        pub goal: String,
        pub steps: Vec<PlanStep>,
        /// Gaps the agent filled itself, each with the value it chose.
        #[serde(default)]
        pub assumptions: Vec<String>,
        /// Decisions left to the user, or that cannot be researched.
        #[serde(default)]
        pub open_questions: Vec<String>,
    }
);

wire!(
    /// One stage of a plan. Everything after `status` is optional so plans saved before those
    /// fields existed still load.
    pub struct PlanStep {
        pub title: String,
        pub status: StepStatus,
        /// Titles of the steps that must finish first.
        #[serde(default)]
        pub depends_on: Vec<String>,
        /// Who does the step: the agent itself, or a subagent and its tier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub owner: Option<String>,
        /// The check that shows the step is done.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub acceptance: Option<String>,
    }
);

wire_copy!(
    #[serde(rename_all = "snake_case")]
    pub enum StepStatus {
        Pending,
        InProgress,
        Done,
        Blocked,
        Skipped,
    }
);

wire_copy!(
    /// An answer the daemon offers for a permission request (`PermissionRequested.options`).
    #[serde(rename_all = "snake_case")]
    pub enum PermissionOption {
        /// This call.
        Allow,
        /// This call, saving `suggested_rules` so that calls like it do not ask again.
        AllowAlways,
        /// This call and the ones like it for the rest of the session.
        AllowForSession,
        /// This call, and the session goes on in `auto` mode.
        AllowAndSwitchMode,
        /// No. On the root agent's request it also ends the turn.
        Deny,
        /// No, with a comment the agent reads; the turn goes on.
        DenyWithComment,
    }
);

/// The user's answer to a permission request. `allow_always` saves the rules it lists (each one
/// of the request's `suggested_rules`) to the session's environment; `allow_and_switch_mode` puts
/// the session in `auto` mode; a bare `deny` of the root agent's request also ends its turn, while
/// `deny` with a comment gives the comment to the agent, which goes on.
#[derive(Debug, Clone, PartialEq, Eq, TS)]
#[ts(export, rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow,
    /// Allow calls like this one for the rest of the session, where that is offered.
    AllowForSession,
    AllowAlways {
        rules: Vec<crate::permissions::PermissionRule>,
    },
    AllowAndSwitchMode,
    Deny,
    /// `{"deny": {"comment": "..."}}` on the wire, beside the bare `"deny"` older clients send.
    #[ts(rename = "deny")]
    DenyWithComment {
        comment: String,
    },
}

impl PermissionDecision {
    /// A denial that tells the agent why; a bare one when `comment` is blank.
    pub fn deny_with(comment: impl Into<String>) -> Self {
        let comment = comment.into();
        if comment.trim().is_empty() {
            PermissionDecision::Deny
        } else {
            PermissionDecision::DenyWithComment { comment }
        }
    }

    /// Whether the call runs.
    pub fn allows(&self) -> bool {
        !matches!(
            self,
            PermissionDecision::Deny | PermissionDecision::DenyWithComment { .. }
        )
    }
}

/// [`PermissionDecision`] as JSON: `deny` is both a bare word and an object, which one derived
/// enum cannot say.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum WireDecision {
    Bare(BareDecision),
    Detailed(DetailedDecision),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BareDecision {
    Allow,
    AllowForSession,
    AllowAndSwitchMode,
    Deny,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DetailedDecision {
    AllowAlways {
        rules: Vec<crate::permissions::PermissionRule>,
    },
    Deny {
        comment: String,
    },
}

impl Serialize for PermissionDecision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.clone() {
            PermissionDecision::Allow => WireDecision::Bare(BareDecision::Allow),
            PermissionDecision::AllowForSession => {
                WireDecision::Bare(BareDecision::AllowForSession)
            }
            PermissionDecision::AllowAndSwitchMode => {
                WireDecision::Bare(BareDecision::AllowAndSwitchMode)
            }
            PermissionDecision::Deny => WireDecision::Bare(BareDecision::Deny),
            PermissionDecision::AllowAlways { rules } => {
                WireDecision::Detailed(DetailedDecision::AllowAlways { rules })
            }
            PermissionDecision::DenyWithComment { comment } => {
                WireDecision::Detailed(DetailedDecision::Deny { comment })
            }
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PermissionDecision {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match WireDecision::deserialize(deserializer)? {
            WireDecision::Bare(BareDecision::Allow) => PermissionDecision::Allow,
            WireDecision::Bare(BareDecision::AllowForSession) => {
                PermissionDecision::AllowForSession
            }
            WireDecision::Bare(BareDecision::AllowAndSwitchMode) => {
                PermissionDecision::AllowAndSwitchMode
            }
            WireDecision::Bare(BareDecision::Deny) => PermissionDecision::Deny,
            WireDecision::Detailed(DetailedDecision::AllowAlways { rules }) => {
                PermissionDecision::AllowAlways { rules }
            }
            WireDecision::Detailed(DetailedDecision::Deny { comment }) => {
                PermissionDecision::deny_with(comment)
            }
        })
    }
}

/// The first protocol whose daemon sends the scope record, conversation label and browser
/// handoff events.
pub const SCOPE_RECORD_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 131,
};

/// The first protocol whose daemon sends `question_delta`.
pub const QUESTION_DELTA_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 132,
};

method!(
    /// `session.declassify_challenge`: the desktop app's own call: a single-use challenge for the native dialog.
    pub SessionDeclassifyChallenge("session.declassify_challenge"): SessionDeclassifyChallengeParams => SessionDeclassifyChallengeResult
);

wire_default!(
    pub struct SessionDeclassifyChallengeParams {
        pub session_id: String,
    }
);

wire_default!(
    pub struct SessionDeclassifyChallengeResult {
        pub challenge: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub expires_ms: u64,
    }
);

method!(
    /// `session.declassify`: the desktop app's own call: lift the labels, after the user confirmed.
    pub SessionDeclassify("session.declassify"): SessionDeclassifyParams => crate::methods::Accepted
);

wire_default!(
    pub struct SessionDeclassifyParams {
        pub session_id: String,
        pub challenge: String,
    }
);

wire_copy!(
    /// An answer to a site question.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum BrowserSiteChoice {
        AllowOnce,
        Always,
        #[default]
        DenyOnce,
        Never,
    }
);

wire_default!(
    /// The site a browser permission request is about.
    pub struct BrowserSiteAsk {
        pub pattern: String,
        #[serde(default)]
        pub choices: Vec<BrowserSiteChoice>,
    }
);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn attachment() -> Attachment {
        Attachment {
            id: "a1".into(),
            name: "shot.png".into(),
            kind: AttachmentKind::Image,
            mime: "image/png".into(),
            size: 42,
            path: "/data/attachments/s1/a1-shot.png".into(),
            copied: true,
            vision: true,
            preview: Some("data:image/jpeg;base64,AA==".into()),
        }
    }

    /// Cache writes are priced into `cost_usd` when a call is made and are not journalled, so a
    /// call recorded before they were counted reads as before.
    #[test]
    fn a_recorded_model_call_still_reads() {
        let event: SessionEvent = serde_json::from_value(json!({
            "type": "model_call_completed",
            "model": "claude:claude-opus-5-6",
            "usage": { "prompt_tokens": 100, "completion_tokens": 5, "cached_tokens": 40 },
            "duration_ms": 12,
            "cost_usd": 0.5,
        }))
        .unwrap();
        assert!(matches!(
            event,
            SessionEvent::ModelCallCompleted { usage, .. } if usage.cached_tokens == 40
        ));
    }

    #[test]
    fn attachments_round_trip_and_older_events_still_read() {
        let started = SessionEvent::TurnStarted {
            text: "look".into(),
            attachments: vec![attachment()],
        };
        let wire = serde_json::to_value(&started).unwrap();
        assert_eq!(wire["attachments"][0]["kind"], "image");
        assert_eq!(
            serde_json::from_value::<SessionEvent>(wire).unwrap(),
            started
        );
        // A message without attachments serialises as before, and journals written before
        // attachments existed still read.
        let plain = SessionEvent::TurnStarted {
            text: "hi".into(),
            attachments: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({"type": "turn_started", "text": "hi"})
        );
        let old: QueuedMessage =
            serde_json::from_value(json!({"id": "q1", "text": "hi", "steer": false})).unwrap();
        assert!(old.attachments.is_empty() && !old.user_typed);
        let minimal: Attachment = serde_json::from_value(json!({
            "id": "a2", "name": "notes.txt", "kind": "text", "mime": "text/plain",
            "size": 3, "path": "/p/notes.txt"
        }))
        .unwrap();
        assert!(!minimal.copied && !minimal.vision && minimal.preview.is_none());
    }

    #[test]
    fn steered_interruption_marker_is_optional_for_older_events() {
        let old: SessionEvent = serde_json::from_value(json!({
            "type": "steered", "id": "q1", "text": "continue", "paused": []
        }))
        .unwrap();
        assert!(matches!(
            old,
            SessionEvent::Steered {
                interrupted_model: None,
                user_typed: None,
                ..
            }
        ));

        let interrupted = SessionEvent::Steered {
            id: "q2".into(),
            text: "change direction".into(),
            paused: Vec::new(),
            attachments: Vec::new(),
            interrupted_model: Some(true),
            user_typed: Some(true),
        };
        let wire = serde_json::to_value(&interrupted).unwrap();
        assert_eq!(wire["interrupted_model"], true);
        assert_eq!(wire["user_typed"], true);
        assert_eq!(
            serde_json::from_value::<SessionEvent>(wire).unwrap(),
            interrupted
        );
    }

    /// `question_delta` (0.132) round-trips, and a journal written before it still reads.
    #[test]
    fn a_question_delta_round_trips_beside_an_older_journal() {
        let delta = SessionEvent::QuestionDelta {
            question_id: "q1".into(),
            text: "the answer so".into(),
        };
        let wire = json!({"type": "question_delta", "question_id": "q1", "text": "the answer so"});
        assert_eq!(serde_json::to_value(&delta).unwrap(), wire);
        assert_eq!(serde_json::from_value::<SessionEvent>(wire).unwrap(), delta);
        let asked: SessionEvent = serde_json::from_value(json!({
            "type": "question_asked", "question_id": "q1", "from": "root", "to": "k",
            "text": "why", "at_ms": 1,
        }))
        .unwrap();
        assert!(matches!(asked, SessionEvent::QuestionAsked { .. }));
        const { assert!(QUESTION_DELTA_PROTOCOL.minor > SCOPE_RECORD_PROTOCOL.minor) };
    }

    #[test]
    fn send_params_carry_attachments() {
        let params = crate::methods::SessionSendParams {
            session_id: "s1".into(),
            text: String::new(),
            mode: None,
            agent_id: None,
            confirm_budget: None,
            attachments: vec![attachment()],
            typed: true,
        };
        let wire = serde_json::to_value(&params).unwrap();
        assert_eq!(wire["attachments"][0]["id"], "a1");
        assert_eq!(
            serde_json::from_value::<crate::methods::SessionSendParams>(wire).unwrap(),
            params
        );
        let bare: crate::methods::SessionSendParams =
            serde_json::from_value(json!({"session_id": "s1", "text": "hi"})).unwrap();
        assert!(bare.attachments.is_empty());
        // Left out, a message is not one a person typed: no `/` expansion.
        assert!(!bare.typed);
    }

    #[test]
    fn a_program_calls_parent_and_a_withdrawn_request_are_additive() {
        let started = SessionEvent::ToolStarted {
            call_id: "c1:1".into(),
            tool: "read_file".into(),
            summary: "read a.txt".into(),
            arguments: None,
            parent_call_id: Some("c1".into()),
        };
        assert_eq!(
            serde_json::to_value(&started).unwrap(),
            json!({"type":"tool_started","call_id":"c1:1","tool":"read_file","summary":"read a.txt","parent_call_id":"c1"})
        );
        // History recorded before the field existed reads back without it.
        let old: SessionEvent = serde_json::from_value(
            json!({"type":"tool_started","call_id":"c","tool":"t","summary":"s"}),
        )
        .unwrap();
        assert!(matches!(
            old,
            SessionEvent::ToolStarted {
                parent_call_id: None,
                ..
            }
        ));
        let withdrawn = SessionEvent::PermissionWithdrawn {
            request_id: 7,
            reason: "the program waited too long for approval".into(),
        };
        assert_eq!(
            serde_json::to_value(&withdrawn).unwrap(),
            json!({"type":"permission_withdrawn","request_id":7,"reason":"the program waited too long for approval"})
        );
    }

    #[test]
    fn events_are_tagged_by_type() {
        let event = SessionEvent::PermissionRequested {
            request_id: 3,
            tool: "write_file".into(),
            summary: "write a.txt".into(),
            suggested_rule: None,
            options: Vec::new(),
            suggested_rules: Vec::new(),
            user_only: None,
            worker: None,
            site: None,
        };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            json!({"type":"permission_requested","request_id":3,"tool":"write_file","summary":"write a.txt"})
        );
        let suggested = SessionEvent::PermissionRequested {
            request_id: 4,
            tool: "run_command".into(),
            summary: "run `cargo test`".into(),
            suggested_rule: Some(crate::permissions::PermissionRule {
                tool: "run_command".into(),
                pattern: "cargo test".into(),
                action: crate::permissions::RuleAction::Allow,
            }),
            options: vec![PermissionOption::Allow, PermissionOption::AllowAlways],
            suggested_rules: vec![crate::permissions::PermissionRule {
                tool: "run_command".into(),
                pattern: "cargo test".into(),
                action: crate::permissions::RuleAction::Allow,
            }],
            user_only: Some(true),
            worker: None,
            site: None,
        };
        assert_eq!(
            serde_json::to_value(&suggested).unwrap()["options"],
            json!(["allow", "allow_always"])
        );
        assert_eq!(
            serde_json::to_value(&suggested).unwrap()["suggested_rules"],
            json!([{"tool":"run_command","pattern":"cargo test","action":"allow"}])
        );
        assert_eq!(
            serde_json::to_value(&suggested).unwrap()["user_only"],
            json!(true)
        );
        assert_eq!(
            serde_json::to_value(&suggested).unwrap()["suggested_rule"],
            json!({"tool":"run_command","pattern":"cargo test","action":"allow"})
        );
        assert_eq!(
            serde_json::to_value(PermissionDecision::AllowForSession).unwrap(),
            json!("allow_for_session")
        );
    }

    /// The three answers older clients send read as they always did, and a request recorded
    /// before `options` existed still parses.
    #[test]
    fn permission_answers_round_trip_and_the_older_ones_still_parse() {
        let rule = crate::permissions::PermissionRule {
            tool: "run_command".into(),
            pattern: "cargo test".into(),
            action: crate::permissions::RuleAction::Allow,
        };
        for (decision, wire) in [
            (PermissionDecision::Allow, json!("allow")),
            (
                PermissionDecision::AllowForSession,
                json!("allow_for_session"),
            ),
            (PermissionDecision::Deny, json!("deny")),
            (
                PermissionDecision::AllowAndSwitchMode,
                json!("allow_and_switch_mode"),
            ),
            (
                PermissionDecision::AllowAlways {
                    rules: vec![rule.clone()],
                },
                json!({"allow_always": {"rules": [
                    {"tool": "run_command", "pattern": "cargo test", "action": "allow"}
                ]}}),
            ),
            (
                PermissionDecision::deny_with("use pnpm"),
                json!({"deny": {"comment": "use pnpm"}}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&decision).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<PermissionDecision>(wire).unwrap(),
                decision
            );
        }
        // A blank comment is a bare No, and nothing else is read as an answer.
        assert_eq!(
            serde_json::from_value::<PermissionDecision>(json!({"deny": {"comment": " "}}))
                .unwrap(),
            PermissionDecision::Deny
        );
        for bad in [
            json!("yes"),
            json!({"allow": 1}),
            json!({"allow_always": {}}),
        ] {
            assert!(
                serde_json::from_value::<PermissionDecision>(bad.clone()).is_err(),
                "{bad}"
            );
        }
        let old: SessionEvent = serde_json::from_value(json!({
            "type": "permission_requested", "request_id": 1, "tool": "write_file", "summary": "x"
        }))
        .unwrap();
        assert!(matches!(
            old,
            SessionEvent::PermissionRequested { options, suggested_rules, .. }
                if options.is_empty() && suggested_rules.is_empty()
        ));
    }

    #[test]
    fn plans_round_trip_with_their_stage_details() {
        let plan = Plan {
            goal: "ship".into(),
            steps: vec![
                PlanStep {
                    title: "research".into(),
                    status: StepStatus::Done,
                    depends_on: vec![],
                    owner: Some("subagent, standard".into()),
                    acceptance: Some("three sources cited".into()),
                },
                PlanStep {
                    title: "build".into(),
                    status: StepStatus::InProgress,
                    depends_on: vec!["research".into()],
                    owner: None,
                    acceptance: None,
                },
            ],
            assumptions: vec!["Rust 1.80".into()],
            open_questions: vec!["Which licence?".into()],
        };
        let value = serde_json::to_value(&plan).unwrap();
        assert_eq!(value["steps"][1]["depends_on"], json!(["research"]));
        assert!(value["steps"][1].get("owner").is_none());
        assert_eq!(serde_json::from_value::<Plan>(value).unwrap(), plan);
    }

    #[test]
    fn plans_saved_without_stage_details_still_load() {
        let plan: Plan = serde_json::from_value(
            json!({"goal": "g", "steps": [{"title": "t", "status": "pending"}]}),
        )
        .unwrap();
        assert!(plan.assumptions.is_empty() && plan.open_questions.is_empty());
        let step = &plan.steps[0];
        assert!(step.depends_on.is_empty() && step.owner.is_none() && step.acceptance.is_none());
    }

    #[test]
    fn context_breakdowns_serialise_with_their_method() {
        let event = SessionEvent::ContextBreakdown {
            model: "llamacpp:q".into(),
            context_window: Some(8192),
            method: TokenCountMethod::Exact,
            categories: vec![ContextCategory {
                key: "overhead".into(),
                label: "Chat template and formatting".into(),
                tokens: -3,
            }],
            prompt_tokens: None,
            cached_tokens: 0,
            configured_window: None,
            reserved_output_tokens: None,
            allocated_context: None,
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "context_breakdown");
        assert_eq!(value["method"], "exact");
        assert_eq!(value["categories"][0]["tokens"], -3);
        assert_eq!(value["prompt_tokens"], serde_json::Value::Null);
        // The allocation fields are left out when unknown, so an older client sees the old event.
        for key in [
            "configured_window",
            "reserved_output_tokens",
            "allocated_context",
        ] {
            assert!(value.get(key).is_none(), "{key} is omitted when absent");
        }
    }

    #[test]
    fn context_breakdowns_carry_the_allocation_and_read_without_it() {
        let event = SessionEvent::ContextBreakdown {
            model: "llamacpp:q".into(),
            context_window: Some(8192),
            method: TokenCountMethod::Exact,
            categories: Vec::new(),
            prompt_tokens: Some(1200),
            cached_tokens: 0,
            configured_window: Some(32768),
            reserved_output_tokens: Some(2048),
            allocated_context: Some(8192),
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["configured_window"], 32768);
        assert_eq!(value["reserved_output_tokens"], 2048);
        assert_eq!(value["allocated_context"], 8192);
        assert_eq!(
            serde_json::from_value::<SessionEvent>(value).unwrap(),
            event
        );

        // An event journaled by a daemon before 0.69 has none of the three.
        let old = serde_json::json!({
            "type": "context_breakdown",
            "model": "m",
            "context_window": null,
            "method": "estimated",
            "categories": [],
            "prompt_tokens": null,
            "cached_tokens": 0,
        });
        let read: SessionEvent = serde_json::from_value(old).unwrap();
        let SessionEvent::ContextBreakdown {
            configured_window,
            reserved_output_tokens,
            allocated_context,
            ..
        } = read
        else {
            panic!("a context breakdown");
        };
        assert_eq!(
            (configured_window, reserved_output_tokens, allocated_context),
            (None, None, None)
        );
    }
}

wire_copy!(
    /// Why a model call waits for a local model ([`SessionEvent::LocalModelWaiting`]).
    #[serde(rename_all = "snake_case")]
    pub enum LocalWaitReason {
        /// The model is being loaded (or restarted) for it.
        Loading,
        /// The model restarts with a larger KV pool once the calls running on it are done.
        GrowingPool,
        /// The model's KV pool is full of other calls' reservations.
        KvRoom,
        /// Every slot of the model is busy.
        Slot,
        /// Another model is in the way: its calls come first, or it must unload to make room.
        OtherModel,
        /// Waiting for room on the GPU (models in the way finish their calls and are swapped out)
        /// rather than running on the CPU.
        MakingRoom,
        /// Saving the contexts of agents on a model swapped out for this call.
        SavingContext,
        /// Restoring this agent's own context, saved while it waited.
        RestoringContext,
    }
);

wire_copy!(
    /// Why a session is [`SessionEvent::Paused`].
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum PauseCause {
        /// A provider's usage limit.
        #[default]
        UsageLimit,
        /// Background work paused at a step boundary because the machine got busy.
        Load,
        /// Background work that has not started, waiting for a quiet machine.
        Deferred,
    }
);

wire_copy!(
    /// What a session is doing, as clients show it.
    #[serde(rename_all = "snake_case")]
    pub enum SessionStatus {
        /// Nothing running; ready for a message.
        Idle,
        /// A turn is running.
        Working,
        /// Waiting on the user: a permission request, or a turn that failed.
        NeedsAttention,
        /// Waiting for a usage limit to reset, or (background work) for a quiet machine.
        Paused,
        /// A message is waiting, but the session has no model yet; it runs once one is set.
        NeedsModel,
        /// Idle, watching a pull request's checks so failures are fixed reactively.
        Watching,
        /// Its pull request merged.
        Merged,
    }
);

wire!(
    /// How a session waits when a provider says usage has run out.
    pub struct ResumePolicy {
        /// `wait_for_reset` (the provider's reset time, else retry every interval), `at_time`
        /// (wait for a local time such as 03:00, then retry every interval), `retry_every`, or
        /// `stop` (fail the turn).
        #[ts(type = "\"wait_for_reset\" | \"at_time\" | \"retry_every\" | \"stop\"")]
        pub mode: String,
        /// `HH:MM`, local time, for `at_time`.
        pub at_time: Option<String>,
        pub retry_every_minutes: u32,
        /// Give up (fail the turn) after waiting this long in one turn.
        pub max_wait_hours: u32,
    }
);
