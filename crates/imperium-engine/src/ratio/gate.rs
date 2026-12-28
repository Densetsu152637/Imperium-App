//! Dispatch: a Ratio program's tool calls go through the engine's own permission and tool path,
//! exactly as a model's calls in the native loop do.
//!
//! Before anything else, the host checks the call against the frame's `CallScope`, read from
//! Imperium's own record of the frame (never the `FrameCtx` Ratio passes in), then the secrecy
//! of its arguments (the per-call flag and the values' own labels, so a host bypassing Ratio's
//! guard still refuses). Then a [`Dispatcher`] runs it: in a session, the agent whose turn the
//! harness runs, through the same steps as the native loop (the frame's mode, rules and folders
//! through `imperium_policy::scope`, then the profile, the session's rules and mode, the safety
//! floor, hooks, approvals and events).
//!
//! **Cancellation.** The host owns the class table ([`ClassTable`]): reads are `abort`, web reads
//! and MCP tools the user's configuration marks read-only are remote `abort`, a `run_command` whose
//! line is one read-only command is `abort` ([`ClassTable::class_of_call`]), every other tool is
//! `drain`, bounded (browser tools and MCP tools by their own clamps, everything else at Ratio's
//! [`MAX_DRAIN`](::ratio::host::MAX_DRAIN)). A call cancelled while it waits for an approval or a
//! hook is withdrawn: [`CallGate`] makes withdrawing and starting one decision under one lock,
//! so exactly one of them wins and a withdrawn call never runs. A started `abort` call is
//! dropped; a started `drain` call runs to its end, its deadline or its bound, and its result
//! is discarded. After a session stop every call drains.
//!
//! **Confinement.** Three calls reach past what the agent's own check of a frame can see, so the
//! host settles them here: an MCP tool in a frame with fewer tools than the session (its server
//! may call back into Imperium, past the frame's set), a skill's resource file in a frame with
//! folders, and the turn's change list, which such a frame gets for its own folders only.
//!
//! **Built-ins decided as tools.** A built-in with authority that the host runs itself (a memory
//! read, a checkpoint, a rewind, a branch, an approval) goes to the agent as a [`HostTool`]: the
//! agent decides it under the tool's or pseudo-tool's name, as it decides a provider's tool, and
//! calls back what the host gave it only once it may run. No model can name one: a pseudo-tool is
//! refused in a model's calls and in `tools.call_tool`.
//!
//! **Renamed tools.** An evaluation variant can give a tool another tool's name, and only the
//! agent knows the variant's names. The checks above read the name a call carries, so in a frame
//! that holds a call to less than the session does (`holds_less`) the agent refuses a call
//! whose name stands for another of the engine's tools.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

mod tool_decls;

use ::ratio::frame::{Mode, Paths, Scope};
use ::ratio::host::{
    CancelClass, CancelOutcome, DeniedBy, HostError, ToolCall, ToolClass, ToolResult,
};
use ::ratio::{CancelToken, Value};
use imperium_api::{PermissionMode, RuleAction};
use imperium_policy::scope::{CallScope, rule_of};

use super::approvals::ApprovalDesk;
use super::models::sleep_until;
use crate::turn_changes::ChangeReport;

/// The longest a browser tool runs once started (its own page loads time out sooner).
pub const BROWSER_BOUND: Duration = Duration::from_secs(120);

/// The tools a call can be stopped at once in: they only read, here.
const LOCAL_ABORT: &[&str] = &[
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "memory_search",
    "memory_read",
];

/// The tools a call can be stopped at once in, which reach a remote server.
const REMOTE_ABORT: &[&str] = &["web_search", "web_fetch"];

/// The tools that are not secrecy sinks: they read, here, and send nothing anywhere. Every other
/// tool is a sink (a command, the network, a write, an MCP server, another agent).
const NOT_SINKS: &[&str] = &[
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "command_output",
    "command_stop",
    "tool_search",
    "load_skill",
    "preview_close",
    "memory_search",
    "memory_read",
    crate::turn_changes::TOOL,
];

/// The built-ins that run any tool by name: always sinks.
const ANY_TOOL: &[&str] = &[
    "tools.call_tool",
    "tools.mcp_call",
    "tools.dispatch",
    "tools.dispatch_all",
];

/// Imperium's class table: what happens to a call in flight when its branch is cancelled.
#[derive(Debug, Clone, Default)]
pub struct ClassTable {
    /// Classes the user's configuration sets: MCP tools it marks read-only (remote `abort`),
    /// and an MCP server's `timeout_s` as its tools' drain bound. A server's own claim never
    /// lands here.
    configured: BTreeMap<String, ToolClass>,
}

impl ClassTable {
    /// The table with `tool`'s class set by the user's configuration (a drain bound is clamped
    /// to Ratio's maximum).
    #[must_use]
    pub fn with(mut self, tool: &str, class: ToolClass) -> ClassTable {
        let class = match class.max_running {
            Some(max) => ToolClass {
                max_running: Some(max.min(::ratio::host::MAX_DRAIN)),
                ..class
            },
            None => class,
        };
        self.configured.insert(tool.to_owned(), class);
        self
    }

    /// An MCP tool the user's configuration marks read-only: a remote `abort`.
    #[must_use]
    pub fn read_only_mcp(self, tool: &str) -> ClassTable {
        self.with(tool, ToolClass::abort(true))
    }

    /// An MCP tool bounded by its server's `timeout_s`.
    #[must_use]
    pub fn mcp_timeout(self, tool: &str, timeout_s: u64) -> ClassTable {
        self.with(
            tool,
            ToolClass::drain(Duration::from_secs(timeout_s.max(1))),
        )
    }

    /// A tool's class: the configuration's, else the built-in table's, else `drain` at Ratio's
    /// bound (an unlisted tool).
    #[must_use]
    pub fn class(&self, tool: &str) -> ToolClass {
        if let Some(class) = self.configured.get(tool) {
            return *class;
        }
        if LOCAL_ABORT.contains(&tool) {
            return ToolClass::abort(false);
        }
        if REMOTE_ABORT.contains(&tool) {
            return ToolClass::abort(true);
        }
        if tool.starts_with("browser_") {
            return ToolClass::drain(BROWSER_BOUND);
        }
        ToolClass::UNLISTED
    }

    /// The class of one call: a `run_command` in the foreground whose line is a single command of
    /// the read-only set, run from `cwd`, is an `abort`; a compound or redirected line, one that
    /// is not recognised and one with no `cwd` known are `drain`, as the tool is.
    #[must_use]
    pub fn class_of_call(
        &self,
        tool: &str,
        arguments: &str,
        cwd: Option<&std::path::Path>,
    ) -> ToolClass {
        let reads = tool == "run_command"
            && !self.configured.contains_key(tool)
            && matches!(
                (imperium_tools::Invocation::parse(tool, arguments), cwd),
                (Ok(imperium_tools::Invocation::RunCommand { command, background: false, .. }), Some(cwd))
                    if imperium_policy::read_only::is_single_read(&command, cwd)
            );
        if reads {
            ToolClass::abort(false)
        } else {
            self.class(tool)
        }
    }

    /// Whether the user's configuration marks `tool` read-only (an `abort` class of its own).
    fn marks_read_only(&self, tool: &str) -> bool {
        self.configured
            .get(tool)
            .is_some_and(|class| class.class == CancelClass::Abort)
    }

    /// Every tool the table names.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = LOCAL_ABORT
            .iter()
            .chain(REMOTE_ABORT)
            .map(|t| (*t).to_owned())
            .chain(self.configured.keys().cloned())
            .collect();
        names.push("browser_navigate".to_owned());
        names.sort();
        names.dedup();
        names
    }
}

/// What a call waiting to start registered to take back: a pending approval in a broker. Called
/// under the gate's lock when the call is withdrawn.
type Withdraw = Box<dyn FnOnce() + Send>;

enum GateState {
    Waiting(Vec<Withdraw>),
    Started,
    Withdrawn,
}

/// One call's start-or-withdraw decision, made once under one lock.
pub struct CallGate {
    state: Mutex<GateState>,
    /// The call's frame has fewer tools than the session.
    tools_narrowed: bool,
}

impl fmt::Debug for CallGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match &*self.lock() {
            GateState::Waiting(_) => "waiting",
            GateState::Started => "started",
            GateState::Withdrawn => "withdrawn",
        };
        f.debug_struct("CallGate").field("state", &state).finish()
    }
}

impl Default for CallGate {
    fn default() -> Self {
        CallGate {
            state: Mutex::new(GateState::Waiting(Vec::new())),
            tools_narrowed: false,
        }
    }
}

impl CallGate {
    /// The gate of a call from a frame; `tools_narrowed`: it has fewer tools than the session.
    fn in_frame(tools_narrowed: bool) -> CallGate {
        CallGate {
            tools_narrowed,
            ..CallGate::default()
        }
    }

    /// Whether the call's frame has fewer tools than the session.
    pub(crate) fn tools_narrowed(&self) -> bool {
        self.tools_narrowed
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers what a withdrawal takes back (a pending approval). `false` when the call was
    /// already withdrawn: `withdraw` then ran at once, and the caller asks nothing.
    pub fn on_withdraw(&self, withdraw: impl FnOnce() + Send + 'static) -> bool {
        let mut state = self.lock();
        match &mut *state {
            GateState::Waiting(list) => {
                list.push(Box::new(withdraw));
                true
            }
            GateState::Withdrawn => {
                drop(state);
                withdraw();
                false
            }
            GateState::Started => true,
        }
    }

    /// The call is about to run: `false` when it was withdrawn, and it must not run.
    pub fn start(&self) -> bool {
        let mut state = self.lock();
        match &*state {
            GateState::Waiting(_) => {
                *state = GateState::Started;
                true
            }
            GateState::Started => true,
            GateState::Withdrawn => false,
        }
    }

    /// Withdraws the call if it has not started: every pending request it registered is taken
    /// back (a later answer is discarded) and it never runs. `false` when it already started.
    pub fn withdraw(&self) -> bool {
        let mut state = self.lock();
        match std::mem::replace(&mut *state, GateState::Withdrawn) {
            GateState::Waiting(list) => {
                for withdraw in list {
                    withdraw();
                }
                true
            }
            GateState::Withdrawn => true,
            GateState::Started => {
                *state = GateState::Started;
                false
            }
        }
    }

    /// Whether the call started running.
    pub fn started(&self) -> bool {
        matches!(&*self.lock(), GateState::Started)
    }
}

/// How a dispatched call ended, as the native loop decided it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    /// It ran and succeeded.
    Ok,
    /// It ran and reported failure (or its arguments were invalid).
    Failed,
    /// It was refused before it ran.
    Denied(DeniedBy),
    /// A `tool.before` hook blocked it (the hook's message).
    Blocked(String),
}

/// A dispatched call's result: the text the model would be shown, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatched {
    pub text: String,
    pub outcome: CallOutcome,
}

/// The pseudo-tools of the session built-ins (Ratio chapter 06): names that frame tool sets, the
/// user's rules, the permission mode and hooks see, and no model is ever offered.
pub(crate) const PSEUDO_TOOLS: &[&str] = &[
    "ratio_approval",
    "session_checkpoint",
    "session_branch",
    "session_rewind_files",
];

/// What a [`HostTool`] does, which decides how it is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostToolKind {
    /// Reads; runs without asking unless a rule says otherwise.
    Read,
    /// Keeps a restore point and changes no file: runs without asking unless a rule says
    /// otherwise.
    Checkpoint,
    /// Starts another session; asks like a tool that asks by default.
    Branch,
    /// Discards work: asks the user every time, whatever the rules and the mode say.
    Rewind,
    /// `session.request_approval`: the question is the call. An allow rule skips it.
    Approval,
    /// `declassify`: asks the user every time.
    Declassify,
    /// `session.ask`: questions the user answers in words.
    Questions,
}

/// The questions of a `session.ask`, and where the agent puts the answers: not into the call's
/// output, which is recorded, since one may be a secret.
#[derive(Debug, Default)]
pub(crate) struct Questions {
    pub(crate) asked: Vec<imperium_protocol::session::Question>,
    pub(crate) answers: Mutex<Vec<String>>,
}

/// What the host runs once the agent lets it: the text to show for it, or why it failed.
type HostRun = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;

/// A built-in the agent decides as a tool and the host runs.
#[derive(Clone)]
pub struct HostTool {
    kind: HostToolKind,
    summary: String,
    /// The questions the turn's approvals may still ask; each question takes one.
    prompts: Option<Arc<super::approvals::Prompts>>,
    /// What the agent asks instead of running anything ([`HostToolKind::Questions`]).
    questions: Option<Arc<Questions>>,
    run: HostRun,
}

impl fmt::Debug for HostTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostTool")
            .field("kind", &self.kind)
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

impl HostTool {
    /// Whether it asks the user unless a rule or the mode lets it run.
    pub(crate) fn asks(&self) -> bool {
        !matches!(self.kind, HostToolKind::Read | HostToolKind::Checkpoint)
    }

    /// Whether the user is asked every time, whatever the rules, the mode and earlier answers.
    pub(crate) fn asks_every_time(&self) -> bool {
        matches!(self.kind, HostToolKind::Rewind | HostToolKind::Declassify)
    }

    /// Whether what it does reaches past a frame's mode, rules or folders, so a frame narrower
    /// than the session refuses it.
    pub(crate) fn reaches_out(&self) -> bool {
        matches!(self.kind, HostToolKind::Rewind | HostToolKind::Branch)
    }

    /// Whether the user's no is the program's answer, and not a no to the turn.
    pub(crate) fn is_question(&self) -> bool {
        matches!(
            self.kind,
            HostToolKind::Approval | HostToolKind::Declassify | HostToolKind::Questions
        )
    }

    pub(crate) fn questions(&self) -> Option<&Questions> {
        self.questions.as_deref()
    }

    /// Takes one of the turn's questions; `false` when none is left.
    pub(crate) fn may_ask(&self) -> bool {
        self.prompts.as_ref().is_none_or(|prompts| prompts.take())
    }
}

impl imperium_api::ToolProvider for HostTool {
    fn always_asks(&self, _name: &str) -> bool {
        self.asks_every_time()
    }

    fn read_only(&self, _name: &str) -> bool {
        self.kind == HostToolKind::Read
    }

    fn specs(&self) -> Vec<imperium_api::ToolSpec> {
        Vec::new()
    }

    fn handles(&self, _name: &str) -> bool {
        false
    }

    fn check(&self, _name: &str, _arguments: &str) -> Result<imperium_api::ToolCheck, String> {
        Ok(imperium_api::ToolCheck {
            summary: self.summary.clone(),
            ask: self.asks(),
            needs_context: false,
            command: None,
        })
    }

    /// On the blocking pool: it reads and writes files. Once started it runs to its end, so a
    /// cancelled turn never leaves half a rewind.
    fn call<'a>(
        &'a self,
        _context: &'a imperium_api::ToolContext<'a>,
        _name: &'a str,
        _arguments: &'a str,
    ) -> imperium_api::ToolFuture<'a> {
        let run = Arc::clone(&self.run);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || run())
                .await
                .unwrap_or_else(|e| Err(format!("the host's task ended: {e}")))
        })
    }
}

/// A call to run through the engine's dispatch.
#[derive(Debug, Clone)]
pub struct DispatchCall {
    /// The call's id (a program's own call gets one from its effect key).
    pub id: String,
    /// The tool, as the model or program named it.
    pub name: String,
    /// The arguments, as JSON text.
    pub arguments: String,
    /// The frame's scope, from Imperium's own record of the frame.
    pub scope: Arc<Scope>,
    /// The frame's budget ledger (Ratio's, of the evaluation that made the call): what a
    /// subagent the call starts is carved from and charged to.
    pub ledger: super::FrameLedger,
    /// Starts the call, or withdraws it while it waits.
    pub gate: Arc<CallGate>,
    /// The session's approval desk (a dispatcher without a broker of its own asks here).
    pub desk: Arc<ApprovalDesk>,
    /// The frame's tool set is narrower than the session's: a tool that runs other tools
    /// (`run_script`, a subagent) would run them past the frame's set, so it is refused.
    pub tools_narrowed: bool,
    /// The turn's message is in the main conversation (`context.append_turn` or
    /// `context.append_task` ran): what the engine put in it is in view (RATIO-CTX-GATE).
    pub turn_appended: bool,
    /// The tools the frame offers its model, which the answer to an unknown name points at; empty
    /// for a program's own call.
    pub offered: Vec<String>,
    /// Set for a built-in the host runs itself: the agent decides it under `name` and then runs
    /// this, never a tool of that name.
    pub host: Option<HostTool>,
    /// The call carries out a program's `agents.*` operation: the agent answers with values
    /// (`ratio_agent_result`) in place of the tool's prose.
    pub agents: bool,
    /// Set when the caller takes the pictures the call makes: the agent puts them here and
    /// neither shows nor describes them to a model.
    pub images: Option<KeptImages>,
}

/// Where the pictures of a dispatched call go when its caller takes them.
pub type KeptImages = Arc<Mutex<Vec<imperium_api::ToolImage>>>;

/// The future a dispatcher returns.
pub type DispatchFuture = Pin<Box<dyn Future<Output = Dispatched> + Send>>;

/// What runs a program's tool calls: the agent whose turn the harness runs.
pub trait Dispatcher: fmt::Debug + Send + Sync {
    /// Runs `call` through the engine's checks and the tool. Must mark `call.gate` started
    /// right before the tool runs (and not run it when that fails), and register a pending
    /// approval's withdrawal with it. Dropping the future stops the call.
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture;

    /// Whether it decides a [`HostTool`] by the agent's permissions before running it. One that
    /// does not is never given one: the built-ins that need a decision are then refused, and an
    /// approval is asked at the host's own desk.
    fn decides(&self) -> bool {
        false
    }
}

/// A call waiting for the agent whose turn the harness runs, with where its result goes.
pub(crate) struct DispatchJob {
    pub(crate) call: DispatchCall,
    /// Dropped by the host when it stops the call (an abort, a deadline, a withdrawal): the
    /// agent then drops the call.
    pub(crate) reply: tokio::sync::oneshot::Sender<Dispatched>,
}

/// The dispatcher of a session's harness turn: each call goes to the agent, which runs it
/// through the native loop's path between the harness's own steps.
pub(crate) struct AgentDispatch(pub(crate) tokio::sync::mpsc::UnboundedSender<DispatchJob>);

impl fmt::Debug for AgentDispatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentDispatch")
    }
}

impl Dispatcher for AgentDispatch {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        let (reply, answer) = tokio::sync::oneshot::channel();
        let sent = self.0.send(DispatchJob { call, reply }).is_ok();
        Box::pin(async move {
            let gone = || Dispatched {
                text: "The turn ended before this call ran, so it did not run.".to_owned(),
                outcome: CallOutcome::Failed,
            };
            if !sent {
                return gone();
            }
            answer.await.unwrap_or_else(|_| gone())
        })
    }

    fn decides(&self) -> bool {
        true
    }
}

/// The frame's `CallScope` as `imperium_policy` decides on it.
#[must_use]
pub fn call_scope(scope: &Scope) -> CallScope {
    let mode = match scope.mode {
        Mode::Plan => PermissionMode::Plan,
        Mode::Ask => PermissionMode::Ask,
        Mode::Default => PermissionMode::Default,
        Mode::Auto => PermissionMode::Auto,
        Mode::AcceptEdits => PermissionMode::AcceptEdits,
        Mode::Full => PermissionMode::Full,
    };
    let rules = scope
        .rules
        .deny
        .iter()
        .filter_map(|r| rule_of(r, RuleAction::Deny))
        .chain(
            scope
                .rules
                .ask
                .iter()
                .filter_map(|r| rule_of(r, RuleAction::Ask)),
        )
        .collect();
    let folders = match &scope.paths {
        Paths::Any => None,
        Paths::Within(folders) => Some(folders.iter().map(ToString::to_string).collect()),
    };
    CallScope {
        mode,
        rules,
        folders,
    }
}

/// Whether a frame holds a call to less than a session in `session` mode does: fewer tools
/// (`tools_narrowed`), a deny or ask rule, folders, or another mode. A mode looser than the
/// session's counts too, so the doubt falls on the side of refusing.
pub(crate) fn holds_less(scope: &Scope, tools_narrowed: bool, session: PermissionMode) -> bool {
    tools_narrowed
        || !scope.rules.deny.is_empty()
        || !scope.rules.ask.is_empty()
        || scope.paths != Paths::Any
        || call_scope(scope).mode != session
}

/// The frame's own check, before every other: the tool must be in the frame's tool set.
///
/// # Errors
///
/// `Denied { by: attenuation }` for a tool outside it.
pub fn check_tools(scope: &Scope, tool: &str) -> Result<(), HostError> {
    if scope.tools.allows(tool) {
        Ok(())
    } else {
        Err(HostError::Denied {
            by: DeniedBy::Attenuation,
            message: format!("`{tool}` is outside the frame's tools"),
        })
    }
}

/// What the names of the tools MCP servers offer start with.
const MCP_PREFIX: &str = "mcp__";

/// Why the frame refuses a call to a tool in its set whose reach the agent's check of the frame
/// does not see; `None` when nothing here is against it. `tools_narrowed`: the frame's tool set
/// is narrower than the session's.
///
/// - An MCP tool in a tool-narrowed frame: its server may call back into Imperium and start work
///   the frame's set never sees. Only one the user's configuration marks read-only runs.
/// - `load_skill` with a file in a frame with folders: the file lies in the skill's folder, which
///   the host does not know, so it is taken to be outside. A skill's own instructions still load.
fn unconfined(
    scope: &Scope,
    tools_narrowed: bool,
    classes: &ClassTable,
    tool: &str,
    arguments: &str,
) -> Option<String> {
    if tools_narrowed && tool.starts_with(MCP_PREFIX) && !classes.marks_read_only(tool) {
        return Some(format!(
            "`{tool}` is an MCP tool not marked read-only, and the frame has fewer tools than the \
             session: what the server calls in turn could not be held to them"
        ));
    }
    if tool == "load_skill" && scope.paths != Paths::Any && !names_a_skill_only(arguments) {
        return Some(
            "`load_skill` with a file reads outside the frame's folders; without one it loads \
             the skill's instructions"
                .to_owned(),
        );
    }
    None
}

/// Whether the call installs an extension from a frame nobody attends: an install asks the user
/// every time, whatever the rules, the mode and earlier answers, so there it is refused before
/// the agent sees it. A wrapped call is read as the one it stands for.
fn installs_unattended(scope: &Scope, tool: &str, arguments: &str) -> bool {
    let call = imperium_api::ToolCall {
        id: String::new(),
        kind: "function".to_owned(),
        function: imperium_api::FunctionCall {
            name: tool.to_owned(),
            arguments: arguments.to_owned(),
        },
    };
    !scope.attended && crate::agent::effective_call(&call).function.name == "install_extension"
}

/// Why an unattended install did not run.
const INSTALL_UNATTENDED: &str =
    "`install_extension` asks the user every time, and nobody attends this frame; it did not run";

/// Whether a `load_skill` call's arguments name a skill and no file of it. Arguments that cannot
/// be read, or hold anything else, are not taken to.
fn names_a_skill_only(arguments: &str) -> bool {
    let Ok(serde_json::Value::Object(fields)) = serde_json::from_str(arguments) else {
        return false;
    };
    fields.iter().all(|(name, value)| match name.as_str() {
        "name" => true,
        "file" => value.is_null() || value.as_str() == Some(""),
        _ => false,
    })
}

/// `report` with only the files in the frame's folders. A listed path is absolute or relative to
/// `root`, the working folder; one that cannot be placed is left out. `total` counts what is
/// kept, so the files left out are not hinted at.
fn within_folders(mut report: ChangeReport, root: Option<&str>, scope: &CallScope) -> ChangeReport {
    report.changes.retain(|change| {
        let path = change.path.as_str();
        let absolute = if std::path::Path::new(path).is_absolute() {
            Some(path.to_owned())
        } else {
            root.map(|root| format!("{}/{path}", root.trim_end_matches('/')))
        };
        !path.split('/').any(|part| part == "..")
            && absolute.is_some_and(|absolute| scope.holds(&absolute))
    });
    report.total = report.changes.len();
    report
}

/// Whether a call of `builtin` to `tool` is a secrecy sink.
#[must_use]
pub fn is_sink(builtin: &str, tool: &str) -> bool {
    ANY_TOOL.contains(&builtin) || !NOT_SINKS.contains(&tool)
}

/// The secrecy check at dispatch: a call to a sink is refused when the per-call flag says an
/// argument is labelled, or when any argument is, read from the values themselves (so a host
/// called without Ratio's guard still refuses).
///
/// # Errors
///
/// `Denied { by: secrecy }`.
pub fn check_secrecy(
    builtin: &str,
    tool: &str,
    args: &[(Arc<str>, Value)],
    flag: bool,
) -> Result<(), HostError> {
    let labelled = flag || args.iter().any(|(_, v)| !v.scan().is_empty());
    if labelled && is_sink(builtin, tool) {
        return Err(HostError::Denied {
            by: DeniedBy::Secrecy,
            message: format!("`{tool}` is a secrecy sink, and an argument is labelled secret"),
        });
    }
    Ok(())
}

/// Runs `run` under the call's class, deadline and token: see the module documentation.
///
/// # Errors
///
/// `Timeout` at the deadline or the drain bound; `Cancelled` with how the call ended.
pub(super) async fn run_gated(
    run: impl Future<Output = Dispatched>,
    gate: Arc<CallGate>,
    class: ToolClass,
    cancel: CancelToken,
    deadline: Option<Instant>,
    stopped: Arc<AtomicBool>,
    in_defer: bool,
) -> Result<Dispatched, HostError> {
    let bound = class.max_running.map(|max| Instant::now() + max);
    let timeout = |what: &str| HostError::Timeout {
        message: format!("the call passed its {what}"),
    };
    let mut run = std::pin::pin!(run);
    // The call is polled first, so one that starts at once is running before a token that has
    // already fired is looked at.
    // At the deadline or the bound, a call that has not started is withdrawn first: a pending
    // approval is taken back (`PermissionWithdrawn`), and a later answer never starts it.
    tokio::select! {
        biased;
        out = &mut run => return Ok(out),
        () = sleep_until(deadline) => {
            gate.withdraw();
            return Err(timeout("deadline"));
        }
        () = sleep_until(bound) => {
            gate.withdraw();
            return Err(timeout("bound"));
        }
        () = cancel.cancelled(), if !in_defer => {}
    }
    if gate.withdraw() {
        return Err(HostError::Cancelled(CancelOutcome::Withdrawn));
    }
    if stopped.load(Ordering::SeqCst) || class.class == CancelClass::Drain {
        // Runs to its end, its deadline or its bound; its result is discarded.
        tokio::select! {
            biased;
            _ = &mut run => Err(HostError::Cancelled(CancelOutcome::Drained)),
            () = sleep_until(deadline) => Err(timeout("deadline")),
            () = sleep_until(bound) => Err(timeout("bound")),
        }
    } else {
        Err(HostError::Cancelled(if class.remote {
            CancelOutcome::Abandoned
        } else {
            CancelOutcome::Aborted
        }))
    }
}

/// What a tool call turned into once its checks passed.
pub(super) enum Begun {
    /// `turn.changes` in a frame without folders, which the host answers itself. In a frame with
    /// folders it is a `Dispatch`, whose scope [`super::RatioHost::dispatch_call`] confines it to.
    Changes,
    /// A call for the dispatcher.
    Dispatch(DispatchCall),
    /// A read the host answers from what it knows (`tools.tool_search`).
    Answered(::ratio::host::ToolOutcome),
    /// A model's calls on a conversation (`tools.dispatch`, `tools.dispatch_all`).
    Model(ModelCalls),
}

/// The calls a `tools.dispatch` or `tools.dispatch_all` was given, checked, in the calls' order,
/// with the conversation their results join.
pub(super) struct ModelCalls {
    /// The frame that writes to the conversation.
    owner: String,
    conv: i64,
    /// `dispatch_all`: answered with every result; `dispatch`: with the one.
    all: bool,
    steps: Vec<Step>,
}

/// One model call of a dispatch, after the host's own checks.
enum Step {
    /// A Ratio tool's call, which the interpreter ran: its result, kept as it is.
    Answered(ToolResult),
    /// Refused here, before the agent saw it: its result.
    Refused(ToolResult),
    /// `turn.changes`, which the host answers itself for the frame's folders.
    Changes(ToolCall, Arc<Scope>),
    /// For the agent, through the native loop's path.
    Run(ToolCall, DispatchCall),
}

/// Why the tool `name` is not run where it would read a private memory: its text would reach
/// the conversation, and the session's record, without its label.
fn private_refusal(name: &str) -> String {
    format!(
        "`{name}` would read a memory the user keeps private; only `memory.read`, `memory.search` \
         and `memory.recall` do, as labelled values"
    )
}

/// A typed result's text, unlabelled.
fn plain(text: String) -> ::ratio::host::Labelled<String> {
    ::ratio::host::Labelled::plain(text)
}

/// How a call the agent ran ended, as the program's `ToolResult`.
fn result_of(call: &ToolCall, done: Dispatched) -> ToolResult {
    let text = plain(done.text);
    match done.outcome {
        CallOutcome::Ok => ToolResult::ok(call, text),
        CallOutcome::Failed => ToolResult::failed(call, text),
        CallOutcome::Denied(by) => ToolResult::denied(call, by, text),
        // The hook is named by the event it ran on; its message is the text.
        CallOutcome::Blocked(_) => ToolResult::blocked(call, "tool.before", text),
    }
}

impl super::RatioHost {
    /// Why the tool `name` does not read a memory for this harness.
    fn memory_refusal(&self, name: &str) -> String {
        if self.secrecy.is_some() {
            private_refusal(name)
        } else {
            format!("`{name}` was not run: {}", crate::hosted::KEPT_FROM_HARNESS)
        }
    }

    /// Whether the harness can call a model that is not on this computer. Its program is free to
    /// rewrite and send what it reads, so it then gets no memory the user keeps here.
    pub(super) fn reaches_hosted(&self) -> bool {
        self.models.iter().any(|entry| !entry.model.local)
    }

    /// A tool's result as the program, or a conversation it can read, is given it.
    fn for_program(&self, text: String) -> String {
        if self.reaches_hosted() {
            crate::hosted::for_open_harness(text)
        } else {
            text
        }
    }

    /// Whether a frame of `scope` has fewer tools than the agent that makes its calls: than this
    /// host's session, or because that session has fewer itself.
    fn narrows_tools(&self, scope: &Scope) -> bool {
        self.tools_narrowed || scope.tools != self.scope.tools
    }

    /// The checks a call passes before it is dispatched, in order: the frame's record, the
    /// frame's tool set (its `CallScope`), the secrecy of its arguments, the calls only the host
    /// can confine ([`unconfined`]); then what runs it.
    pub(super) fn begin_call(
        &self,
        frame: &::ratio::frame::FrameCtx,
        call: &::ratio::host::ToolInvocation,
    ) -> Result<Begun, HostError> {
        // The frame's scope from Imperium's own record, never from the context passed in: a
        // frame forged wider than what was opened gets what was opened.
        let scope = self
            .frames
            .scope_of(&frame.path)
            .ok_or_else(|| HostError::Denied {
                by: DeniedBy::Attenuation,
                message: format!("no record of the frame `{}`", frame.path),
            })?;
        let builtin = &*call.builtin;
        if self.frames.contained(&frame.path) {
            return Err(crate::ratio::host_impl::contained_refusal("tool"));
        }
        if matches!(builtin, "tools.dispatch" | "tools.dispatch_all") {
            check_secrecy(builtin, &call.tool, &call.args, call.secret)?;
            return self
                .begin_model_calls(frame, call, &scope)
                .map(Begun::Model);
        }
        let tool = super::typed::tool_of(call);
        if super::typed::answers_itself(builtin) {
            return self.find_tools(frame, call).map(Begun::Answered);
        }
        let named = matches!(builtin, "tools.call_tool" | "tools.mcp_call");
        if let Err(outside) = check_tools(&scope, tool) {
            // A typed built-in of a tool the session itself lacks: there is no such tool here.
            let absent = !named && !self.scope.tools.allows(tool);
            return Err(if absent {
                super::typed::not_offered(tool)
            } else {
                outside
            });
        }
        check_secrecy(builtin, tool, &call.args, call.secret)?;
        if PSEUDO_TOOLS.contains(&tool) {
            return Err(HostError::NotFound {
                message: format!("no tool `{tool}`: it stands for a `session` built-in in rules"),
            });
        }
        let changes = tool == crate::turn_changes::TOOL;
        if changes && scope.paths == Paths::Any {
            return Ok(Begun::Changes);
        }
        let arguments = if named {
            self.arguments_json(call.arg("arguments"))?
        } else {
            self.typed_arguments(call)?.to_string()
        };
        if installs_unattended(&scope, tool, &arguments) {
            return Err(HostError::Denied {
                by: DeniedBy::Unattended,
                message: INSTALL_UNATTENDED.to_owned(),
            });
        }
        if self.reads_private_memory(tool, &arguments) {
            return Err(HostError::secrecy(self.memory_refusal(tool)));
        }
        let tools_narrowed = self.narrows_tools(&scope);
        if let Some(message) = unconfined(&scope, tools_narrowed, &self.classes, tool, &arguments) {
            return Err(HostError::Denied {
                by: DeniedBy::Attenuation,
                message,
            });
        }
        if self.dispatcher.is_none() && !changes {
            return Err(super::no_tools(tool));
        }
        let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let width = scope.width;
        Ok(Begun::Dispatch(DispatchCall {
            images: None,
            id: format!("ratio-{n}"),
            name: tool.to_owned(),
            arguments,
            scope,
            ledger: super::FrameLedger {
                ledgers: frame.ledgers.clone(),
                node: frame.node,
                width,
            },
            gate: Arc::new(CallGate::in_frame(tools_narrowed)),
            desk: Arc::clone(&self.desk),
            tools_narrowed,
            turn_appended: *super::lock(&self.turn_appended),
            offered: Vec::new(),
            host: None,
            agents: false,
        }))
    }

    /// A call of `name` the host makes itself for a built-in, from `frame`: decided and run by the
    /// agent like the program's own (`host` unset), or decided by it and run by the host.
    pub(super) fn own_call(
        &self,
        frame: &::ratio::frame::FrameCtx,
        name: &str,
        arguments: String,
        host: Option<HostTool>,
    ) -> Result<DispatchCall, HostError> {
        let scope = self
            .frames
            .scope_of(&frame.path)
            .ok_or_else(|| HostError::Denied {
                by: DeniedBy::Attenuation,
                message: format!("no record of the frame `{}`", frame.path),
            })?;
        // `declassify` and `session.ask` need no tool of the frame's, only somebody to ask.
        let free = [HostToolKind::Declassify, HostToolKind::Questions];
        if !host.as_ref().is_some_and(|tool| free.contains(&tool.kind)) {
            check_tools(&scope, name)?;
        }
        let n = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let width = scope.width;
        Ok(DispatchCall {
            images: None,
            id: format!("ratio-{n}"),
            name: name.to_owned(),
            arguments,
            tools_narrowed: self.narrows_tools(&scope),
            scope,
            ledger: super::FrameLedger {
                ledgers: frame.ledgers.clone(),
                node: frame.node,
                width,
            },
            gate: Arc::new(CallGate::default()),
            desk: Arc::clone(&self.desk),
            turn_appended: *super::lock(&self.turn_appended),
            offered: Vec::new(),
            host,
            agents: false,
        })
    }

    /// Runs one of the agent's own tools for a typed built-in, with `arguments` as the tool takes
    /// them, and answers with its text.
    pub(super) fn agent_tool(
        self: &Arc<Self>,
        frame: &::ratio::frame::FrameCtx,
        cx: &::ratio::host::EffectCtx,
        name: &str,
        arguments: &serde_json::Value,
    ) -> ::ratio::host::HostFuture<Result<String, HostError>> {
        let call = match self.own_call(frame, name, arguments.to_string(), None) {
            Ok(call) => call,
            Err(e) => return super::ready(Err(e)),
        };
        let run = self.dispatch_call(call, cx.clone(), false);
        self.spawn(async move {
            let done = run.await?;
            Ok(done
                .value
                .field("text")
                .and_then(|t| t.as_text().map(str::to_owned))
                .unwrap_or_default())
        })
    }

    /// Runs `run` once the agent has decided the built-in under the tool or pseudo-tool `name`:
    /// what it returns, or its error; a refusal is the agent's. `run` also says what the user is
    /// shown for the call.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn host_tool<T: Send + 'static>(
        self: &Arc<Self>,
        frame: &::ratio::frame::FrameCtx,
        cx: &::ratio::host::EffectCtx,
        name: &str,
        arguments: &serde_json::Value,
        kind: HostToolKind,
        summary: String,
        run: impl Fn() -> Result<(T, String), HostError> + Send + Sync + 'static,
    ) -> ::ratio::host::HostFuture<Result<T, HostError>> {
        let made: Arc<Mutex<Option<Result<T, HostError>>>> = Arc::default();
        let slot = Arc::clone(&made);
        let tool = HostTool {
            kind,
            summary,
            prompts: matches!(kind, HostToolKind::Approval | HostToolKind::Declassify)
                .then(|| self.approvals.prompts()),
            questions: None,
            run: Arc::new(move || match run() {
                Ok((value, shown)) => {
                    *super::lock(&slot) = Some(Ok(value));
                    Ok(shown)
                }
                Err(e) => {
                    let why = super::ops::message_of(&e);
                    *super::lock(&slot) = Some(Err(e));
                    Err(why)
                }
            }),
        };
        let run = self.run_decided(frame, cx, name, arguments, tool);
        let name = name.to_owned();
        Box::pin(async move {
            let done = run.await?;
            let answer = super::lock(&made).take();
            match (answer, done.outcome == CallOutcome::Ok) {
                (Some(Ok(value)), true) => Ok(value),
                (Some(Err(e)), _) => Err(e),
                _ => Err(not_run(done, &name)),
            }
        })
    }

    /// `session.ask`: the user's answers to `asked`, one per question in order, blank where they
    /// gave none.
    pub(super) fn host_questions(
        self: &Arc<Self>,
        frame: &::ratio::frame::FrameCtx,
        cx: &::ratio::host::EffectCtx,
        asked: Vec<imperium_protocol::session::Question>,
    ) -> ::ratio::host::HostFuture<Result<Vec<String>, HostError>> {
        let arguments = serde_json::json!({ "questions": asked });
        let questions = Arc::new(Questions {
            asked,
            answers: Mutex::default(),
        });
        let tool = HostTool {
            kind: HostToolKind::Questions,
            summary: "ask the user".to_owned(),
            prompts: None,
            questions: Some(Arc::clone(&questions)),
            run: Arc::new(|| Err("the questions were not asked".to_owned())),
        };
        let run = self.run_decided(frame, cx, "ask_user", &arguments, tool);
        Box::pin(async move {
            let done = run.await?;
            if done.outcome == CallOutcome::Ok {
                Ok(std::mem::take(&mut *super::lock(&questions.answers)))
            } else {
                Err(not_run(done, "ask_user"))
            }
        })
    }

    /// Hands a host tool to the agent, under its class, deadline and token.
    fn run_decided(
        self: &Arc<Self>,
        frame: &::ratio::frame::FrameCtx,
        cx: &::ratio::host::EffectCtx,
        name: &str,
        arguments: &serde_json::Value,
        tool: HostTool,
    ) -> ::ratio::host::HostFuture<Result<Dispatched, HostError>> {
        let Some(dispatcher) = self.dispatcher.clone().filter(|d| d.decides()) else {
            return super::ready(Err(super::no_tools(name)));
        };
        // What waits for the user, or only reads, is taken back at once; what writes runs to its
        // end once it started.
        let class = match tool.kind {
            HostToolKind::Read
            | HostToolKind::Approval
            | HostToolKind::Declassify
            | HostToolKind::Questions => ToolClass::abort(false),
            HostToolKind::Checkpoint | HostToolKind::Branch | HostToolKind::Rewind => {
                ToolClass::UNLISTED
            }
        };
        let call = match self.own_call(frame, name, arguments.to_string(), Some(tool)) {
            Ok(call) => call,
            Err(e) => return super::ready(Err(e)),
        };
        let gate = Arc::clone(&call.gate);
        let (cancel, deadline) = (cx.cancel.clone(), cx.deadline);
        let stopped = Arc::clone(&self.stopped);
        let run = dispatcher.dispatch(call);
        self.spawn(run_gated(
            run, gate, class, cancel, deadline, stopped, false,
        ))
    }

    /// A `Json` argument as JSON text (`{}` when the program gave none).
    fn arguments_json(&self, value: Option<&Value>) -> Result<String, HostError> {
        let Some(value) = value.filter(|v| !v.is_none()) else {
            return Ok("{}".to_owned());
        };
        let prepared = super::lock(&self.prepared).clone();
        match prepared {
            Some(prepared) => Ok(::ratio::interp::to_json_text(&prepared, value)),
            None => Err(HostError::Invalid {
                message: "the call's arguments cannot be read: no program is loaded".to_owned(),
            }),
        }
    }

    /// The checks of a model's calls on a conversation: each must be pending on it (once), and
    /// then each is checked on its own. A tool outside the frame's set is refused here as
    /// `Denied { attenuation }`, and a call with labelled arguments as `Denied { secrecy }`;
    /// only in a frame whose tool set is the session's own does a tool outside it go to the
    /// agent, which refuses it as the native loop refuses a model's call to it (a tool the
    /// profile removed, an unknown name), so the twins are decided alike. A call the interpreter
    /// routed to a Ratio tool comes with its result, and only that joins the conversation.
    fn begin_model_calls(
        &self,
        frame: &::ratio::frame::FrameCtx,
        call: &::ratio::host::ToolInvocation,
        scope: &Arc<Scope>,
    ) -> Result<ModelCalls, HostError> {
        let builtin = &*call.builtin;
        let conv = call
            .arg("conv")
            .and_then(Value::as_int)
            .ok_or_else(|| HostError::Invalid {
                message: format!("`{builtin}`: `conv` is missing"),
            })?;
        let calls = call.tool_calls()?;
        if calls.is_empty() {
            return Err(HostError::Invalid {
                message: format!("`{builtin}`: no tool call was given"),
            });
        }
        let mut answered = tool_decls::answers(&calls, call.answered()?)?;
        let pending = self.convs.pending_calls(conv)?;
        let mut seen = std::collections::BTreeSet::new();
        for c in &calls {
            if !seen.insert(c.id.clone()) {
                return Err(HostError::Invalid {
                    message: format!("`{builtin}`: the call `{}` is given twice", c.id),
                });
            }
            if !pending.iter().any(|p| *p.id == *c.id && *p.name == *c.name) {
                return Err(HostError::Invalid {
                    message: format!(
                        "`{builtin}`: the call `{}` to `{}` is not pending on conversation {conv}",
                        c.id, c.name
                    ),
                });
            }
        }
        if self.dispatcher.is_none()
            && let Some(c) = calls.iter().find(|c| !answered.contains_key(&c.id))
        {
            return Err(super::no_tools(&c.name));
        }
        let offered: Vec<String> = self
            .offered_specs(frame, None)
            .into_iter()
            .map(|t| t.name)
            .collect();
        let steps = calls
            .into_iter()
            .map(|c| {
                if let Some(result) = answered.remove(&c.id) {
                    return Step::Answered(result);
                }
                let name = c.name.to_string();
                // Only a frame with the session's own tool set hands an outside tool to the
                // agent: a narrower frame never lets one through, whatever the agent would do.
                let narrowed = self.scope.tools.allows(&name) || self.narrows_tools(scope);
                if !scope.tools.allows(&name) && narrowed {
                    let mut text = format!(
                        "error: {name} is not among this harness frame's tools; it was not run."
                    );
                    if self.unknown_to_session(&name) && !offered.is_empty() {
                        text.push('\n');
                        text.push_str(&crate::agent::call_repair::name_hint(&name, &offered));
                    }
                    return Step::Refused(ToolResult::denied(
                        &c,
                        DeniedBy::Attenuation,
                        plain(text),
                    ));
                }
                if call.secret || !c.arguments.labels.is_empty() {
                    let text = format!(
                        "error: {name} was refused: an argument is labelled secret and {name} \
                         could send it out of this machine; it was not run."
                    );
                    if is_sink(builtin, &name) {
                        return Step::Refused(ToolResult::denied(
                            &c,
                            DeniedBy::Secrecy,
                            plain(text),
                        ));
                    }
                }
                if name == crate::turn_changes::TOOL
                    && scope.tools.allows(&name)
                    && !crate::agent::call_repair::unreadable(&c.arguments.value)
                {
                    return Step::Changes(c, Arc::clone(scope));
                }
                if PSEUDO_TOOLS.contains(&name.as_str()) {
                    return Step::Refused(ToolResult::denied(
                        &c,
                        DeniedBy::Attenuation,
                        plain(format!("error: there is no tool {name}; it was not run.")),
                    ));
                }
                if self.reads_private_memory(&name, &c.arguments.value) {
                    return Step::Refused(ToolResult::denied(
                        &c,
                        DeniedBy::Secrecy,
                        plain(format!(
                            "error: {}; it was not run.",
                            self.memory_refusal(&name)
                        )),
                    ));
                }
                if installs_unattended(scope, &name, &c.arguments.value) {
                    return Step::Refused(ToolResult::denied(
                        &c,
                        DeniedBy::Unattended,
                        plain(format!("error: {INSTALL_UNATTENDED}.")),
                    ));
                }
                let tools_narrowed = self.narrows_tools(scope);
                if let Some(why) = unconfined(
                    scope,
                    tools_narrowed,
                    &self.classes,
                    &name,
                    &c.arguments.value,
                ) {
                    return Step::Refused(ToolResult::denied(
                        &c,
                        DeniedBy::Attenuation,
                        plain(format!("error: {why}; it was not run.")),
                    ));
                }
                let dispatch = DispatchCall {
                    images: None,
                    id: c.id.to_string(),
                    name,
                    arguments: c.arguments.value.clone(),
                    scope: Arc::clone(scope),
                    ledger: super::FrameLedger {
                        ledgers: frame.ledgers.clone(),
                        node: frame.node,
                        width: scope.width,
                    },
                    gate: Arc::new(CallGate::in_frame(tools_narrowed)),
                    desk: Arc::clone(&self.desk),
                    tools_narrowed,
                    turn_appended: *super::lock(&self.turn_appended),
                    offered: offered.clone(),
                    host: None,
                    agents: false,
                };
                Step::Run(c, dispatch)
            })
            .collect();
        Ok(ModelCalls {
            owner: self.owner_of(frame, conv),
            conv,
            all: builtin == "tools.dispatch_all",
            steps,
        })
    }

    /// Whether the session has no tool `name` at all, as far as its model was told: with tool
    /// loading on, the tools behind `call_tool` are not listed, so none is called unknown.
    fn unknown_to_session(&self, name: &str) -> bool {
        !self
            .tool_specs
            .iter()
            .any(|t| t.name == name || t.name == "call_tool")
    }

    /// Runs a model's checked calls in order, each through the dispatcher under its own class,
    /// the effect's deadline and token, and appends each result to the conversation as it
    /// ends, paired with its call. The answer is the typed results Ratio pairs with the calls
    /// by id. A cancellation or a deadline ends the dispatch with that error; the results
    /// already appended stay.
    pub(super) fn dispatch_model_calls(
        self: &Arc<Self>,
        calls: ModelCalls,
        cx: ::ratio::host::EffectCtx,
        in_defer: bool,
    ) -> ::ratio::host::HostFuture<Result<::ratio::host::ToolOutcome, HostError>> {
        let host = Arc::clone(self);
        self.spawn(async move {
            let ModelCalls {
                owner,
                conv,
                all,
                steps,
            } = calls;
            let mut results = Vec::with_capacity(steps.len());
            for step in steps {
                let result = match step {
                    Step::Refused(result) => {
                        if let Some(points) = &host.safe_points {
                            // Another made-up name each time is the same mistake.
                            let unknown = host.unknown_to_session(&result.name);
                            let tool: &str = if unknown {
                                "unknown tool"
                            } else {
                                &result.name
                            };
                            points.refused(tool);
                        }
                        result
                    }
                    Step::Answered(result) => result,
                    Step::Changes(call, scope) => match host.changes_within(&scope).await {
                        Ok(outcome) => ToolResult::ok(
                            &call,
                            plain(
                                outcome
                                    .value
                                    .field("text")
                                    .and_then(|t| t.as_text().map(str::to_owned))
                                    .unwrap_or_default(),
                            ),
                        ),
                        Err(HostError::NotFound { message } | HostError::Invalid { message }) => {
                            ToolResult::failed(&call, plain(format!("error: {message}")))
                        }
                        Err(e) => ToolResult::failed(&call, plain(format!("error: {e:?}"))),
                    },
                    Step::Run(call, dispatch) => {
                        let Some(dispatcher) = host.dispatcher.clone() else {
                            return Err(super::no_tools(&dispatch.name));
                        };
                        let class = host.class_of(&dispatch);
                        let gate = Arc::clone(&dispatch.gate);
                        let done = run_gated(
                            dispatcher.dispatch(dispatch),
                            gate,
                            class,
                            cx.cancel.clone(),
                            cx.deadline,
                            Arc::clone(&host.stopped),
                            in_defer,
                        )
                        .await?;
                        let done = Dispatched {
                            text: host.for_program(done.text),
                            ..done
                        };
                        if *call.name == *crate::harness::UPDATE_STATE_TOOL {
                            host.note_state(&done.text);
                        }
                        result_of(&call, done)
                    }
                };
                host.convs.answer_call(
                    &owner,
                    conv,
                    &result.call_id,
                    result.text.value.clone(),
                    result.text.labels,
                )?;
                results.push(result);
            }
            Ok(if all {
                ::ratio::host::ToolOutcome::results(&results)
            } else {
                ::ratio::host::ToolOutcome::result(&results[0])
            })
        })
    }

    /// `turn.changes` for a frame: the turn's change list, and in a frame with folders only the
    /// files in them.
    fn changes_within(
        &self,
        scope: &Scope,
    ) -> ::ratio::host::HostFuture<Result<::ratio::host::ToolOutcome, HostError>> {
        let scope = call_scope(scope);
        let source = match &self.changes {
            Some(source) if scope.folders.is_some() => Arc::clone(source),
            _ => return self.turn_changes(),
        };
        // The report's relative paths are relative to the working folder, the session's first.
        let root = self.info.folders.first().map(|folder| {
            imperium_tools::plain_path(std::path::Path::new(folder)).replace('\\', "/")
        });
        self.spawn(async move {
            let tool = crate::turn_changes::TOOL;
            let report = source
                .changes()
                .await
                .map_err(|message| HostError::Invalid {
                    message: format!("`{tool}`: {message}"),
                })?;
            let done = Dispatched {
                text: within_folders(report, root.as_deref(), &scope).to_json(),
                outcome: CallOutcome::Ok,
            };
            outcome_of(done, tool, tool)
        })
    }

    /// Runs a checked call through the dispatcher under its class, deadline and token, and
    /// turns how it ended into the built-in's result or error. The dispatcher is called before
    /// anything is spawned, so a request it queues (an approval) is pending before the call's
    /// future is first polled.
    pub(super) fn dispatch_call(
        self: &Arc<Self>,
        call: DispatchCall,
        cx: ::ratio::host::EffectCtx,
        in_defer: bool,
    ) -> ::ratio::host::HostFuture<Result<::ratio::host::ToolOutcome, HostError>> {
        // A frame with folders asked for the change list: the host's to answer, not the agent's.
        if call.name == crate::turn_changes::TOOL {
            return self.changes_within(&call.scope);
        }
        let (id, name) = (call.id.clone(), call.name.clone());
        let run = self.run_dispatch(call, cx, in_defer);
        Box::pin(async move { outcome_of(run.await?, &id, &name) })
    }

    /// [`Self::dispatch_call`], with how the call ended as the agent told it.
    pub(super) fn run_dispatch(
        self: &Arc<Self>,
        call: DispatchCall,
        cx: ::ratio::host::EffectCtx,
        in_defer: bool,
    ) -> ::ratio::host::HostFuture<Result<Dispatched, HostError>> {
        let Some(dispatcher) = self.dispatcher.clone() else {
            return super::ready(Err(super::no_tools(&call.name)));
        };
        let class = self.class_of(&call);
        let gate = Arc::clone(&call.gate);
        let run = dispatcher.dispatch(call);
        let stopped = Arc::clone(&self.stopped);
        let host = Arc::clone(self);
        self.spawn(async move {
            let done = run_gated(
                run,
                gate,
                class,
                cx.cancel.clone(),
                cx.deadline,
                stopped,
                in_defer,
            )
            .await?;
            Ok(Dispatched {
                text: host.for_program(done.text),
                ..done
            })
        })
    }

    /// The class a call is cancelled by. Where a hook may rewrite a call, its command line is not
    /// known here, and a command is `drain`.
    fn class_of(&self, call: &DispatchCall) -> ToolClass {
        let cwd = self.info.folders.first().filter(|_| !self.hooked);
        self.classes
            .class_of_call(&call.name, &call.arguments, cwd.map(std::path::Path::new))
    }
}

/// Why a host tool that the agent did not run gives no value.
fn not_run(done: Dispatched, name: &str) -> HostError {
    match outcome_of(done, "", name) {
        Err(e) => e,
        // An agent that says it ran what it did not: nothing is made up for it.
        Ok(_) => HostError::Invalid {
            message: format!("`{name}` did not run"),
        },
    }
}

/// The built-in's result, or its error, for how a dispatched call ended.
pub(super) fn outcome_of(
    done: Dispatched,
    id: &str,
    name: &str,
) -> Result<::ratio::host::ToolOutcome, HostError> {
    match done.outcome {
        CallOutcome::Ok => {
            let value = Value::record(vec![
                ("call_id", Value::text(id)),
                ("name", Value::text(name)),
                ("text", Value::text(&done.text)),
            ])
            .map_err(|fault| HostError::Invalid {
                message: format!("`{name}`: the result is too large to return ({fault:?})"),
            })?;
            Ok(::ratio::host::ToolOutcome { value })
        }
        CallOutcome::Failed => Err(HostError::ToolFailed {
            message: ::ratio::host::Labelled::plain(done.text),
            data: Value::none(),
        }),
        CallOutcome::Denied(by) => Err(HostError::Denied {
            by,
            message: done.text,
        }),
        CallOutcome::Blocked(_) => Err(HostError::Denied {
            by: DeniedBy::Hook,
            message: done.text,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_table_matches_ratios_chapter() {
        let table = ClassTable::default();
        assert_eq!(table.class("read_file"), ToolClass::abort(false));
        assert_eq!(table.class("web_fetch"), ToolClass::abort(true));
        assert_eq!(table.class("write_file"), ToolClass::UNLISTED);
        assert_eq!(table.class("run_command"), ToolClass::UNLISTED);
        // A server's own read-only claim never makes a tool abort; only the configuration does.
        assert_eq!(table.class("mcp__s__lookup"), ToolClass::UNLISTED);
        let table = table
            .read_only_mcp("mcp__s__lookup")
            .mcp_timeout("mcp__s__slow", 30)
            .with(
                "mcp__s__huge",
                ToolClass::drain(Duration::from_secs(1 << 20)),
            );
        assert_eq!(table.class("mcp__s__lookup"), ToolClass::abort(true));
        assert_eq!(
            table.class("mcp__s__slow").max_running,
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            table.class("mcp__s__huge").max_running,
            Some(::ratio::host::MAX_DRAIN)
        );
        assert_eq!(
            table.class("browser_navigate").max_running,
            Some(BROWSER_BOUND)
        );
        for name in table.names() {
            assert!(table.class(&name).is_bounded(), "{name}");
        }
    }

    #[test]
    fn a_command_is_an_abort_only_when_it_is_one_plain_read() {
        let dir = tempfile::tempdir().unwrap();
        let table = ClassTable::default();
        let class = |command: &str, background: bool| {
            let arguments = serde_json::json!({ "command": command, "background": background });
            table.class_of_call("run_command", &arguments.to_string(), Some(dir.path()))
        };
        assert_eq!(class("git status", false), ToolClass::abort(false));
        assert_eq!(class("git status", true), ToolClass::UNLISTED);
        for line in [
            "git status && git log",
            "git status | sort",
            "git status > out.txt",
            "git status 2>&1",
            "git status; cargo test",
            "cargo test",
        ] {
            assert_eq!(class(line, false), ToolClass::UNLISTED, "{line}");
        }
        let arguments = r#"{"command": "git status"}"#;
        assert_eq!(
            table.class_of_call("run_command", arguments, None),
            ToolClass::UNLISTED
        );
        assert_eq!(
            table.class_of_call("write_file", arguments, Some(dir.path())),
            ToolClass::UNLISTED
        );
    }

    #[test]
    fn an_unattended_frame_installs_nothing_under_any_name() {
        let mut scope = Scope::session();
        let wrapped = r#"{"name": "install_extension", "arguments": {}}"#;
        scope.attended = true;
        assert!(!installs_unattended(&scope, "install_extension", "{}"));
        scope.attended = false;
        assert!(installs_unattended(&scope, "install_extension", "{}"));
        assert!(installs_unattended(&scope, "call_tool", wrapped));
        assert!(!installs_unattended(&scope, "read_file", "{}"));
    }

    #[test]
    fn withdrawing_and_starting_are_one_decision() {
        let gate = CallGate::default();
        let taken = Arc::new(AtomicBool::new(false));
        let t = Arc::clone(&taken);
        assert!(gate.on_withdraw(move || t.store(true, Ordering::SeqCst)));
        assert!(gate.withdraw());
        assert!(
            taken.load(Ordering::SeqCst),
            "the pending request is taken back"
        );
        assert!(!gate.start(), "a withdrawn call never starts");
        // Registered after the withdrawal: taken back at once.
        let late = Arc::new(AtomicBool::new(false));
        let l = Arc::clone(&late);
        assert!(!gate.on_withdraw(move || l.store(true, Ordering::SeqCst)));
        assert!(late.load(Ordering::SeqCst));

        let gate = CallGate::default();
        assert!(gate.start());
        assert!(!gate.withdraw(), "a started call is not withdrawn");
        assert!(gate.started());
    }

    #[test]
    fn a_sink_refuses_a_labelled_argument_with_or_without_the_flag() {
        let secret = Value::text("k").with_labels(::ratio::Labels::source(0));
        let args = vec![(Arc::from("command"), secret)];
        assert!(matches!(
            check_secrecy("tools.run_command", "run_command", &args, false),
            Err(HostError::Denied {
                by: DeniedBy::Secrecy,
                ..
            })
        ));
        assert!(check_secrecy("tools.read_file", "read_file", &args, true).is_ok());
        assert!(check_secrecy("tools.call_tool", "read_file", &[], true).is_err());
        assert!(check_secrecy("tools.write_file", "write_file", &[], false).is_ok());
    }

    fn in_folder(folder: &str) -> Scope {
        let mut scope = Scope::session();
        scope.paths = Paths::Within(
            [::ratio::frame::Folder::parse(folder).expect("a folder")]
                .into_iter()
                .collect(),
        );
        scope
    }

    #[test]
    fn a_tool_narrowed_frame_runs_only_the_mcp_tools_marked_read_only() {
        let table = ClassTable::default()
            .read_only_mcp("mcp__s__lookup")
            .mcp_timeout("mcp__s__slow", 30);
        let scope = Scope::session();
        let why = |narrowed, tool| unconfined(&scope, narrowed, &table, tool, "{}");
        assert!(why(true, "mcp__s__send").is_some());
        assert!(why(true, "mcp__s__slow").is_some(), "a timeout is no mark");
        assert!(why(true, "mcp__s__lookup").is_none());
        assert!(why(true, "read_file").is_none());
        assert!(why(false, "mcp__s__send").is_none());
    }

    #[test]
    fn a_frame_with_folders_loads_a_skill_but_no_file_of_it() {
        let table = ClassTable::default();
        let (confined, open) = (in_folder("/work"), Scope::session());
        let refused =
            |scope, arguments| unconfined(scope, false, &table, "load_skill", arguments).is_some();
        for arguments in [
            r#"{"name": "s"}"#,
            r#"{"name": "s", "file": ""}"#,
            r#"{"name": "s", "file": null}"#,
        ] {
            assert!(!refused(&confined, arguments), "{arguments}");
        }
        for arguments in [
            r#"{"name": "s", "file": "a.md"}"#,
            r#"{"name": "s", "file": ["a.md"]}"#,
            r#"{"name": "s", "other": "a.md"}"#,
            "```json\n{\"name\": \"s\", \"file\": \"a.md\"}\n```",
            "",
        ] {
            assert!(refused(&confined, arguments), "{arguments}");
            assert!(!refused(&open, arguments), "{arguments}");
        }
    }

    #[test]
    fn a_change_list_keeps_only_the_files_in_the_frames_folders() {
        let change = |path: &str| crate::turn_changes::Change {
            path: path.to_owned(),
            status: "modified",
            before: None,
            after: None,
            large: false,
            source: crate::turn_changes::Source::Command,
            possible: Vec::new(),
        };
        let report = || ChangeReport {
            changes: ["src/a.rs", "srcs/b.rs", "c.txt", "src/../c.txt"]
                .map(change)
                .to_vec(),
            total: 9,
            truncated: true,
            unwatched_folders: 0,
        };
        let scope = call_scope(&in_folder("/work/src"));
        let kept = within_folders(report(), Some("/work"), &scope);
        let paths: Vec<&str> = kept.changes.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["src/a.rs"]);
        assert_eq!(kept.total, 1, "what was left out is not counted");
        assert!(kept.truncated);
        // Without a working folder a relative path cannot be placed.
        assert!(within_folders(report(), None, &scope).changes.is_empty());
    }

    #[test]
    fn a_frame_holds_less_than_the_session_when_anything_narrows_it() {
        let full = PermissionMode::Full;
        let mut session = Scope::session();
        session.mode = Mode::Full;
        assert!(!holds_less(&session, false, full));
        assert!(holds_less(&session, true, full), "fewer tools");
        assert!(holds_less(&session, false, PermissionMode::Plan), "a mode");
        let mut folders = in_folder("/work");
        folders.mode = Mode::Full;
        assert!(holds_less(&folders, false, full), "folders");
        let mut deny = session.clone();
        deny.rules.deny.insert(Arc::from("write_file"));
        assert!(holds_less(&deny, false, full), "a deny rule");
        let mut ask = session;
        ask.rules.ask.insert(Arc::from("write_file"));
        assert!(holds_less(&ask, false, full), "an ask rule");
    }

    #[test]
    fn a_frames_scope_maps_onto_the_policys_call_scope() {
        let mut scope = Scope::session();
        scope.mode = Mode::Plan;
        scope.rules.deny.insert(Arc::from("run_command(rm *)"));
        scope.rules.ask.insert(Arc::from("write_file"));
        scope.rules.allow.insert(Arc::from("web_fetch"));
        scope.paths = Paths::Within(
            [::ratio::frame::Folder::parse("/work").expect("a folder")]
                .into_iter()
                .collect(),
        );
        let c = call_scope(&scope);
        assert_eq!(c.mode, PermissionMode::Plan);
        assert_eq!(
            c.rules.len(),
            2,
            "allow rules widen nothing and are left out"
        );
        assert_eq!(c.folders, Some(vec!["/work".to_owned()]));
    }
}
