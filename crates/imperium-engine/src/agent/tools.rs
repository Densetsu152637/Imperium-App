use super::*;
use crate::scope_eject::hidden;
use crate::session::Reply;

/// How a request for approval ended without the call being allowed, or that it was allowed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Approval {
    /// The user answered this request with a yes, so they read what it showed.
    Allowed,
    /// The call may run, but the user did not read this request: the tool was pre-approved or
    /// allowed for the session, or the program that started the session answered.
    AllowedUnread,
    /// A person declined, with the comment they left for the agent, if any.
    Declined(Option<String>),
    /// No person answered: a program's time for approvals ran out, or the session stopped or lost
    /// its clients.
    TimedOut,
}

impl Approval {
    /// Whether the call may run.
    pub(super) fn allows(&self) -> bool {
        matches!(self, Approval::Allowed | Approval::AllowedUnread)
    }
}

use ::ratio::frame::Mode;
use ::ratio::host::DeniedBy;
use imperium_api::{LiveCheck, SiteAnswer, SiteCheck, SiteVerdict};
use imperium_policy::permissions::session_allowance;
use imperium_policy::scope::{ScopeRefusal, ScopeVerdict, decide_scope};
use imperium_protocol::session::{BrowserSiteAsk, BrowserSiteChoice, PermissionOption};

/// Longest comment on a denial the agent is given.
const DENIAL_COMMENT_CHARS: usize = 4_000;

/// The answers a request offers. One asked one time only (`one_time`) offers this call or no,
/// nothing else; any other also takes a comment on the no, and what applies of: the rules it could
/// save (`rules`), an allowance for the session (`session`) and the switch to auto mode (`switch`).
fn approval_options(
    one_time: bool,
    rules: bool,
    session: bool,
    switch: bool,
) -> Vec<PermissionOption> {
    let offered = |on: bool, option| (on && !one_time).then_some(option);
    [
        Some(PermissionOption::Allow),
        offered(rules, PermissionOption::AllowAlways),
        offered(session, PermissionOption::AllowForSession),
        offered(switch, PermissionOption::AllowAndSwitchMode),
        Some(PermissionOption::Deny),
        offered(true, PermissionOption::DenyWithComment),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The user's answer about a version of a harness ([`Agent::ask_about_version`]).
pub(super) enum VersionAnswer {
    /// This run.
    Once,
    /// Every run of this version within what was shown, for the session.
    Session,
    /// A person said no: what the model is told.
    No(String),
    /// Nobody answered: what the model is told.
    Unanswered(String),
}

/// What a permission request offers beside the question itself.
#[derive(Clone)]
struct Offer {
    options: Vec<PermissionOption>,
    rules: Vec<imperium_protocol::permissions::PermissionRule>,
    user_only: bool,
    /// The browser site the request is about.
    site: Option<BrowserSiteAsk>,
}

impl Agent {
    /// Who this agent is for the permission floor: the root agent, or a subagent, whose `git
    /// push` is refused (or asked about, with `permissions.subagent_push = "ask"`).
    pub(super) fn caller(&self) -> imperium_policy::permissions::Caller {
        self.workspace.permissions().caller(!self.can_delegate)
    }

    /// The tool providers in `group` this agent is offered, in the order they were given:
    /// subagents leave out the ones kept to the root agent.
    pub(super) fn providers(
        &self,
        group: ToolGroup,
    ) -> impl Iterator<Item = &Arc<dyn ToolProvider>> {
        self.shared.tools.iter().filter(move |provider| {
            provider.group() == group
                && (self.can_delegate || provider.for_subagents())
                && (!self.writer || provider.for_writers())
        })
    }

    /// The provider that runs the tool called `name`: outside servers' tools first, as they
    /// are offered first.
    pub(super) fn provider_for(&self, name: &str) -> Option<Arc<dyn ToolProvider>> {
        let plugins = &self.shared.extensions.plugins;
        if plugins.handles(name) {
            return Some(Arc::clone(plugins) as Arc<dyn ToolProvider>);
        }
        self.providers(ToolGroup::External)
            .chain(self.providers(ToolGroup::Builtin))
            .find(|provider| provider.handles(name))
            .cloned()
    }

    /// The tools offered to the model, and their definitions by breakdown category. Activated
    /// plugins' tools join from the call after their activation.
    /// Whether `request_update` is this agent's to call now: the root of a session a person
    /// reads, in a turn with requests to settle.
    fn may_settle_requests(&self) -> bool {
        self.id == ROOT_AGENT
            && self.fork.is_none()
            && !self.single_call
            && self.shared.holds_requests()
            && !self.profile_hides(REQUEST_UPDATE)
            && crate::requests::offered(&self.shared.request_book())
    }

    pub(super) fn offered_tools(&self) -> (Vec<ToolSpec>, Vec<(Category, String)>) {
        self.enforce_lock();
        let (mut specs, mut groups): (Vec<_>, Vec<_>) = {
            let (specs, groups) = self.tool_offered();
            specs
                .into_iter()
                .zip(groups)
                .filter(|(spec, _)| !self.profile_hides(&spec.name))
                .unzip()
        };
        // Offered whatever narrows the other tools (it only delivers the report), and ahead of
        // the outside tools, whose list may grow.
        if let Some(tool) = self.report_tool() {
            // With loading on, loaded tools follow the loaders: the report tool stays before
            // them, so loading one leaves the prefix as it was.
            let at = specs
                .iter()
                .position(|spec| spec.name == super::CALL_TOOL)
                .map(|index| index + 1)
                .or_else(|| {
                    groups
                        .iter()
                        .position(|group| *group != Category::ToolsBuiltin)
                })
                .unwrap_or(groups.len());
            specs.insert(at, tool);
            groups.insert(at, Category::ToolsBuiltin);
        }
        // Offered to the root of a held turn only while there is something to settle, and last,
        // so it leaves the prefix of every other turn as it was.
        if self.may_settle_requests() {
            specs.push(request_update_spec());
            groups.push(Category::ToolsBuiltin);
        }
        // The variant's edits change what the model reads, so the accounting counts the tools
        // as sent (the engine keeps its own names in `specs`).
        let texts = match self.shown_tools(&specs) {
            Some(shown) => tool_texts(&shown, &groups),
            None => tool_texts(&specs, &groups),
        };
        self.report_catalog(&specs);
        (specs, texts)
    }

    /// Every tool this agent may use, and where the outside tools (MCP servers', activated
    /// plugins') sit among them: the list it is offered with `harness.tool_loading` off. With
    /// loading on this is its universe, which calls are checked against; it is worked out
    /// again each time it is asked for.
    pub(super) fn tool_universe(&self) -> (Vec<ToolSpec>, Vec<Category>) {
        self.build_universe(!self.reactive())
    }

    /// [`Agent::tool_universe`]; `listed` says the universe is the list the model is offered
    /// (loading off), which must not gain or lose a tool within a session: the questions to
    /// knowledge agents are then listed whenever knowledge agents are on, not only once one
    /// exists. With loading on the offered list is the fixed one, and the universe has them
    /// when there is someone to ask.
    pub(super) fn build_universe(&self, listed: bool) -> (Vec<ToolSpec>, Vec<Category>) {
        let (specs, groups) = self.universe_before_edits(listed);
        // A variant's dropped tools leave the root's universe (and so its list and searches).
        let editing = self
            .shared
            .tool_edits
            .as_ref()
            .filter(|editing| self.id == ROOT_AGENT && !editing.drops().is_empty());
        // So do the tools the profile hides.
        specs
            .into_iter()
            .zip(groups)
            .filter(|(spec, _)| {
                !editing.is_some_and(|editing| editing.dropped(&spec.name))
                    && !self.profile_hides(&spec.name)
            })
            .unzip()
    }

    /// [`Agent::build_universe`] before a variant's drops.
    pub(super) fn universe_before_edits(&self, listed: bool) -> (Vec<ToolSpec>, Vec<Category>) {
        if self.single_call {
            return (Vec::new(), Vec::new());
        }
        // The agent's permission profile only hides tools here (and refuses them again when
        // they are called): it never adds one.
        let profile = self.shared.workspace.profile();
        let mut tools = specs_for(&self.workspace);
        if !self.shared.harness.diagnostics_tool {
            tools.retain(|tool| tool.name != "diagnostics");
        }
        if !profile.allows_shell() {
            tools.retain(|tool| !SHELL_TOOLS.contains(&tool.name.as_str()));
        }
        // Code mode: `run_script` follows `run_command` in the full list.
        if self.code_mode() {
            let at = tools
                .iter()
                .position(|tool| tool.name == "run_command")
                .map_or(tools.len(), |index| index + 1);
            tools.insert(at, run_script_spec());
        }
        // The outside tools (MCP servers', activated plugins') come last, MCP first, so a
        // server that connects or lists more tools and a plugin that is activated add to the
        // end of the list and leave the prefix before them as it was.
        // With task scopes on, their tools' names are the agent's own: no other tool of one of
        // those names is offered (a call runs the agent's tool), so no name is listed twice.
        let scoped = self.scopes.enabled();
        let own_name = |tool: &ToolSpec| {
            scoped && crate::scope_recall::SCOPE_TOOLS.contains(&tool.name.as_str())
        };
        let mut outside = Vec::new();
        for provider in self.providers(ToolGroup::External) {
            outside.extend(provider.specs().into_iter().filter(|tool| {
                !own_name(tool) && profile.allows_mcp(provider.server_of(&tool.name).as_deref())
            }));
        }
        let mcp_count = outside.len();
        let lazy = &self.shared.extensions.plugins;
        outside.extend(lazy.specs().into_iter().filter(|tool| {
            !own_name(tool)
                && lazy
                    .plugin_of(&tool.name)
                    .is_some_and(|plugin| profile.allows_plugin(&plugin))
        }));
        tools.push(update_plan_spec());
        if !self.shared.extensions.skills.is_empty() {
            tools.push(load_skill_spec());
        }
        // Offered for the whole session when the agent could activate a plugin at its start
        // (decided once), so it does not leave the list after the last activation: it then
        // answers "already active".
        if self.plugin_loader() && profile.allows_any_plugin() {
            tools.push(activate_plugin_spec());
        }
        if self.shared.context.is_some() {
            tools.push(context_load_spec());
        }
        if self.can_delegate && self.shared.launcher.is_some() {
            tools.push(start_session_spec());
        }
        if self.offers_workflow() {
            tools.push(run_workflow_spec());
        }
        if profile.allows_provider_tools() {
            for provider in self.providers(ToolGroup::Builtin) {
                tools.extend(provider.specs());
            }
        }
        if self.shared.memory.is_some() {
            tools.extend([memory_search_spec(), memory_read_spec()]);
            if self.can_delegate {
                tools.extend([
                    memory_remember_spec(),
                    memory_edit_spec(),
                    memory_forget_spec(),
                ]);
            }
        }
        if self.can_delegate {
            let mut spawn = spawn_agent_spec();
            // `critiques` only means something once the user has bound escalation; without it
            // the model is offered the tool as before.
            if !self.shared.escalation.bound()
                && let Some(properties) = spawn.parameters["properties"].as_object_mut()
            {
                properties.remove("critiques");
            }
            // Offered only where there is a pool to name a computer of.
            if self.shared.runtime.placer().is_some()
                && let Some(properties) = spawn.parameters["properties"].as_object_mut()
            {
                properties.insert(
                    "machine".into(),
                    serde_json::json!({"type": "string", "description": "A paired computer's \
                        name to run the subagent's local model calls on, or \"here\". Left out: \
                        here, unless the user turned automatic pool placement on."}),
                );
                properties.insert(
                    "run_there".into(),
                    serde_json::json!({"type": "boolean", "description": "Run this whole \
                        read-only subagent on the worker, on a copy of the project; the user is \
                        asked before a project is first sent. Left out: false."}),
                );
            }
            tools.extend([
                spawn,
                await_tasks_spec(),
                steer_agent_spec(),
                queue_agent_spec(),
                list_agents_spec(),
                resume_agent_spec(),
            ]);
            if self.shared.knowledge.enabled() {
                tools.push(keep_as_knowledge_spec());
            }
            tools.extend([delegate_chunks_spec(), ask_user_spec()]);
            if self.workspace.permissions().plan_gate().plan_review() {
                tools.push(crate::plan_review::submit_plan_spec());
            }
            if self.harness_on(self.shared.harness.clarify) {
                tools.push(request_clarification_spec());
            }
            if self.harness_on(self.shared.harness.state) {
                tools.push(update_state_spec());
            }
        }
        if self.can_delegate && self.shared.harness.peer_board > 0 {
            tools.push(run_board_spec(self.shared.harness.peer_board));
        }
        if self.authored().is_some() {
            tools.extend([write_harness_spec(), run_harness_spec()]);
        }
        if self.may_propose(&tools) {
            tools.extend(candidate_specs());
        }
        // An agent of a board run, for as long as it lives.
        if self.shared.agents.board(&self.id).is_some() {
            tools.extend([board_read_spec(), board_post_spec()]);
        }
        // Questions to knowledge agents. In the list the model is offered they are always
        // there while knowledge agents are on, so the list does not change when the first one
        // is kept; before there is one, they answer that there is none.
        if self.can_ask
            && self.fork.is_none()
            && self.shared.knowledge.enabled()
            && (listed || !self.shared.agents.knowledge_cards().is_empty())
        {
            tools.extend([list_knowledge_agents_spec(), ask_agent_spec()]);
        }
        // Task scopes' tools: none unless `harness.task_scope` is on, so the list is otherwise
        // what it was. On, a built-in integration's tool of one of their names is dropped too
        // (MCP and plugin tools, named `mcp__<server>__<tool>`, were filtered above).
        tools.retain(|tool| !own_name(tool));
        tools.extend(self.scope_tool_specs());
        let outside_start = tools.len();
        tools.extend(outside);
        // One category per tool, in step with the list.
        let groups: Vec<Category> = (0..tools.len())
            .map(|index| {
                if index < outside_start {
                    Category::ToolsBuiltin
                } else if index < outside_start + mcp_count {
                    Category::ToolsMcp
                } else {
                    Category::ToolsPlugins
                }
            })
            .collect();
        // A named agent's file narrows what it is offered, never widens it.
        let (tools, groups) = match self.named.as_ref().and_then(|named| named.tools.as_deref()) {
            Some(allowed) => narrow_tools(tools, groups, allowed),
            None => (tools, groups),
        };
        // A bare-tool deny rule (`Bash`, `WebFetch`, `mcp__github`) takes the tool off the list,
        // from the next call on; a call to it is refused by the rule all the same.
        let permissions = self.workspace.permissions();
        tools
            .into_iter()
            .zip(groups)
            .filter(|(tool, _)| !permissions.removes_tool(&tool.name))
            .unzip()
    }

    /// Why a call to `name` is refused when this agent runs as a named agent whose file lists
    /// tools and `name` is not one of them. Checked where calls run, as the offered list is.
    pub(super) fn named_refusal(&self, name: &str) -> Option<String> {
        let named = self.named.as_ref()?;
        let allowed = named.tools.as_deref()?;
        (!allowed.iter().any(|tool| tool == name)).then(|| {
            format!(
                "{name} is not one of the tools of the agent {} ({}); it was not run",
                named.name,
                if allowed.is_empty() {
                    "none".to_string()
                } else {
                    allowed.join(", ")
                }
            )
        })
    }

    /// Puts the instruction files of the directories the round's file tools touched into the
    /// conversation, after the round's tool results (so every call keeps its result next to
    /// it). Does nothing when the workflow is turned off.
    pub(super) fn load_instruction_files(&mut self, touched: &[PathBuf]) {
        let Some(context) = self.shared.context.clone() else {
            return;
        };
        if touched.is_empty() || self.single_call {
            return;
        }
        let tracker = self
            .instructions
            .get_or_insert_with(|| instructions::Tracker::from_messages(&self.messages));
        let loaded =
            instructions::discover(&self.workspace, &context, &self.role, touched, tracker);
        if loaded.is_empty() {
            return;
        }
        let blocks: Vec<String> = loaded.iter().map(|file| file.block.clone()).collect();
        // A workspace file may not pose as a scope's summary, stub or index.
        let content = self.defang_incoming(instructions::wrap(&blocks));
        self.spans.insert(
            self.messages.len(),
            vec![(Category::Manifest, 0..content.len())],
        );
        self.messages.push(ChatMessage::user(content));
        self.emit(SessionEvent::ContextLoaded {
            references: loaded
                .into_iter()
                .map(|file| format!("{}{}", instructions::REFERENCE_PREFIX, file.path))
                .collect(),
        });
    }

    /// `payload` with the fields that say which agent a hook fires in, as Claude Code sends
    /// them: `agent_id` and `agent_type` for a subagent, neither for the main agent (a hook
    /// reads their absence as "the main agent"). `agent_type` is the named agent's name, else
    /// `general-purpose`.
    pub(super) fn hook_payload(&self, payload: serde_json::Value) -> serde_json::Value {
        let named = self.named.as_ref().map(|named| named.name.as_str());
        with_agent_fields(payload, &self.id, named)
    }

    /// What a `SubagentStop` hook is sent: Claude Code's fields that Imperium has
    /// (`session_id`, `agent_id`, `agent_type`, `stop_hook_active`, `last_assistant_message`;
    /// `cwd` and `hook_event_name` are added with every hook's payload) and Imperium's own
    /// `task_id`, `ok` and `report`. The fields Claude Code sends that Imperium does not are
    /// `imperium_extensions::hooks::SUBAGENT_STOP_MISSING`.
    pub(super) fn subagent_stop_payload(&self, ok: bool, report: &str) -> serde_json::Value {
        let named = self.named.as_ref().map(|named| named.name.as_str());
        stop_payload(&self.shared.session_id, &self.id, named, ok, report)
    }

    /// Runs `tool.before` hooks: the call may run, be blocked (with the message for the model),
    /// or be rewritten. A call a hook already rewrote is not rewritten again, so hooks cannot
    /// loop; they can still block it.
    pub(super) async fn before_tool(&self, tool: &str, arguments: &str) -> Hooked {
        let original = tool_input(arguments);
        let mut payload = self.hook_payload(json!({"tool_input": original}));
        self.mark_program_call(&mut payload);
        // A rewritten call runs the hooks again, so it is allowed or asked about afresh.
        let rewritten = lock(&self.rewritten_from).is_some();
        let outcome = self
            .shared
            .hook_rewriting_in(&self.workspace, HookEvent::ToolBefore, Some(tool), payload)
            .await;
        match outcome.verdict {
            Verdict::Block(reason) => {
                Hooked::Blocked(format!("A hook blocked this call: {reason}"))
            }
            Verdict::Allow => match outcome.updated_input {
                Some(new) if !rewritten && new != original => Hooked::Rewrite(new.to_string()),
                _ if outcome.asks => Hooked::Ask,
                _ => outcome.allowed_by.map_or(Hooked::Run, Hooked::Allowed),
            },
        }
    }

    /// Whether an approved hook's allow skips this call's question, which it journals. Only the
    /// plain question of the default and accept-edits modes: no rule, floor, user-only, capped
    /// or bridged call, and in auto the classifier still judges. Deny and plan are refused
    /// before the hooks run.
    #[allow(clippy::too_many_arguments)]
    fn hook_lifts(
        &self,
        tool: &str,
        decision: Decision,
        rule: Option<imperium_api::RuleAction>,
        floored: bool,
        kind: CallKind,
        target: &Target,
        hook: &str,
    ) -> bool {
        let permissions = self.workspace.permissions();
        let lifts = matches!(decision, Decision::Ask { sticky: true })
            && rule.is_none()
            && !floored
            && matches!(
                permissions.mode(),
                PermissionMode::Default | PermissionMode::AcceptEdits
            )
            && !permissions.is_capped()
            && !self.bridged.load(Ordering::SeqCst)
            && !imperium_policy::permissions::user_only_call(kind, target);
        if lifts {
            self.emit(SessionEvent::Notice {
                message: format!("A hook allowed this {tool} call: {hook}"),
            });
        }
        lifts
    }

    /// The summary of a call, with what the model asked when a hook rewrote the call.
    pub(super) fn annotate(&self, summary: String) -> String {
        match lock(&self.rewritten_from).as_deref() {
            Some(original) => {
                format!("{summary} [rewritten by a hook; the model asked with {original}]")
            }
            None => summary,
        }
    }

    /// Runs `tool.after` hooks on a finished call and returns the result the model reads: what
    /// the tool returned, or a hook's replacement (`updated_output`; only the user's own hooks
    /// may, and one over the size limit was refused by the hook layer). The hooks see the
    /// result cut to [`REPORT_CHARS`]. A replacement is journalled as a notice with the result
    /// before and after, like a rewritten call.
    pub(super) async fn after_tool(
        &self,
        tool: &str,
        arguments: &str,
        ok: bool,
        output: String,
    ) -> String {
        let mut payload = self.hook_payload(json!({
            "tool_input": tool_input(arguments),
            "ok": ok,
            "tool_output": truncate(&output, REPORT_CHARS),
        }));
        self.mark_program_call(&mut payload);
        let outcome = self
            .shared
            .hook_rewriting_in(&self.workspace, HookEvent::ToolAfter, Some(tool), payload)
            .await;
        match outcome.updated_output {
            Some(new) if new != output => {
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "A hook replaced the result of {tool}.\nBefore: {}\nAfter: {}",
                        crate::agent::shown(&output),
                        crate::agent::shown(&new)
                    ),
                });
                new
            }
            _ => output,
        }
    }

    /// Arms the context gate for a manifest's `required` references: only those this agent has
    /// not loaded yet hold its next write or command. A reference it read in an earlier turn is
    /// still in its conversation (a compaction takes what it leaves out off the list,
    /// [`Self::forget_loaded`]), so it is not asked for again. The one place that sets the gate; every path that resolves a manifest calls it.
    pub(super) fn arm_gate<'a>(&self, required: impl Iterator<Item = &'a str>) {
        let required: Vec<String> = required.map(str::to_string).collect();
        *lock(&self.unloaded) =
            still_unloaded(required.iter().map(String::as_str), &lock(&self.loaded));
        *lock(&self.required) = required;
    }

    /// For a turn whose conversation holds only `history` (a Ratio turn; see
    /// `Serving::Inline`): what this agent counts as loaded becomes what that
    /// conversation holds, so [`Self::arm_gate`] judges the window the model sees, not what an
    /// earlier turn read (RATIO-CTX-GATE). Each required reference is read now; its block is
    /// returned to go in the message unless `history` already holds that exact text, and either
    /// way it is in view: what `history` holds counts as loaded now, and what is placed counts
    /// once the harness appends the message ([`Self::note_turn_appended`]), so an entry that
    /// never appends it stays held. One that cannot be read stays unloaded, so the gate holds
    /// and names it.
    pub(super) fn serve_inline<'a>(
        &self,
        required: impl Iterator<Item = &'a str>,
        history: &[String],
    ) -> Vec<String> {
        let Some(index) = self.shared.context.as_ref() else {
            return Vec::new();
        };
        let mut loaded = std::collections::HashSet::new();
        let mut blocks = Vec::new();
        let mut placed = Vec::new();
        for reference in required {
            let Ok(text) = index.load_as(&self.role, reference) else {
                continue;
            };
            let block = self.defang_incoming(loaded_block(reference, &text));
            if history.iter().any(|message| message.contains(&block)) {
                loaded.insert(reference.to_owned());
            } else if !blocks.contains(&block) {
                blocks.push(block);
                placed.push(reference.to_owned());
            }
        }
        *lock(&self.loaded) = loaded;
        *lock(&self.inline_pending) = placed;
        blocks
    }

    /// The harness appended the turn's message: what [`Self::serve_inline`] placed in it is in
    /// view, and counts as loaded as a `context_load` would.
    pub(super) fn note_turn_appended(&self) {
        let placed = std::mem::take(&mut *lock(&self.inline_pending));
        if placed.is_empty() {
            return;
        }
        lock(&self.unloaded).retain(|reference| !placed.contains(reference));
        lock(&self.loaded).extend(placed.iter().cloned());
        self.emit(SessionEvent::ContextLoaded { references: placed });
    }

    /// Under `required-before-action`, the message refusing a write or command while required
    /// context is unloaded.
    pub(super) fn missing_context(&self) -> Option<String> {
        if self.shared.enforce != Enforce::RequiredBeforeAction {
            return None;
        }
        let unloaded = lock(&self.unloaded).clone();
        if unloaded.is_empty() {
            return None;
        }
        let mut message = format!(
            "error: workflow gate (writes and commands are held until the required context is loaded): load the required context first by calling context_load once with all of these references, then repeat this call: {}",
            unloaded.join(", ")
        );
        let unloadable = self.unloadable(&unloaded);
        if !unloadable.is_empty() {
            message.push_str(&format!(
                "\nThese required references cannot be loaded, so the gate stays closed until the workflow is fixed: {}. The workflow names files its pack does not serve (a stale manifest): stop and tell the user, who can update the workflow pack or set workflow.enforce to \"warn\".",
                unloadable.join("; ")
            ));
        }
        let pending = lock(&self.inline_pending).clone();
        if !pending.is_empty() {
            message.push_str(&format!(
                "\nThe turn's message already holds {}: a Ratio harness passes this gate by appending that message to the main conversation (context.append_turn or context.append_task) before it acts.",
                pending.join(", ")
            ));
        }
        Some(message)
    }

    /// Of `references`, those this agent's role cannot load now, each with the reason, such as
    /// a file the pack's index names that is missing from it. The gate still holds for them
    /// (it fails closed); the refusal names them so the stall is not silent.
    fn unloadable(&self, references: &[String]) -> Vec<String> {
        let Some(index) = self.shared.context.as_ref() else {
            return Vec::new();
        };
        references
            .iter()
            .filter_map(|reference| {
                index
                    .load_as(&self.role, reference)
                    .err()
                    .map(|error| format!("{reference} ({error})"))
            })
            .collect()
    }

    pub(super) fn context_load(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            references: Vec<String>,
        }
        let args: Args = parse(arguments)?;
        let index = self
            .shared
            .context
            .as_ref()
            .ok_or("no workflow is configured")?;
        let mut out = String::new();
        let mut loaded = Vec::new();
        for reference in &args.references {
            // Served as this agent's role is: what is for the root agent only is refused to
            // any other role.
            match index.load_as(&self.role, reference) {
                Ok(text) => {
                    out.push_str(&loaded_block(reference, &text));
                    loaded.push(reference.clone());
                }
                // The model wrote the name: it may not read as a loaded reference.
                Err(error) => out.push_str(&imperium_api::framing::escape_wrapper_tag(
                    &format!("could not load {reference}: {error}\n"),
                    "loaded",
                )),
            }
        }
        let mut unloaded = lock(&self.unloaded);
        let held = unloaded.len();
        unloaded.retain(|reference| !loaded.contains(reference));
        if unloaded.len() < held {
            self.rules_reloaded.store(true, Ordering::SeqCst);
        }
        drop(unloaded);
        lock(&self.loaded).extend(loaded.iter().cloned());
        if !loaded.is_empty() {
            self.emit(SessionEvent::ContextLoaded { references: loaded });
        }
        Ok(out)
    }

    /// Starts a workflow run in a turn a user client offered it to.
    pub(super) async fn run_workflow(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            workflow: String,
            #[serde(default)]
            args: serde_json::Value,
        }
        let starter = self
            .workflow_offer
            .as_ref()
            .filter(|_| self.offers_workflow())
            .ok_or(
                "no run was started: a workflow runs only when your user asks for one in their \
                 own message",
            )?;
        // The run's conversations start unlabelled and may route to a hosted model, so what
        // this one holds cannot be handed to it in the arguments.
        if self.labelled | self.shared.labels_of(&self.id) != 0 {
            return Err(
                "no run was started: this conversation holds labelled (secret) data, which a \
                 workflow run cannot keep on local models"
                    .to_owned(),
            );
        }
        let args: Args = parse(arguments)?;
        let id = starter(args.workflow, args.args).await?;
        Ok(format!(
            "started workflow run {id}; a notice will say when it ends"
        ))
    }

    /// Hands a brief to the daemon as a new session (project agents only).
    pub(super) async fn start_session(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            brief: String,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            reason: Option<String>,
            #[serde(default)]
            source: Option<String>,
        }
        let args: Args = parse(arguments)?;
        if args.brief.trim().is_empty() {
            return Err("brief must not be empty".into());
        }
        let launcher = self
            .shared
            .launcher
            .as_ref()
            .ok_or("this session cannot start sessions")?;
        // A local session does not start a hosted one because the agent asks: the user chooses
        // hosted models. (An ignored name is not refused: the daemon chooses.)
        if let Some(model) = args.model.as_deref()
            && !launcher.model_choice_ignored()
            && self.shared.keeps_off(model)
        {
            return Err(format!(
                "no session was started: {model} is hosted and this session is local. Leave \
                 `model` out (the new session takes this one's) or name a local model; a hosted \
                 session is started by your user, or after they switch this session"
            ));
        }
        // Without a model, the new session takes this one's: a local session starts a local
        // one, and fails to start rather than take another when that model cannot run.
        let own = self.shared.agents.model(ROOT_AGENT).map(|model| model.spec);
        let id = launcher
            .launch_request(crate::LaunchRequest {
                session_model: own.as_deref(),
                brief: &args.brief,
                model: args.model.as_deref(),
                reason: args
                    .reason
                    .as_deref()
                    .filter(|text| !text.trim().is_empty()),
                source: args
                    .source
                    .as_deref()
                    .filter(|text| !text.trim().is_empty()),
            })
            .await?;
        let mut answer =
            format!("started session {id}; its report will arrive as a message when it finishes");
        if let Some(model) = args.model.as_deref()
            && launcher.model_choice_ignored()
        {
            let runs_on = launcher
                .started_model(&id)
                .unwrap_or_else(|| "the default model".into());
            answer.push_str(&format!(
                ". The model you named, {model}, was ignored: on an initiative turn the daemon \
                 chooses it. The session runs on {runs_on}"
            ));
        }
        Ok(answer)
    }

    pub(super) fn load_skill(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            name: String,
            #[serde(default)]
            file: Option<String>,
        }
        let args: Args = parse(arguments)?;
        let skill = imperium_extensions::skills::find(&self.shared.extensions.skills, &args.name)?;
        let key = (self.id.clone(), skill.full_name());
        // `disable-model-invocation` (unless the user already invoked it here) and the limits
        // of `allowed-tools` (see `skill_invocation`).
        crate::skill_invocation::model_loads(&self.shared, &self.id, skill, &key)?;
        let file = args.file.as_deref().filter(|file| !file.is_empty());
        let context = self.shared.context.as_deref();
        if file.is_some() {
            return crate::skill_invocation::load(context, &self.role, skill, file);
        }
        // Each skill's instructions enter a conversation once.
        let already = || {
            format!(
                "The {} skill is already loaded: its instructions are earlier in this \
                 conversation. Follow them.",
                skill.full_name()
            )
        };
        let left_out = lock(&self.skills_left_out).contains(&key);
        if !left_out && lock(&self.shared.loaded_skills).contains(&key) {
            return Ok(already());
        }
        // A skill of a workflow pack is served under this role's rules, which may refuse it,
        // eager or not.
        let text = crate::skill_invocation::load(context, &self.role, skill, None)?;
        if skill.eager {
            return Ok(already());
        }
        lock(&self.skills_left_out).remove(&key);
        lock(&self.shared.loaded_skills).insert(key);
        self.emit(SessionEvent::ExtensionLoaded {
            kind: ExtensionKind::Skill,
            name: skill.full_name(),
            tools: Vec::new(),
        });
        Ok(text)
    }

    /// Starts a plugin's MCP servers for the session; their tools are offered from the next
    /// model call.
    pub(super) async fn activate_plugin(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            name: String,
        }
        let args: Args = parse(arguments)?;
        if let Some(why) = self
            .shared
            .workspace
            .profile()
            .refusal(&ToolSource::Plugin { plugin: &args.name })
        {
            return Err(format!(
                "This agent's permission profile does not allow this: {why}."
            ));
        }
        match self.shared.extensions.plugins.activate(&args.name).await? {
            Activation::AlreadyActive { tools } => {
                // The model now knows the names, which a later compaction lists.
                if self.reactive() {
                    self.add_loaded(tools.iter().cloned());
                }
                Ok(format!(
                    "Plugin {} is already active. Its tools: {}",
                    args.name,
                    tools.join(", ")
                ))
            }
            Activation::Started { tools, failed } => {
                if self.reactive() {
                    self.add_loaded(tools.iter().cloned());
                }
                self.emit(SessionEvent::ExtensionLoaded {
                    kind: ExtensionKind::Plugin,
                    name: args.name.clone(),
                    tools: tools.clone(),
                });
                let names = if tools.is_empty() {
                    "none".to_string()
                } else {
                    tools.join(", ")
                };
                // The list the model is offered does not change with loading on: the tools
                // are found with `tool_search` and run with `call_tool`.
                let mut text = if self.reactive() {
                    format!(
                        "Plugin {} is active. Its tools, reached with tool_search and call_tool from now on: {names}",
                        args.name
                    )
                } else {
                    format!(
                        "Plugin {} is active. Its tools, offered from now on: {names}",
                        args.name
                    )
                };
                if !failed.is_empty() {
                    text.push_str(&format!(
                        "\nThese servers did not start: {}",
                        failed.join("; ")
                    ));
                }
                Ok(text)
            }
        }
    }

    /// What the permission rules say now of a call to `name`, one of the agent's own tools
    /// ([`AgentTool`], `run_script` and the loader tools): whether an ask rule has it asked
    /// first, or the text of its refusal. The rules are read for every call, so one the user
    /// adds or removes during a turn decides the next call. What a capped turn asks about is
    /// the caller's: some of these tools only read, or run calls that are judged themselves.
    pub(super) fn own_tool_rules(
        &self,
        name: &str,
        kind: CallKind,
        summary: &str,
    ) -> Result<bool, String> {
        let judged =
            self.workspace
                .permissions()
                .judge(self.caller(), name, &Target::Other, kind, None);
        let mut judged = judged;
        if judged.decision == Decision::Refuse(Refusal::DontAsk)
            && !judged.floored
            && self.shared.pre_approved.contains(name)
        {
            judged.decision = Decision::Run;
        }
        if let Decision::Refuse(why) = judged.decision {
            return Err(self.refusal(why, name, summary));
        }
        let asks = judged.rule == Some(RuleAction::Ask);
        if asks && self.fork.is_some() {
            return Err(fork::ask_refusal(summary));
        }
        Ok(asks)
    }

    /// Asks the user `question` about a call to `name`, one of the agent's own tools: this call
    /// or no, whatever the session allowed. The finished call's text when it was not approved.
    pub(super) async fn own_tool_denied(
        &self,
        call: &ToolCall,
        name: &str,
        question: &str,
    ) -> Option<String> {
        let floored = self.workspace.permissions().is_capped();
        let approval = self
            .approve_decided(
                name,
                &Target::Other,
                question,
                Vec::new(),
                false,
                floored,
                false,
            )
            .await;
        (!approval.allows()).then(|| self.denied_approval(call, name, &approval))
    }

    /// The rules on a loader tool's call (`tool_search`, `call_tool`), and an ask rule's
    /// question. The finished call's text when it may not run.
    async fn loader_denied(
        &self,
        call: &ToolCall,
        name: &str,
        summary: &str,
        arguments: &str,
    ) -> Option<String> {
        match self.own_tool_rules(name, CallKind::Read, summary) {
            Ok(false) => None,
            Ok(true) => {
                self.own_tool_denied(call, name, &rule_question(summary, arguments))
                    .await
            }
            Err(refusal) => Some(self.tool_finished(call, name, false, refusal, None)),
        }
    }

    /// Asks the user to approve a call to `tool`, unless an ask rule already had them approve this
    /// call, or they allowed it for the session (and the session is not in ask-every-time mode).
    /// `declined` is what the agent is told when it was not approved, followed by the user's
    /// comment, if they left one. When it was, the result is whether the user read this request
    /// and said yes, rather than an ask rule's question, a pre-approval, an earlier allowance or a
    /// program letting it run.
    pub(super) async fn approve(
        &self,
        tool: &str,
        summary: &str,
        declined: &str,
    ) -> Result<bool, String> {
        // The user answered the ask rule's question, not this request, so they did not read it.
        if self.rule_approved.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let sticky = self.workspace.permissions().mode() != PermissionMode::Ask;
        let approval = self
            .approve_decided(
                tool,
                &Target::Other,
                summary,
                Vec::new(),
                sticky,
                false,
                false,
            )
            .await;
        let text = match approval {
            Approval::Allowed => return Ok(true),
            Approval::AllowedUnread => return Ok(false),
            Approval::Declined(comment) => with_comment(declined, comment.as_deref()),
            Approval::TimedOut => declined.to_owned(),
        };
        Err(self.denied(DeniedBy::User, text))
    }

    /// Like [`Agent::approve`], offering `suggested` as the rule "always allow" would add. With
    /// `sticky` false (ask-every-time mode, ask rules, the safety floor) a tool allowed for the
    /// session still asks. Tools an unattended session was started with pre-approved run
    /// without asking, except a call the safety floor covers (`floored`): that one waits for
    /// the user's approval like any other.
    pub(super) async fn approve_with(
        &self,
        tool: &str,
        summary: &str,
        suggested: Option<PermissionRule>,
        sticky: bool,
        floored: bool,
    ) -> bool {
        self.approve_decided(
            tool,
            &Target::Other,
            summary,
            suggested.into_iter().collect(),
            sticky,
            floored,
            false,
        )
        .await
        .allows()
    }

    /// Whether the user answered one of this root agent's requests in the running turn with a bare
    /// No: the turn ends once the calls of its step have their results. A bridged call runs between
    /// turns, so an earlier turn's No never answers it.
    pub(super) fn turn_declined(&self) -> bool {
        self.declined_turn.load(Ordering::SeqCst) && !self.bridged.load(Ordering::SeqCst)
    }

    /// A bare No on the root agent's own request stops its turn. Not one on a subagent's request,
    /// on a call an outside caller sent through the bridge (there is no turn), or in a headless
    /// run, whose host denies everything on purpose.
    fn note_bare_no(&self) {
        if self.id == ROOT_AGENT
            && self.fork.is_none()
            && !self.shared.headless
            && !self.bridged.load(Ordering::SeqCst)
            && !self.host_question.load(Ordering::SeqCst)
        {
            self.declined_turn.store(true, Ordering::SeqCst);
        }
    }

    /// A program's time for approvals ran out while request `request_id` waited: the request is
    /// taken back and the call denied.
    ///
    /// The user's answer can race the timeout. The answer travels through the session's
    /// commands to [`crate::session::PermissionBroker`], so either the broker withdraws the
    /// request first (a later answer is refused as expired, or ignored with a notice) or the
    /// answer took the request first and may already be in `answer`. The outcome is fail-safe
    /// both ways: the call is denied, never run on an answer given after the budget ended, and
    /// in the second case a notice tells the user their answer came too late.
    fn withdraw_request(
        &self,
        request_id: u64,
        answer: &mut tokio::sync::oneshot::Receiver<crate::session::Reply>,
    ) {
        if self.shared.broker.cancel(request_id) {
            self.emit(SessionEvent::PermissionWithdrawn {
                request_id,
                reason: "the program waited too long for approval".into(),
            });
            return;
        }
        // Lost the race: the request was answered as the time ran out.
        let late = matches!(
            answer.try_recv(),
            Ok(crate::session::Reply::Decided(decision)) if decision.allows()
        );
        if late {
            self.emit(SessionEvent::Notice {
                message: format!(
                    "Permission request {request_id} was approved just as the program's time \
                     for approvals (harness.script_approval_wait_secs) ran out; the call was \
                     denied."
                ),
            });
        }
    }

    /// [`Self::approve_with`], saying why a call was not approved: a person declined it, or no
    /// person answered (a program's time for approvals ran out). `target` is what the call is
    /// about, which decides whether the session allowance is offered and what it covers
    /// ([`session_allowance`]); `suggested` are the rules "don't ask again" would save. The request
    /// is marked `user_only` when the daemon's own judgement says only the user may answer it: the
    /// floor covers the call and it installs or removes an extension, or writes a project's
    /// extension files at the path it resolves to.
    ///
    /// A call that must be asked about every time (an ask rule or ask mode, the floor, a tool that
    /// always asks, a capped turn, a bridged call, a `user_only` one) offers this call or no, and
    /// nothing that would outlive it.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn approve_decided(
        &self,
        tool: &str,
        target: &Target,
        summary: &str,
        suggested: Vec<PermissionRule>,
        sticky: bool,
        floored: bool,
        user_only: bool,
    ) -> Approval {
        self.approve_site(
            tool, target, summary, suggested, sticky, floored, user_only, None, false,
        )
        .await
        .0
    }

    /// [`Self::approve_decided`] for a call governed by site grants (`gated`: no pre-approval
    /// answers it), with the site it asks about, and what was answered about that site.
    #[allow(clippy::too_many_arguments)]
    async fn approve_site(
        &self,
        tool: &str,
        target: &Target,
        summary: &str,
        suggested: Vec<PermissionRule>,
        sticky: bool,
        floored: bool,
        user_only: bool,
        site: Option<BrowserSiteAsk>,
        gated: bool,
    ) -> (Approval, Option<BrowserSiteChoice>) {
        // The user said no and the turn is ending: a program still running asks nothing more.
        if self.turn_declined() {
            return (Approval::Declined(None), None);
        }
        // A scheduled `auto` run pauses on this request: the user alone answers it, for this one
        // call, and no rule or session allowance comes of it. A run already over asks nothing.
        let scheduled = self.scheduled_run();
        if scheduled.is_some_and(|run| run.tripped() || run.unavailable()) {
            return (Approval::Declined(None), None);
        }
        let sticky = sticky && scheduled.is_none();
        let user_only = user_only || scheduled.is_some();
        if (!floored && !gated && self.shared.pre_approved.contains(tool))
            || (sticky && self.shared.allowed_for_session(tool, target))
        {
            return (Approval::AllowedUnread, None);
        }
        // A program that has used up its time for waiting on approvals asks nothing more.
        if self
            .program_approval_left()
            .is_some_and(|left| left.is_zero())
        {
            return (Approval::TimedOut, None);
        }
        let bridged = self.bridged.load(Ordering::SeqCst);
        let permissions = self.workspace.permissions();
        let one_time = !sticky || floored || user_only || bridged || permissions.is_capped();
        let rules: Vec<_> = suggested
            .into_iter()
            .filter(|_| !one_time)
            .map(wire_rule)
            .collect();
        let offer = Offer {
            options: approval_options(
                one_time,
                !rules.is_empty(),
                session_allowance(tool, target).is_some(),
                self.shared.attended
                    && matches!(
                        permissions.mode(),
                        PermissionMode::Default | PermissionMode::AcceptEdits
                    ),
            ),
            rules,
            user_only,
            site,
        };
        // A call a program made says so, after the bridge's marker when there is one.
        let summary = if self.in_program() {
            format!("{}{summary}", script::SUMMARY_PREFIX)
        } else {
            summary.to_string()
        };
        // A bridged call's request is marked: it is the user's to answer, not the harness's.
        let summary = if bridged {
            format!("{}{summary}", crate::bridge::SUMMARY_PREFIX)
        } else {
            summary
        };
        let summary = summary.as_str();
        // Asked again when a stop took the request back while it waited.
        let (request_id, (decision, capped_when_asked)) = loop {
            // The turn was cancelled: nothing more is asked, and the call does not run.
            if self.cancel_asked().is_some() {
                return (Approval::TimedOut, None);
            }
            let (request_id, answer) = self.shared.broker.request();
            if let Some(outcome) = self
                .ask_once(request_id, answer, tool, summary, offer.clone())
                .await
            {
                break (request_id, outcome);
            }
            // Stopped while it waited: the call waits for the resume, as a stopped agent does.
            self.hold_call_while_stopped().await;
        };
        let allowed = if self.shared.broker.take_by_program(request_id) {
            Approval::AllowedUnread
        } else {
            Approval::Allowed
        };
        let choice = lock(&self.shared.site_answers).remove(&request_id);
        if let Some(run) = self.scheduled_run()
            && matches!(decision, Reply::Decided(PermissionDecision::Allow))
        {
            run.note(&self.id, tool, "user", None, None);
        }
        let approval = match decision {
            // The rules of `allow_always` and the mode of `allow_and_switch_mode` are the daemon's to
            // save, from the client's answer (`session.respond`); here both allow this call.
            Reply::Decided(
                PermissionDecision::Allow
                | PermissionDecision::AllowAlways { .. }
                | PermissionDecision::AllowAndSwitchMode,
            ) => allowed,
            Reply::Decided(PermissionDecision::AllowForSession) => {
                // Remembered only where it was offered: an older client may send it for any call.
                // An approval made in a capped turn covers this call only: remembered, it
                // would outlive the cap and let the tool run unasked in later turns.
                if offer.options.contains(&PermissionOption::AllowForSession)
                    && !(capped_when_asked || self.workspace.permissions().is_capped())
                {
                    self.shared.allow_for_session(tool, target);
                }
                allowed
            }
            Reply::Unanswered => Approval::TimedOut,
            Reply::Decided(PermissionDecision::Deny) => {
                self.note_bare_no();
                Approval::Declined(None)
            }
            Reply::Decided(PermissionDecision::DenyWithComment { comment }) => {
                Approval::Declined(Some(truncate(comment.trim(), DENIAL_COMMENT_CHARS)))
            }
        };
        (approval, choice)
    }

    /// Raises permission request `request_id` and waits for its answer; with it, whether the
    /// permissions were capped when it was asked. `None` when the user stopped the session
    /// first: the request is taken back unanswered (a stopped session asks nothing; the model
    /// is not told the user refused) and the caller asks again on resume.
    async fn ask_once(
        &self,
        request_id: u64,
        answer: tokio::sync::oneshot::Receiver<Reply>,
        tool: &str,
        summary: &str,
        offer: Offer,
    ) -> Option<(Reply, bool)> {
        let Offer {
            options,
            rules,
            user_only,
            site,
        } = offer;
        self.emit(SessionEvent::PermissionRequested {
            request_id,
            tool: tool.to_string(),
            summary: summary.to_string(),
            // For clients that know one rule only: never a part of what several would cover.
            suggested_rule: match rules.as_slice() {
                [only] => Some(only.clone()),
                _ => None,
            },
            options,
            suggested_rules: rules,
            user_only: user_only.then_some(true),
            worker: None,
            site,
        });
        // A harness call withdrawn while it waits (cancelled, or past its deadline or bound)
        // takes its request back, and the client is told so: a later answer is refused as
        // expired, and the call never runs. Registered once the request is shown, so a call
        // already withdrawn takes it back at once, after it was shown.
        if let Some(gate) = lock(&self.dispatch_gate).clone() {
            let withdrawn = SessionEvent::PermissionWithdrawn {
                request_id,
                reason: "the harness call was withdrawn before it ran".into(),
            };
            let shown = self.fork.is_none() || fork::forwarded(&withdrawn);
            let (shared, id) = (Arc::clone(&self.shared), self.id.clone());
            gate.on_withdraw(move || {
                if shared.broker.cancel(request_id) && shown {
                    shared.emitter.emit(&id, withdrawn);
                }
            });
        }
        // Observers only, started detached: a hook cannot answer the request, so it cannot widen
        // what is allowed, and it never delays the prompt.
        self.shared.observe_in(
            &self.workspace,
            HookEvent::PermissionRequested,
            Some(tool),
            self.hook_payload(json!({"tool": tool, "summary": summary})),
        );
        // Asleep until the person answers: the local runtime may swap the model out meanwhile.
        let waiting = self
            .local_models()
            .map(|local| local.waiting(&self.model.model, &self.holder()));
        let capped_when_asked = self.workspace.permissions().is_capped();
        let waited = Instant::now();
        let mut answer = answer;
        // A program's total wait is bounded: past it the request is taken back and denied.
        let mut stop = self.shared.controls.stop_signal();
        let left = self.program_approval_left();
        if left.is_some() {
            // The program's wall budget leaves this wait out (`script.rs`).
            self.program_wait_begins();
        }
        let answered = tokio::select! {
            answer = &mut answer => Some(answer.unwrap_or(Reply::Unanswered)),
            Ok(_) = stop.wait_for(|stopped| *stopped) => None,
            () = async {
                match left {
                    Some(left) => tokio::time::sleep(left).await,
                    None => std::future::pending().await,
                }
            } => {
                self.withdraw_request(request_id, &mut answer);
                Some(Reply::Unanswered)
            }
            // The turn was cancelled while the request waited: it is taken back unanswered, so a
            // late answer is refused as expired and the call never runs.
            () = self.cancelled() => {
                if self.shared.broker.cancel(request_id) {
                    self.emit(SessionEvent::PermissionWithdrawn {
                        request_id,
                        reason: "the turn was cancelled".into(),
                    });
                }
                Some(Reply::Unanswered)
            }
        };
        let decision = match answered {
            Some(decision) => decision,
            // An answer that took the request before the stop still counts.
            None if !self.shared.broker.cancel(request_id) => {
                answer.await.unwrap_or(Reply::Unanswered)
            }
            None => {
                self.emit(SessionEvent::PermissionWithdrawn {
                    request_id,
                    reason: "the session was stopped; the call is asked again on resume".into(),
                });
                return None;
            }
        };
        self.note_program_wait(waited.elapsed());
        drop(waiting);
        Some((decision, capped_when_asked))
    }

    /// Asks the user, and nobody else, a yes-or-no question that is not about running a call: no
    /// rule, allowance or pre-approval answers it, and a No does not end the turn. `None` when the
    /// session was stopped first.
    pub(super) async fn confirm_with_user(&self, tool: &str, question: &str) -> Option<Approval> {
        let (request_id, answer) = self.shared.broker.request();
        let offer = Offer {
            site: None,
            options: approval_options(true, false, false, false),
            rules: Vec::new(),
            user_only: true,
        };
        let (reply, _) = self
            .ask_once(request_id, answer, tool, question, offer)
            .await?;
        Some(match reply {
            Reply::Decided(decision) if decision.allows() => Approval::Allowed,
            Reply::Decided(_) => Approval::Declined(None),
            Reply::Unanswered => Approval::TimedOut,
        })
    }

    /// Asks the user, and nobody else, whether a version of a harness may run as `question` says:
    /// once, for the session, or not. No rule, mode, allowance or pre-approval answers it, and
    /// what "for the session" covers is the caller's to keep, not the tool's session allowance. A
    /// bare No ends the turn, as it does for any call.
    ///
    /// `None` when the session was stopped first, once it is resumed: what the question said may
    /// have changed meanwhile, so the caller words it anew.
    pub(super) async fn ask_about_version(
        &self,
        tool: &str,
        question: &str,
    ) -> Option<VersionAnswer> {
        let offer = Offer {
            site: None,
            options: vec![
                PermissionOption::Allow,
                PermissionOption::AllowForSession,
                PermissionOption::Deny,
                PermissionOption::DenyWithComment,
            ],
            rules: Vec::new(),
            user_only: true,
        };
        let (request_id, answer) = self.shared.broker.request();
        let Some((reply, _)) = self
            .ask_once(request_id, answer, tool, question, offer)
            .await
        else {
            self.hold_call_while_stopped().await;
            return None;
        };
        let by_program = self.shared.broker.take_by_program(request_id);
        let no = |approval: Approval| self.denied(DeniedBy::User, self.denial_text(&approval));
        Some(match reply {
            // Only the user's own yes counts, and a client may only give what was offered.
            Reply::Decided(decision) if by_program && decision.allows() => {
                VersionAnswer::Unanswered(no(Approval::TimedOut))
            }
            Reply::Decided(PermissionDecision::AllowForSession) => VersionAnswer::Session,
            Reply::Decided(
                PermissionDecision::Allow
                | PermissionDecision::AllowAlways { .. }
                | PermissionDecision::AllowAndSwitchMode,
            ) => VersionAnswer::Once,
            Reply::Decided(PermissionDecision::Deny) => {
                self.note_bare_no();
                VersionAnswer::No(no(Approval::Declined(None)))
            }
            Reply::Decided(PermissionDecision::DenyWithComment { comment }) => {
                let comment = truncate(comment.trim(), DENIAL_COMMENT_CHARS);
                VersionAnswer::No(no(Approval::Declined(Some(comment))))
            }
            Reply::Unanswered => VersionAnswer::Unanswered(no(Approval::TimedOut)),
        })
    }

    /// Runs a provider's tool: its check, then `tool.before` hooks, the required-context rule,
    /// and approval, exactly as for the built-in tools.
    pub(super) async fn run_provider(
        &self,
        provider: &dyn ToolProvider,
        call: &ToolCall,
    ) -> String {
        let name = call.function.name.as_str();
        let arguments = call.function.arguments.as_str();
        let finish = |ok: bool, output: String| self.tool_finished(call, name, ok, output, None);
        let gated = provider.site_gated(name);
        let LiveCheck { check, site, fresh } = match provider.check_live(name, arguments).await {
            Ok(live) => live,
            Err(error) => {
                self.call_args_failed.store(true, Ordering::SeqCst);
                return finish(false, format!("error: {error}"));
            }
        };
        let summary = self.annotate(check.summary.clone());
        if let Some(run) = self.scheduled_run()
            && check.command.is_some()
        {
            run.denied();
            return finish(false, format!("error: {SCHEDULED_NO_COMMANDS}"));
        }
        if check.command.is_some() {
            self.shared.activity.note_command();
        } else if provider.server_of(name).is_some() || !provider.read_only(name) {
            // An MCP server's own word that a tool only reads changes no bookkeeping.
            self.shared.activity.note_provider();
        }
        // A call that runs a command is judged as `run_command` on that command.
        let (rule_tool, target, kind, floor_override) = match &check.command {
            Some(command) => (
                "run_command",
                Target::Command(command.clone()),
                CallKind::Execute,
                None,
            ),
            // A call approved afresh each time is treated like the safety floor: it asks in every
            // mode, whatever allow rules, session approvals or pre-approval say.
            None => (
                name,
                Target::Other,
                CallKind::Other { asks: check.ask },
                Some(fresh || provider.always_asks(name)),
            ),
        };
        let Judgement {
            mut decision,
            mut floored,
            rule,
        } = self.workspace.permissions().judge(
            self.caller(),
            rule_tool,
            &target,
            kind,
            floor_override,
        );
        if decision == Decision::Refuse(Refusal::DontAsk)
            && !floored
            && self.shared.pre_approved.contains(rule_tool)
        {
            decision = Decision::Run;
        }
        if let Decision::Refuse(why) = decision {
            return finish(false, self.refusal(why, rule_tool, &summary));
        }
        if let Some(refusal) = self.refused_inside(provider, name, arguments, &summary) {
            return finish(false, refusal);
        }
        if fresh && !self.shared.attended {
            return finish(false, unattended_fresh(&summary));
        }
        let full = self.workspace.permissions().mode() == PermissionMode::Full;
        let mut ask_site = None;
        if gated {
            provider.site_unasked(full);
            match &site {
                Some(SiteCheck {
                    verdict: SiteVerdict::Refused(why),
                    ..
                }) => return finish(false, format!("error: {why}")),
                Some(SiteCheck {
                    verdict: SiteVerdict::Ask,
                    pattern,
                }) if !full => {
                    if !self.shared.attended {
                        return finish(false, unattended_site(pattern));
                    }
                    ask_site = Some(pattern.clone());
                    floored = true;
                }
                _ => {}
            }
            // Allow rules do not answer for the browser.
            if (ask_site.is_some() || (check.ask && !full)) && decision == Decision::Run {
                decision = Decision::Ask { sticky: false };
            }
        }
        if matches!(decision, Decision::Ask { .. }) && self.fork.is_some() {
            return finish(false, fork::ask_refusal(&summary));
        }
        let mut hook_asked = false;
        match self.before_tool(name, arguments).await {
            Hooked::Run => {}
            Hooked::Ask => {
                hook_asked = true;
                if self.fork.is_some() {
                    return finish(false, fork::ask_refusal(&summary));
                }
                // The hook's demand is the user's to answer: no classifier, session allowance
                // or pre-approval does it for them.
                if matches!(decision, Decision::Run | Decision::Ask { .. }) {
                    decision = Decision::Ask { sticky: false };
                }
            }
            // A hook's allow lifts only the plain question of the default and accept-edits
            // modes: no rule, floor, install, user-only, capped or bridged call, and in auto
            // the classifier still judges. Deny and plan were refused above.
            Hooked::Allowed(hook) => {
                if floor_override.is_none()
                    && !gated
                    && self.hook_lifts(name, decision, rule, floored, kind, &target, &hook)
                {
                    decision = Decision::Run;
                }
            }
            Hooked::Blocked(blocked) => return finish(false, self.blocked(blocked)),
            Hooked::Rewrite(new) => {
                *lock(&self.pending_rewrite) = Some(new);
                return String::new();
            }
        }
        if check.needs_context
            && let Some(missing) = self.missing_context()
        {
            return finish(false, missing);
        }
        // A browser write is the classifier's to judge, unless the user is asked about this
        // very call anyway.
        let asked_anyway = ask_site.is_some()
            || (matches!(decision, Decision::Ask { .. })
                && (floored || hook_asked || rule == Some(RuleAction::Ask)));
        let mut judged_write = None;
        if gated && !asked_anyway {
            match self.judge_write(provider, name, arguments, floored).await {
                Some(AutoGate::Stopped) => return finish(false, STOPPED_BEFORE_RUNNING.into()),
                Some(gate) => {
                    if let Some(refusal) = self.auto_refusal(&gate, &summary) {
                        return finish(false, refusal);
                    }
                    decision = if gate == AutoGate::Allowed {
                        Decision::Run
                    } else {
                        Decision::Ask { sticky: false }
                    };
                    judged_write = Some(gate);
                }
                None => {}
            }
        }
        if let Decision::Ask { sticky } = decision {
            // A call run ahead while the judge let it run is not used once it asks (a rule or
            // the mode changed): it runs again after the approval.
            self.forget_prefetched(&call.id);
            // In auto mode a classifier may settle a call that would ask; what it leaves
            // open (or a floored call) is asked as before, with its reason.
            let gate = match judged_write {
                Some(gate) => gate,
                None => {
                    self.auto_gate(decision, floored, rule_tool, &target, name, false, &|| {
                        provider_input(check.command.as_deref(), arguments)
                    })
                    .await
                }
            };
            if gate == AutoGate::Stopped {
                return finish(false, STOPPED_BEFORE_RUNNING.into());
            }
            if let Some(refusal) = self.auto_refusal(&gate, &summary) {
                return finish(false, refusal);
            }
            if gate != AutoGate::Allowed
                && let (approval, choice) = self
                    .approve_site(
                        rule_tool,
                        &target,
                        &gate.question(&site_question(ask_site.as_deref(), &summary)),
                        self.workspace
                            .permissions()
                            .suggest_rules(rule_tool, &target),
                        sticky && !gated,
                        floored,
                        // Installing or removing an extension is the user's call alone, and
                        // so is a command reaching the Imperium Cloud account.
                        // Rewinding their files and declassifying a value are the user's too.
                        (check.command.is_none()
                            && matches!(
                                name,
                                "install_extension"
                                    | "uninstall_extension"
                                    | "session_rewind_files"
                                    | "declassify"
                            ))
                            || (floored
                                && imperium_policy::permissions::user_only_call(kind, &target)),
                        ask_site.clone().map(site_ask),
                        gated || hook_asked,
                    )
                    .await
                && {
                    if let Some(pattern) = &ask_site {
                        answer_site(provider, pattern, &approval, choice);
                    }
                    !self.auto_answered(&gate, &approval)
                }
            {
                return self.denied_approval(call, name, &approval);
            }
        }
        if gated
            && let Err(why) = self
                .same_site(provider, name, arguments, site.as_ref())
                .await
        {
            return finish(false, format!("error: {why}"));
        }
        let Some(started) = self.tool_started(call, name, summary) else {
            return finish(false, WITHDRAWN.into());
        };
        let made = Mutex::new(Vec::new());
        let emit = |event: ToolEvent| match event {
            ToolEvent::ModelImage(image) => lock(&made).push(image),
            event => {
                if let Some(event) = tool_event(event) {
                    self.emit(event);
                }
            }
        };
        let sampler = McpSampler { agent: self };
        let context = ToolContext {
            root: self.workspace.root(),
            emit: &emit,
            sampler: Some(&sampler),
        };
        // A read-only call that ran with the others of its step already has its output.
        // Its duration is counted back from the announcement, as for a kept read.
        let batch = provider.batch_calls(name, arguments);
        let (result, started) = match self.kept_provider_result(call, name, arguments) {
            Some((output, took)) => (Ok(output), started.checked_sub(took).unwrap_or(started)),
            None if batch.is_some() => (
                self.run_site_batch(provider, &context, batch.unwrap_or_default())
                    .await
                    .map(ToolOutput::unmarked),
                started,
            ),
            None => (
                authority::call(provider, &context, name, arguments).await,
                started,
            ),
        };
        let (ok, output) = match result {
            Ok(output) => (true, output),
            Err(error) => (false, ToolOutput::unmarked(format!("error: {error}"))),
        };
        // The mark vouches for the provider's text, so a description of its images or a hook's
        // replacement does not carry it.
        let vouched = output.authoritative.then(|| output.text.clone());
        let images = std::mem::take(&mut *lock(&made));
        let text = self.settle_tool_images(call, output.text, images).await;
        let text = self.after_tool(name, arguments, ok, text).await;
        let output = ToolOutput {
            authoritative: vouched.is_some_and(|vouched| vouched == text),
            text,
        };
        self.tool_finished_as(call, name, ok, false, output, Some(started))
    }

    /// The classifier's say on a browser write; `None` for any other call, one approved afresh
    /// every time, one on the safety floor, and a call of an outside caller, which is the
    /// user's to answer.
    async fn judge_write(
        &self,
        provider: &dyn ToolProvider,
        name: &str,
        arguments: &str,
        floored: bool,
    ) -> Option<AutoGate> {
        if floored || provider.always_asks(name) || self.bridged.load(Ordering::SeqCst) {
            return None;
        }
        let input = match provider.write_input(name, arguments).await {
            Ok(input) => Ok(input?),
            Err(reason) => Err(reason),
        };
        Some(self.gate_write(name, input).await)
    }

    /// After a wait for approval: the call must still act on the site it was judged on.
    async fn same_site(
        &self,
        provider: &dyn ToolProvider,
        name: &str,
        arguments: &str,
        judged: Option<&SiteCheck>,
    ) -> Result<(), String> {
        let now = provider.check_site(name, arguments).await?;
        let full = self.workspace.permissions().mode() == PermissionMode::Full;
        match (judged, now) {
            (
                _,
                Some(SiteCheck {
                    verdict: SiteVerdict::Refused(why),
                    ..
                }),
            ) => Err(why),
            (judged, Some(now))
                if judged.is_none_or(|judged| judged.pattern != now.pattern)
                    || (now.verdict == SiteVerdict::Ask && !full) =>
            {
                Err(format!(
                    "the call would now act on {}, which it was not approved for; try again",
                    now.pattern
                ))
            }
            _ => Ok(()),
        }
    }

    /// A batch of site-gated calls: each is judged, and asked about, just before it runs. It
    /// stops at the first that does not run or fails.
    async fn run_site_batch(
        &self,
        provider: &dyn ToolProvider,
        context: &ToolContext<'_>,
        items: Vec<(String, String)>,
    ) -> Result<String, String> {
        let total = items.len();
        let mut done = Vec::new();
        for (index, (name, arguments)) in items.iter().enumerate() {
            let number = index + 1;
            let outcome = match self.gate_item(provider, name, arguments).await {
                Ok(()) => {
                    let (ok, text) = match authority::call(provider, context, name, arguments).await
                    {
                        Ok(output) => (true, output.text),
                        Err(error) => (false, error),
                    };
                    let text = self.after_tool(name, arguments, ok, text).await;
                    if ok { Ok(text) } else { Err(text) }
                }
                Err(why) => Err(why),
            };
            match outcome {
                Ok(text) => done.push(format!("Action {number} ({name}): {text}")),
                Err(error) => {
                    done.push(format!("Action {number} ({name}) failed: {error}"));
                    done.push(format!(
                        "Stopped: {index} of {total} actions ran, {} did not.",
                        total - index - 1
                    ));
                    return Err(done.join("\n\n"));
                }
            }
        }
        done.push(format!("All {total} actions ran."));
        Ok(done.join("\n\n"))
    }

    /// The judgement, and the question if one is due, of one action of a batch.
    async fn gate_item(
        &self,
        provider: &dyn ToolProvider,
        name: &str,
        arguments: &str,
    ) -> Result<(), String> {
        // An action of a batch is a call of its own to the user's hooks too.
        let hook_asked = match self.before_tool(name, arguments).await {
            Hooked::Blocked(why) => return Err(why),
            Hooked::Rewrite(_) => {
                return Err(
                    "a hook changes this action's arguments, which it cannot do inside \
                            a batch: make the call on its own"
                        .into(),
                );
            }
            Hooked::Ask => true,
            Hooked::Run | Hooked::Allowed(_) => false,
        };
        let LiveCheck { check, site, fresh } = provider.check_live(name, arguments).await?;
        let summary = self.annotate(check.summary.clone());
        let judged = self.workspace.permissions().judge(
            self.caller(),
            name,
            &Target::Other,
            CallKind::Other { asks: check.ask },
            Some(fresh || provider.always_asks(name)),
        );
        let (mut decision, mut floored) = (judged.decision, judged.floored);
        let rule = judged.rule;
        if let Decision::Refuse(why) = decision {
            return Err(self.refusal(why, name, &summary));
        }
        if fresh && !self.shared.attended {
            return Err(unattended_fresh(&summary));
        }
        let full = self.workspace.permissions().mode() == PermissionMode::Full;
        let mut ask_site = None;
        provider.site_unasked(full);
        match &site {
            Some(SiteCheck {
                verdict: SiteVerdict::Refused(why),
                ..
            }) => return Err(why.clone()),
            Some(SiteCheck {
                verdict: SiteVerdict::Ask,
                pattern,
            }) if !full => {
                if !self.shared.attended {
                    return Err(unattended_site(pattern));
                }
                ask_site = Some(pattern.clone());
                floored = true;
            }
            _ => {}
        }
        // A hook's question is the user's to answer, in every mode.
        floored |= hook_asked;
        if (ask_site.is_some() || hook_asked || (check.ask && !full)) && decision == Decision::Run {
            decision = Decision::Ask { sticky: false };
        }
        let asked_anyway = ask_site.is_some()
            || hook_asked
            || (matches!(decision, Decision::Ask { .. })
                && (floored || rule == Some(RuleAction::Ask)));
        let mut judged_write = None;
        if !asked_anyway
            && let Some(gate) = self.judge_write(provider, name, arguments, floored).await
        {
            if gate == AutoGate::Stopped {
                return Err(STOPPED_BEFORE_RUNNING.into());
            }
            if let Some(refusal) = self.auto_refusal(&gate, &summary) {
                return Err(refusal);
            }
            if gate == AutoGate::Allowed {
                // Judging took time: the page must still be the one the site was judged on.
                return self
                    .same_site(provider, name, arguments, site.as_ref())
                    .await;
            }
            decision = Decision::Ask { sticky: false };
            judged_write = Some(gate);
        }
        if !matches!(decision, Decision::Ask { .. }) {
            return Ok(());
        }
        if self.fork.is_some() {
            return Err(fork::ask_refusal(&summary));
        }
        let gate = match judged_write {
            Some(gate) => gate,
            None => {
                self.auto_gate(
                    decision,
                    floored,
                    name,
                    &Target::Other,
                    name,
                    false,
                    &|| provider_input(None, arguments),
                )
                .await
            }
        };
        if gate == AutoGate::Stopped {
            return Err(STOPPED_BEFORE_RUNNING.into());
        }
        if let Some(refusal) = self.auto_refusal(&gate, &summary) {
            return Err(refusal);
        }
        if gate == AutoGate::Allowed {
            return Ok(());
        }
        let question = gate.question(&site_question(ask_site.as_deref(), &summary));
        let (approval, choice) = self
            .approve_site(
                name,
                &Target::Other,
                &question,
                Vec::new(),
                false,
                floored,
                false,
                ask_site.clone().map(site_ask),
                true,
            )
            .await;
        if let Some(pattern) = &ask_site {
            answer_site(provider, pattern, &approval, choice);
        }
        if !matches!(approval, Approval::Allowed | Approval::AllowedUnread)
            && !self.auto_answered(&gate, &approval)
        {
            return Err("the user did not approve this action".into());
        }
        self.same_site(provider, name, arguments, site.as_ref())
            .await
    }

    /// Why a provider call is refused for a call it makes inside it (a batch's action): each is
    /// judged by the permission rules as a call of its own, so a deny rule on a tool reaches it
    /// inside a batch too. `None` when every one of them may run (or be asked).
    fn refused_inside(
        &self,
        provider: &dyn ToolProvider,
        name: &str,
        arguments: &str,
        summary: &str,
    ) -> Option<String> {
        let permissions = self.workspace.permissions();
        let inside = match provider.contained_calls(name, arguments) {
            Ok(inside) => inside,
            Err(error) => return Some(format!("error: {error}")),
        };
        inside.into_iter().enumerate().find_map(|(index, inner)| {
            let judged = permissions.judge(
                self.caller(),
                &inner.name,
                &Target::Other,
                CallKind::Other { asks: inner.ask },
                Some(provider.always_asks(&inner.name)),
            );
            match judged.decision {
                Decision::Refuse(why) => Some(self.refusal(
                    why,
                    &inner.name,
                    &format!("{summary} (action {}, {})", index + 1, inner.name),
                )),
                _ => None,
            }
        })
    }

    /// Announces a tool call that is about to run; returns when it started. `None` when the
    /// harness call it runs for was withdrawn (cancelled while it waited), or the session was
    /// stopped since the call was judged or approved: it must not run.
    pub(super) fn tool_started(
        &self,
        call: &ToolCall,
        tool: &str,
        summary: String,
    ) -> Option<Instant> {
        if self.shared.controls.is_stopped() {
            return None;
        }
        if !self.scheduled_admits(tool, &call.function.arguments) {
            return None;
        }
        if let Some(gate) = lock(&self.dispatch_gate).as_ref()
            && !gate.start()
        {
            return None;
        }
        self.call_started.store(true, Ordering::SeqCst);
        self.emit(SessionEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: tool.to_string(),
            summary,
            arguments: Some(truncate(&call.function.arguments, EVENT_TOOL_CHARS)),
            parent_call_id: self.program_parent(),
        });
        if !self.start_recorded(tool) {
            return None;
        }
        Some(Instant::now())
    }

    /// Whether the call's start is on the disk, where it has to be before the call runs. A turn
    /// that is kept to go on after a restart tells the model, of a call the journal does not
    /// show as started, that it did not run; that has to hold after a power cut too. So before a
    /// call that may change something runs in such a turn, the journal is flushed, and when that
    /// fails the call does not run. A call that only reads needs no flush: it is never told as
    /// "did not run" (`session::recover`).
    fn start_recorded(&self, tool: &str) -> bool {
        let kept = self.id == ROOT_AGENT
            && self.fork.is_none()
            && self.shared.keeps_running_turn()
            && !crate::bridge::READ_TOOLS.contains(&tool);
        if !kept {
            return true;
        }
        match self.shared.emitter.sync_journal() {
            Ok(()) => true,
            Err(error) => {
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "The session's journal could not be written to the disk ({error}), so a \
                         call to {tool} was not run: after a restart nothing would show that it \
                         had started."
                    ),
                });
                false
            }
        }
    }

    /// The answer to a call of `name` when this agent has no tool of that name, as
    /// [`Self::run_tool_once`] words it, and how the call ended; `None` for any tool it has, or that
    /// a rule took off its list. It only looks: nothing runs, whatever it answers.
    fn missing_tool(
        &self,
        name: &str,
        arguments: &str,
    ) -> Option<(String, crate::ratio::CallOutcome)> {
        let mapped = self.engine_name(name);
        let name = mapped.as_deref().unwrap_or(name);
        let Err(unknown @ ToolError::UnknownTool(_)) = Invocation::parse(name, arguments) else {
            return None;
        };
        // These are answered in their own way, listed or not.
        let special = [CALL_TOOL, TOOL_SEARCH, script::RUN_SCRIPT].contains(&name);
        if special
            || self.provider_for(name).is_some()
            || self.workspace.permissions().removes_tool(name)
            || self
                .build_universe(true)
                .0
                .iter()
                .any(|tool| tool.name == name)
        {
            return None;
        }
        Some(match self.early_refusal(name, false) {
            Some(why) => (why, crate::ratio::CallOutcome::Denied(DeniedBy::Profile)),
            None => (
                format!("error: {unknown}"),
                crate::ratio::CallOutcome::Failed,
            ),
        })
    }

    /// The frame's verdict on a harness call (its `CallScope`), before every other check: the
    /// frame's mode, deny and ask rules and folders, on the call's kind and target as the
    /// native loop reads them. A tool outside the file tools and commands has no target a frame
    /// can check (`Target::Other`): in a frame narrower than the session it is refused, since
    /// what it does in turn (a script's or a subagent's calls, an MCP server's) never passes
    /// through the frame. `tool_call` is the same call as `run_tool` takes it.
    fn scope_verdict(
        &self,
        call: &crate::ratio::DispatchCall,
        tool_call: &ToolCall,
    ) -> ScopeVerdict {
        // A frame whose tool set is narrower than the session's cannot hold a tool that runs
        // other tools to it: their calls would never be checked against its set. Nor can it hold
        // a recall, whose stored results may be those of tools its set leaves out. A tool a
        // variant renamed is looked up by the engine's name, the one that will run.
        if call.tools_narrowed {
            let engine = self.engine_name(&call.name);
            let name = engine.as_deref().unwrap_or(&call.name);
            let recall = self.scopes.enabled() && name == crate::scope_recall::RECALL_TOOL;
            if recall || FAN_OUT.contains(&name) {
                return ScopeVerdict::Refused(ScopeRefusal::Unchecked);
            }
        }
        self.frame_verdict(
            &call.scope,
            &call.name,
            &call.arguments,
            call.host.as_ref(),
            self.fans_out(tool_call),
        )
    }

    /// What a harness frame's mode, rules and folders say of a call of `name`; `host` is set for a
    /// built-in the host runs itself, `fans_out` for a call that runs other tools
    /// ([`Self::fans_out`]).
    pub(super) fn frame_verdict(
        &self,
        frame: &::ratio::frame::Scope,
        name: &str,
        arguments: &str,
        host: Option<&crate::ratio::HostTool>,
        fans_out: bool,
    ) -> ScopeVerdict {
        let mut scope = crate::ratio::call_scope(frame);
        // The frame's mode is a limit the program set (a turn's scope starts without one, see
        // `ratio::authority`). One that allows all the session's mode allows now adds nothing
        // to it: the session's judge decides that mode's calls, with its own wording. That holds
        // for a call that is judged now. A tool that runs other tools makes calls the frame never
        // sees, and the user may widen the session before them, so there the limit stays.
        let session = Mode::named(self.workspace.permissions().mode().as_str());
        if session.is_some_and(|session| session.within(frame.mode)) && !fans_out {
            scope.mode = PermissionMode::Full;
        }
        let (kind, target) = match Invocation::parse(name, arguments) {
            Ok(invocation) => {
                let kind = match invocation.access() {
                    Access::Read => CallKind::Read,
                    Access::Write => CallKind::Edit,
                    Access::Execute => CallKind::Execute,
                };
                if let Invocation::MoveFile { source, .. } | Invocation::MoveText { source, .. } =
                    &invocation
                {
                    // A frame's path limits hold for the source too.
                    let from = self.workspace.rule_target(source);
                    let verdict = decide_scope(&scope, name, kind, &from);
                    if !matches!(verdict, ScopeVerdict::Within) {
                        return verdict;
                    }
                }
                (kind, self.target_of(&invocation))
            }
            // Any other tool asks unless it only reads or plans, here.
            Err(_) => (
                CallKind::Other {
                    asks: match host {
                        Some(tool) => tool.reaches_out(),
                        // With task scopes off their names are ordinary tools, which ask.
                        None => {
                            !HARNESS_READS.contains(&name)
                                || (!self.scopes.enabled()
                                    && crate::scope_recall::SCOPE_TOOLS.contains(&name))
                        }
                    },
                },
                Target::Other,
            ),
        };
        decide_scope(&scope, name, kind, &target)
    }

    /// What a built-in call is about, for the permission rules: its command, or its path as it
    /// resolves.
    pub(super) fn target_of(&self, invocation: &Invocation) -> Target {
        match (invocation, invocation.path()) {
            (Invocation::RunCommand { command, .. }, _) => Target::Command(command.clone()),
            (_, Some(path)) => self.workspace.rule_target(path),
            (_, None) => Target::Other,
        }
    }

    /// What a frame that asks before a call asks about, and the question: the summary the
    /// session's own question has, and for a file change the change itself. A character that
    /// could hide or reorder the question is written as an escape.
    fn frame_question(&self, name: &str, arguments: &str) -> (Target, String) {
        const WHO: &str = "(the harness's frame asks before it runs)";
        // A tool outside the file tools and commands is shown with all it was given.
        let Ok(invocation) = Invocation::parse(name, arguments) else {
            let summary = format!("{} {WHO}", escaped(name, hidden));
            let question = rule_question(&summary, &escaped_json(arguments));
            return (Target::Other, question);
        };
        // A command keeps its line breaks and tabs.
        let summary = escaped(&invocation.summary(), hidden);
        let summary = format!("{summary} {WHO}");
        let question = match file_change(&invocation) {
            Some(change) => rule_question(&summary, &escaped_json(&change.to_string())),
            None => summary,
        };
        (self.target_of(&invocation), question)
    }

    /// Whether a call runs other tools, or starts agents that do, which the session's mode
    /// decides when they are made. `call_tool` counts as the call it stands for, read as
    /// `run_call` reads it: that one call is judged at once. One that stands for none runs
    /// nothing.
    fn fans_out(&self, call: &ToolCall) -> bool {
        self.unwrap_call(call).is_ok_and(|(inner, _)| {
            let engine = self.engine_name(&inner.function.name);
            let name = engine.as_deref().unwrap_or(&inner.function.name);
            name != crate::agent::catalog::CALL_TOOL && FAN_OUT.contains(&name)
        })
    }

    /// Runs a call of the session's Ratio harness exactly as the native loop runs a model's:
    /// the frame's `CallScope` first, then `run_tool` (the agent's tool limits and profile, the
    /// tool's validation, the session's rules and mode, the safety floor, hooks, approvals and
    /// events). The call starts through its gate; when the host drops the reply (an abort, a
    /// deadline, a withdrawal) the call is dropped where it is.
    pub(super) async fn serve_dispatch(
        &mut self,
        job: crate::ratio::DispatchJob,
        watch: &RatioLoopWatch,
    ) {
        let crate::ratio::DispatchJob { call, mut reply } = job;
        // The host already gave up on it (an abort, a deadline, a withdrawal) before it was
        // picked up: nothing of it starts.
        if reply.is_closed() {
            return;
        }
        *lock(&self.refused_by) = None;
        let denied = |by: DeniedBy, text: String| crate::ratio::Dispatched {
            text,
            outcome: crate::ratio::CallOutcome::Denied(by),
        };
        let name = call.name.clone();
        let tool_call = ToolCall {
            id: call.id.clone(),
            kind: "function".to_owned(),
            function: imperium_api::FunctionCall {
                name: name.clone(),
                arguments: call.arguments.clone(),
            },
        };
        if call.turn_appended {
            self.note_turn_appended();
        }
        // What the request this call answers had to leave out closes the gate before it runs.
        self.rules_left_out(&watch.take_left_out());
        // Arguments no repair could read, or a command or path with a control character: nothing
        // runs, and the model is told before the frame's scope may ask anybody. The loop watch
        // still counts the call, so a model that keeps sending it is stopped.
        let refusal = if call_repair::unreadable(&call.arguments) {
            Some(call_repair::unreadable_error(&name))
        } else {
            self.control_text_refusal(&tool_call)
        };
        if let Some(text) = refusal {
            let text = self.tool_finished(&tool_call, &name, false, text, None);
            let effective = effective_call(&tool_call);
            watch.record(
                &effective.function.name,
                &effective.function.arguments,
                &text,
            );
            let _ = reply.send(crate::ratio::Dispatched {
                text,
                outcome: crate::ratio::CallOutcome::Failed,
            });
            return;
        }
        let verdict = self.scope_verdict(&call, &tool_call);
        // A limited frame cannot check a tool that does not exist, but its refusal would hide the
        // mistake from the model: it is told what the session tells it, and nothing runs.
        let missing = if call.host.is_some() || matches!(verdict, ScopeVerdict::Within) {
            None
        } else {
            self.missing_tool(&name, &call.arguments)
        };
        *lock(&self.dispatch_gate) = Some(Arc::clone(&call.gate));
        // A subagent this call starts is never wider than the frame it was made in.
        self.dispatch_scope = Some(Arc::clone(&call.scope));
        self.dispatch_ledger = Some(call.ledger.clone());
        self.dispatch_images = call.images.clone();
        self.ratio_collected = call.agents.then(Vec::new);
        let done = match verdict {
            _ if missing.is_some() => missing.map(|(text, outcome)| crate::ratio::Dispatched {
                text: self.tool_finished(&tool_call, &name, false, text, None),
                outcome,
            }),
            ScopeVerdict::Refused(why) => {
                let (by, what) = match why {
                    ScopeRefusal::Rule => (DeniedBy::Rule, "a deny rule of the harness's frame"),
                    ScopeRefusal::Mode => (DeniedBy::Mode, "the harness frame's permission mode"),
                    ScopeRefusal::Paths => (DeniedBy::Attenuation, "the harness frame's folders"),
                    ScopeRefusal::Unchecked => (
                        DeniedBy::Attenuation,
                        "the harness's frame, which has limits of its own (its mode, rules or \
                         folders) and can check only a file tool's path or a command, not what \
                         this tool does",
                    ),
                };
                let text = format!("{name} was refused by {what}; it did not run.");
                let text = self.tool_finished(&tool_call, &name, false, text, None);
                Some(denied(by, text))
            }
            ScopeVerdict::Ask { .. } => {
                // The frame is stricter than the session (its own mode or an ask rule): asked
                // here, every time, before the session's own checks. The answer is for this call
                // alone: no rule is offered and nothing is remembered.
                let (target, question) = self.frame_question(&name, &call.arguments);
                let approval = tokio::select! {
                    biased;
                    () = reply.closed() => Approval::Declined(None),
                    approval = self.approve_decided(
                        &name,
                        &target,
                        &question,
                        Vec::new(),
                        false,
                        false,
                        false,
                    ) => approval,
                };
                (!approval.allows()).then(|| {
                    let text = self.denial_text(&approval);
                    denied(
                        DeniedBy::User,
                        self.tool_finished(&tool_call, &name, false, text, None),
                    )
                })
            }
            ScopeVerdict::Within => None,
        };
        let done = match done {
            Some(done) => Some(done),
            None => {
                // The host's withdrawal is looked at first: a call it gave up on (its approval
                // taken back) is dropped, not reported as the user's denial.
                tokio::select! {
                    biased;
                    () = reply.closed() => None,
                    text = async {
                        match &call.host {
                            Some(tool) => {
                                self.run_host_tool(&tool_call, tool, call.scope.attended).await
                            }
                            None => self.run_tool(&tool_call).await,
                        }
                    } => {
                        // A command that no process may run for was refused, not run and
                        // failed: a program must not count it as a change nobody saw.
                        let cannot_run = call.name == imperium_policy::permissions::COMMAND_TOOL
                            && !self.workspace.host_processes_allowed()
                            && !matches!(
                                self.workspace.sandbox(),
                                imperium_tools::Sandbox::Throwaway(_)
                            );
                        let outcome = lock(&self.refused_by).take().unwrap_or(
                            if self.call_started.load(Ordering::SeqCst)
                                && self.last_tool_ok.load(Ordering::SeqCst)
                            {
                                crate::ratio::CallOutcome::Ok
                            } else if cannot_run {
                                crate::ratio::CallOutcome::Denied(DeniedBy::Floor)
                            } else {
                                crate::ratio::CallOutcome::Failed
                            },
                        );
                        Some(crate::ratio::Dispatched { text, outcome })
                    }
                }
            }
        };
        *lock(&self.dispatch_gate) = None;
        self.dispatch_scope = None;
        self.dispatch_ledger = None;
        self.dispatch_images = None;
        if let Some(mut done) = done {
            let effective = effective_call(&tool_call);
            // As in the native loop: with loading on, other tools are reached through
            // `call_tool`, so there are no names to point at.
            let close: &[String] = if self.reactive() { &[] } else { &call.offered };
            if let Some(hinted) =
                call_repair::with_close_names(&done.text, &effective.function.name, close)
            {
                done.text = hinted;
            }
            let (name, arguments) = (&effective.function.name, &effective.function.arguments);
            if matches!(done.outcome, crate::ratio::CallOutcome::Denied(_)) {
                watch.record_refused(name, arguments);
            } else {
                watch.record(name, arguments, &done.text);
            }
            if call.agents && done.outcome == crate::ratio::CallOutcome::Ok {
                done.text = self.ratio_agent_result(name, arguments, &done.text);
            }
            self.ratio_collected = None;
            let _ = reply.send(done);
        }
    }

    /// Runs a harness built-in that the host runs itself ([`crate::ratio::HostTool`]), decided
    /// under its tool's or pseudo-tool's name as a provider's tool is: the turn's and the agent's
    /// own limits, the rules and the mode, `tool.before` hooks and approval. Where nobody attends,
    /// what would ask is refused. The user's no to a program's question is the program's answer,
    /// so it does not end the turn as their no to a tool call does.
    async fn run_host_tool(
        &self,
        call: &ToolCall,
        tool: &crate::ratio::HostTool,
        attended: bool,
    ) -> String {
        let name = call.function.name.as_str();
        let refuse = |by: DeniedBy, why: &str| {
            let text = self.denied(by, format!("{name} was refused: {why}. It did not run."));
            self.tool_finished(call, name, false, text, None)
        };
        self.end_program();
        self.call_started.store(false, Ordering::SeqCst);
        self.call_args_failed.store(false, Ordering::SeqCst);
        if !self.shared.snapshot_ready().await {
            return self.tool_finished(call, name, false, STOPPED_BEFORE_RUNNING.into(), None);
        }
        if let Some(why) = self.host_tool_refusal(name, tool) {
            return refuse(DeniedBy::Profile, &why);
        }
        if self.scheduled_run().is_some() {
            return refuse(DeniedBy::Profile, SCHEDULED_NO_COMMANDS);
        }
        if let Some(why) = self.gate_refusal(name, &call.function.arguments) {
            return refuse(DeniedBy::Profile, &why);
        }
        if let Some(questions) = tool.questions() {
            return self.ask_for_host(call, questions).await;
        }
        let Judgement {
            decision, floored, ..
        } = self.workspace.permissions().judge(
            self.caller(),
            name,
            &Target::Other,
            CallKind::Other { asks: tool.asks() },
            Some(tool.asks_every_time()),
        );
        if decision == Decision::Refuse(Refusal::DontAsk)
            && (floored || !self.shared.pre_approved.contains(name))
        {
            self.shared.broker.note_unasked(&self.id, name, name);
            return refuse(
                DeniedBy::Mode,
                "it would ask, and this session never asks (dont_ask)",
            );
        }
        if let Decision::Ask { sticky } = decision {
            let settled = (!floored && self.shared.pre_approved.contains(name))
                || (sticky && self.shared.allowed_for_session(name, &Target::Other));
            if !settled && !(attended && self.shared.attended) {
                return refuse(
                    DeniedBy::Unattended,
                    "it asks the user, and nobody attends this session",
                );
            }
            if !settled && !tool.may_ask() {
                return refuse(
                    DeniedBy::User,
                    "the harness has asked the user as often as one turn may",
                );
            }
        }
        *lock(&self.pending_rewrite) = None;
        let question = tool
            .is_question()
            .then(|| marks::Raised::new(&self.host_question));
        let output = self.run_provider(tool, call).await;
        drop(question);
        // What the host runs was fixed before the hook saw the call, so it cannot be rewritten.
        if lock(&self.pending_rewrite).take().is_some() {
            return refuse(
                DeniedBy::Hook,
                "a hook rewrote its arguments, which this call does not allow",
            );
        }
        output
    }

    /// Asks a harness's questions as `ask_user` does. The answers go to the host alone: the
    /// call's record only says that there were some.
    async fn ask_for_host(&self, call: &ToolCall, questions: &crate::ratio::Questions) -> String {
        let name = call.function.name.as_str();
        let Some(started) = self.tool_started(call, name, "ask the user".to_string()) else {
            return self.tool_finished(call, name, false, WITHDRAWN.into(), None);
        };
        let (ok, output) = match self.pause_for_answers(&questions.asked).await {
            Ok((answers, timed_out)) => {
                *lock(&questions.answers) = answers;
                let said = if timed_out {
                    "Nobody answered in time; the recommendations are used."
                } else {
                    "The user answered."
                };
                (true, said.to_string())
            }
            Err(error) => (false, format!("error: {error}")),
        };
        self.tool_finished(call, name, ok, output, Some(started))
    }

    /// Why the turn or the agent does not have the host's built-in `name` at all. A question to
    /// the user is no tool of the agent's, so its tool list does not name it.
    fn host_tool_refusal(&self, name: &str, tool: &crate::ratio::HostTool) -> Option<String> {
        if self.fork.is_some()
            && let Some(why) = fork::refusal(name)
        {
            return Some(why);
        }
        if let Some(launcher) = &self.shared.launcher
            && let Some(why) = launcher.restricted(name)
        {
            return Some(why);
        }
        if tool.is_question() {
            return None;
        }
        self.named_refusal(name)
            .or_else(|| self.shared.skill_limits.refusal(&self.id, name))
    }

    /// Notes what refused the running call before it ran (for a harness call's outcome), and
    /// passes the model's text through.
    pub(super) fn denied(&self, by: DeniedBy, text: String) -> String {
        *lock(&self.refused_by) = Some(crate::ratio::CallOutcome::Denied(by));
        text
    }

    /// [`Self::denied`] for a refusal of the permission judge.
    pub(super) fn refusal(&self, why: Refusal, tool: &str, summary: &str) -> String {
        if why == Refusal::DontAsk {
            self.shared.broker.note_unasked(&self.id, tool, summary);
        }
        let text = refused(why, summary);
        if let Some(run) = self.scheduled_run() {
            run.denied();
        }
        let by = match why {
            Refusal::Rule => DeniedBy::Rule,
            Refusal::Plan | Refusal::DontAsk => DeniedBy::Mode,
            Refusal::Protected | Refusal::Configuration | Refusal::SubagentPush => DeniedBy::Floor,
            Refusal::SecretPath => DeniedBy::Unattended,
        };
        // In plan review the way out of plan mode is a plan the user approves.
        let text = if why == Refusal::Plan && self.workspace.permissions().plan_gate().plan_held() {
            format!(
                "{text} This session needs the user's approval of a plan first: {}",
                if self.can_delegate {
                    "call submit_plan with your plan."
                } else {
                    "report your plan to the agent that started you."
                }
            )
        } else {
            text
        };
        self.denied(by, text)
    }

    /// Notes that a `tool.before` hook blocked the running call.
    pub(super) fn blocked(&self, text: String) -> String {
        *lock(&self.refused_by) = Some(crate::ratio::CallOutcome::Blocked(text.clone()));
        text
    }

    /// Announces a tool call's end and passes its output through; `started` is absent for a
    /// call that never ran (denied, invalid or blocked).
    pub(super) fn tool_finished(
        &self,
        call: &ToolCall,
        tool: &str,
        ok: bool,
        output: String,
        started: Option<Instant>,
    ) -> String {
        self.tool_finished_as(call, tool, ok, false, ToolOutput::unmarked(output), started)
    }

    /// What the model is told when `approval` was not given, naming who refused: a person, the
    /// headless host, or no one, with the comment they left.
    fn denial_text(&self, approval: &Approval) -> String {
        match approval {
            Approval::TimedOut => rejections::UNANSWERED.into(),
            _ if self.shared.headless => rejections::DENIED_HEADLESS.into(),
            Approval::Declined(comment) => with_comment(rejections::DENIED, comment.as_deref()),
            Approval::Allowed | Approval::AllowedUnread => rejections::DENIED.into(),
        }
    }

    /// A call whose approval was not given never ran. The model is told who refused (see
    /// [`Agent::denial_text`]); only a person's own decline is a rejection for escalation (`approval_declined`), never a
    /// program's approval time running out.
    fn denied_approval(&self, call: &ToolCall, tool: &str, approval: &Approval) -> String {
        let text = self.denied(DeniedBy::User, self.denial_text(approval));
        self.shared
            .escalation
            .note_declined(&self.id, tool, &call.function.arguments);
        self.tool_finished_as(
            call,
            tool,
            false,
            matches!(approval, Approval::Declined(_)),
            ToolOutput::unmarked(text),
            None,
        )
    }

    /// [`Self::tool_finished`], saying whether the call ended because a person declined it, with
    /// an output that may be marked authoritative. The model is told of the mark here; a
    /// program's call returns the tool's text alone, and the program's own result has no mark.
    fn tool_finished_as(
        &self,
        call: &ToolCall,
        tool: &str,
        ok: bool,
        declined: bool,
        output: ToolOutput,
        started: Option<Instant>,
    ) -> String {
        self.last_tool_ok.store(ok, Ordering::SeqCst);
        self.note_outcome(&call.id, ok, declined);
        if ok && let Some(fork) = &self.fork {
            fork.note_tool(tool);
        }
        // Escalation's ledger (inert unless the user bound it).
        self.note_tool_ended(ok, declined, started.is_some());
        // An Imperium key in a tool's output is masked before the model, the transcript or
        // any client sees it: only the prefix and last four characters stay.
        let text = match imperium_cloud_client::key::redact(&output.text) {
            std::borrow::Cow::Borrowed(_) => output.text,
            std::borrow::Cow::Owned(masked) => masked,
        };
        let output = if self.program_parent().is_some() {
            text
        } else {
            authority::present(ToolOutput { text, ..output })
        };
        self.emit(SessionEvent::ToolFinished {
            call_id: call.id.clone(),
            ok,
            output: truncate(&output, EVENT_TOOL_CHARS),
            tool: Some(tool.to_string()),
            duration_ms: started.map(|started| millis(started.elapsed())),
        });
        output
    }

    /// A session limited to local files runs no commands: the background commands it started
    /// before the lock are stopped (`command_stop` is refused with the other shell tools).
    pub(super) fn enforce_lock(&self) {
        let workspace = &self.shared.workspace;
        if workspace.profile().local_files_only() && workspace.processes().running() > 0 {
            workspace.processes().stop_all();
        }
    }

    /// Why the agent's permission profile refuses a call to the tool `name`, if it does. The
    /// tool list hides these tools, but a conversation can hold a stale list (the profile
    /// changed, or the model remembers a tool), so every call is checked again here.
    pub(super) fn profile_refusal(&self, name: &str) -> Option<String> {
        let profile = self.shared.workspace.profile();
        if profile.is_unrestricted() {
            return None;
        }
        // With task scopes on these are the agent's own tools, whatever provider shares the name.
        if self.scopes.enabled() && crate::scope_recall::SCOPE_TOOLS.contains(&name) {
            return None;
        }
        if SHELL_TOOLS.contains(&name) {
            return profile.refusal(&ToolSource::Shell);
        }
        if name == ACTIVATE_PLUGIN {
            return profile.refusal(&ToolSource::PluginActivation);
        }
        if let Some(plugin) = self.shared.extensions.plugins.plugin_of(name) {
            return profile.refusal(&ToolSource::Plugin { plugin: &plugin });
        }
        let provider = self.provider_for(name)?;
        match provider.group() {
            ToolGroup::External => {
                let server = provider.server_of(name);
                profile.refusal(&ToolSource::Mcp {
                    server: server.as_deref(),
                })
            }
            ToolGroup::Builtin => profile.refusal(&ToolSource::Provider),
        }
    }

    /// Runs one tool call and returns the text the model sees.
    /// Runs one tool call. When a `tool.before` hook rewrites it, the rewritten call is run
    /// again from the start, through every check the model's own call goes through (the
    /// launcher's tool limits, the agent's permission profile, the tool's own validation, the
    /// permission rules and the safety floor, then approval), and the user is shown both
    /// versions. It stays the same tool: a hook cannot turn a call into another tool's.
    pub(super) async fn run_tool(&mut self, call: &ToolCall) -> String {
        // A program whose call was dropped mid-way (the turn was cancelled) left its state
        // behind; a call that starts afresh ends it.
        self.end_program();
        self.run_call(call).await
    }

    /// [`Agent::run_tool`] without ending a running program: the path of a direct call, which
    /// the calls of a `run_script` program take as well.
    pub(super) async fn run_call(&mut self, call: &ToolCall) -> String {
        // A call through `call_tool` becomes the call it stands for before anything else looks
        // at it, so hooks, refusals, approvals and events all see the inner tool.
        let (effective, proxied) = match self.unwrap_call(call) {
            Ok(unwrapped) => unwrapped,
            Err(error) => {
                return self.tool_finished(
                    call,
                    &call.function.name,
                    false,
                    format!("error: {error}"),
                    None,
                );
            }
        };
        self.call_started.store(false, Ordering::SeqCst);
        self.call_args_failed.store(false, Ordering::SeqCst);
        // A takeover never asks again for what the user declined, nor answers it for them; the
        // task it took over does not either when it is resumed after the hand-back.
        if self.shared.escalation.was_declined(
            &self.id,
            &effective.function.name,
            &effective.function.arguments,
        ) && (self.takeover.is_some() || self.shared.escalation.taken_over(&self.id))
        {
            let text = self.denied(DeniedBy::User, rejections::ALREADY_DENIED.into());
            return self.tool_finished(call, &effective.function.name, false, text, None);
        }
        // The rules on `call_tool` itself; the inner call meets those on its own tool.
        if proxied
            && let Some(denied) = self
                .loader_denied(
                    call,
                    &call.function.name,
                    "call a tool",
                    &call.function.arguments,
                )
                .await
        {
            return denied;
        }
        self.report_call(&effective.function.name, proxied);
        // Boxed: `collect` would hold the call's future twice (see `run_turn_with`).
        let (output, hits) =
            imperium_tools::hits::collect(Box::pin(self.run_effective(&effective))).await;
        self.note_hits(&effective.id, hits);
        // A command may have changed the repository's rules: its allows are read again.
        let ran = self.engine_name(&effective.function.name);
        if matches!(
            ran.as_deref().unwrap_or(&effective.function.name),
            "run_command" | "run_script"
        ) {
            self.workspace.permissions().refresh_repository_allows();
        }
        self.with_schema_advice(&effective, proxied, output)
    }

    /// Runs the call `run_tool` settled on, with the rewrite retry described there.
    async fn run_effective(&mut self, call: &ToolCall) -> String {
        *lock(&self.pending_rewrite) = None;
        *lock(&self.ran_rewritten) = None;
        let output = Box::pin(self.run_tool_once(call)).await;
        let Some(arguments) = lock(&self.pending_rewrite).take() else {
            return output;
        };
        let original = shown(&call.function.arguments);
        self.emit(SessionEvent::Notice {
            message: format!(
                "A hook rewrote the {} call.\nBefore: {original}\nAfter: {}",
                call.function.name,
                shown(&arguments)
            ),
        });
        let mut rewritten = call.clone();
        rewritten.function.arguments = arguments;
        let mark = self.mark_rewritten(original);
        *lock(&self.ran_rewritten) = Some(rewritten.function.arguments.clone());
        let output = Box::pin(self.run_tool_once(&rewritten)).await;
        drop(mark);
        *lock(&self.pending_rewrite) = None;
        format!("{REWRITE_NOTE}{output}")
    }

    /// What `run_tool_once` checks before a call is looked at any further, in this order: a
    /// question's fork may read and search and nothing else (checked here, where a call is
    /// dispatched, so the tool list it was given and its cached prefix stay as they were); a turn
    /// the daemon limits (an initiative review) may use only the tools it lists; a named agent's
    /// tool list; the shell lock and the agent's permission profile; a variant's dropped tools;
    /// and, with loading on, the agent's tools as they are now (the offered list says nothing of
    /// what may be called). Returns the text the model is told when one refuses the call. With
    /// `announce` false it only looks: it neither stops processes under the shell lock nor
    /// reports a dropped tool's call to the watcher (the parallel reads' eligibility check).
    pub(super) fn early_refusal(&self, name: &str, announce: bool) -> Option<String> {
        // A fork may also read back what its source stored: recall writes nothing. With task
        // scopes off the name is an ordinary tool's, which a fork does not have.
        if self.fork.is_some()
            && !(self.scopes.enabled() && name == crate::scope_recall::RECALL_TOOL)
            && let Some(why) = fork::refusal(name)
        {
            return Some(why);
        }
        if let Some(why) = self
            .shared
            .launcher
            .as_ref()
            .and_then(|launcher| launcher.restricted(name))
        {
            return Some(format!("error: {why}"));
        }
        if let Some(why) = self.named_refusal(name) {
            return Some(format!("error: {why}"));
        }
        // The `allowed-tools` of a skill active in this turn.
        if let Some(why) = self.shared.skill_limits.refusal(&self.id, name) {
            return Some(why);
        }
        if announce {
            self.enforce_lock();
        }
        if let Some(why) = self.profile_refusal(name) {
            return Some(format!(
                "This agent's permission profile does not allow this: {why}. {name} was not run."
            ));
        }
        if announce {
            if let Some(why) = self.dropped_refusal(name) {
                return Some(format!("error: {why}"));
            }
        } else if self.is_dropped(name) {
            return Some(format!(
                "error: {name} is not one of your tools; it was not run"
            ));
        }
        if self.reactive() && name != REQUEST_UPDATE && !self.in_universe(name) {
            return Some(format!(
                "error: {name} is not one of your tools; it was not run"
            ));
        }
        None
    }

    /// Why a call is not run for what its text holds, if so: the place of left-out memory in what
    /// it would write ([`crate::hosted::placeholder_refusal`]), or a control character in a file
    /// tool's path, `run_command`'s command, and the command another tool would run (the
    /// preview's server).
    fn control_text_refusal(&self, call: &ToolCall) -> Option<String> {
        let effective = effective_call(call);
        let mapped = self.engine_name(&effective.function.name);
        let name = mapped.as_deref().unwrap_or(&effective.function.name);
        let arguments = &effective.function.arguments;
        // Whatever can write: the file tools, a command, memory, a harness, another's tool.
        let writes = matches!(
            name,
            "write_file"
                | "edit_file"
                | "run_command"
                | "memory_remember"
                | "memory_edit"
                | crate::ratio::WRITE_HARNESS
        ) || self.provider_for(name).is_some();
        if writes && let Some(refusal) = crate::hosted::placeholder_refusal(arguments) {
            return Some(refusal.to_owned());
        }
        let command = match Invocation::parse(name, arguments) {
            Err(error @ ToolError::ControlText(_)) => return Some(format!("error: {error}")),
            Ok(Invocation::RunCommand { command, .. }) => command,
            Err(ToolError::UnknownTool(_)) => {
                let provider = self.provider_for(name)?;
                provider.check(name, arguments).ok()?.command?
            }
            _ => return None,
        };
        let error = self.workspace.check_command_text(&command).err()?;
        Some(format!("error: {error}"))
    }

    pub(super) async fn run_tool_once(&mut self, call: &ToolCall) -> String {
        // A variant's renamed tool is the engine's again before any check looks at the name
        // (the shell lock, a fork's and a launcher's lists, the named agent's tools).
        let engine_call;
        let call = match self.engine_name(&call.function.name) {
            Some(name) => {
                let mut mapped = call.clone();
                mapped.function.name = name;
                engine_call = mapped;
                &engine_call
            }
            None => call,
        };
        let name = call.function.name.as_str();
        let arguments = call.function.arguments.as_str();
        // A call a program made is checked against what programs may call before anything else
        // looks at it, whatever the program's worker said about it (the worker is untrusted).
        if let Some(why) = self.program_refusal(name) {
            return self.tool_finished(call, name, false, format!("error: {why}"), None);
        }
        // The files as they were before the turn are being recorded beside the model call; no
        // tool runs (and so none changes a file) until they are.
        if !self.shared.snapshot_ready().await {
            return self.tool_finished(call, name, false, STOPPED_BEFORE_RUNNING.into(), None);
        }
        // The task's structured report: it changes nothing outside the conversation, so no
        // permission or tool list decides it.
        if let Some(output) = self.answer_report_call(call, name, arguments) {
            return output;
        }
        // The pinned profile's gate narrows ahead of every rule, hook and approval, whoever made
        // the call: the model, a program, a harness or a rewrite.
        if let Some(refusal) = self.gate_refusal(name, arguments) {
            let refusal = self.denied(DeniedBy::Profile, refusal);
            return self.tool_finished(call, name, false, refusal, None);
        }
        // `tool_search` only reads the agent's own tool list, so neither a question's fork nor
        // an initiative review limits it (the tools it leads to are limited when they run).
        if name == TOOL_SEARCH && self.reactive() {
            if let Some(denied) = self
                .loader_denied(call, name, "search for tools", arguments)
                .await
            {
                return denied;
            }
            let Some(started) = self.tool_started(call, name, "search for tools".to_string())
            else {
                return self.tool_finished(call, name, false, WITHDRAWN.into(), None);
            };
            let (ok, output) = match self.tool_search(arguments) {
                Ok(output) => (true, output),
                Err(error) => (false, format!("error: {error}")),
            };
            return self.tool_finished(call, name, ok, output, Some(started));
        }
        if let Some(refusal) = self.early_refusal(name, true) {
            let refusal = self.denied(DeniedBy::Profile, refusal);
            return self.tool_finished(call, name, false, refusal, None);
        }
        // Before the rules, the hooks and an approval; a hook's rewrite comes through here again.
        if let Some(refusal) = self.control_text_refusal(call) {
            return self.tool_finished(call, name, false, refusal, None);
        }
        if name == script::RUN_SCRIPT {
            return self.run_script_call(call, name, arguments).await;
        }
        let tool = match name {
            "update_plan" => AgentTool::UpdatePlan,
            REQUEST_UPDATE if self.may_settle_requests() => AgentTool::RequestUpdate,
            "spawn_agent" if self.can_delegate => AgentTool::SpawnAgent,
            "await_tasks" if self.can_delegate => AgentTool::AwaitTasks,
            "steer_agent" if self.can_delegate => AgentTool::SteerAgent,
            "queue_agent" if self.can_delegate => AgentTool::QueueAgent,
            "list_agents" if self.can_delegate => AgentTool::ListAgents,
            "resume_agent" if self.can_delegate => AgentTool::ResumeAgent,
            "keep_as_knowledge" if self.can_delegate && self.shared.knowledge.enabled() => {
                AgentTool::KeepAsKnowledge
            }
            "ask_agent" if self.shared.knowledge.enabled() => AgentTool::AskAgent,
            "list_knowledge_agents" if self.shared.knowledge.enabled() => {
                AgentTool::ListKnowledgeAgents
            }
            "delegate_chunks" if self.can_delegate => AgentTool::DelegateChunks,
            crate::board::RUN_BOARD if self.can_delegate && self.shared.harness.peer_board > 0 => {
                AgentTool::RunBoard
            }
            crate::board::BOARD_READ if self.shared.agents.board(&self.id).is_some() => {
                AgentTool::BoardRead
            }
            crate::board::BOARD_POST if self.shared.agents.board(&self.id).is_some() => {
                AgentTool::BoardPost
            }
            crate::ratio::WRITE_HARNESS if self.authored().is_some() => AgentTool::WriteHarness,
            crate::ratio::RUN_HARNESS if self.authored().is_some() => AgentTool::RunHarness,
            // Only an agent that is offered them: the engine refuses any other.
            name if candidate_tool(name).is_some()
                && self.tool_universe().0.iter().any(|tool| tool.name == name) =>
            {
                AgentTool::Candidate(candidate_tool(name).unwrap_or_default())
            }
            "ask_user" if self.can_delegate => AgentTool::AskUser,
            crate::plan_review::SUBMIT_PLAN
                if self.can_delegate && self.workspace.permissions().plan_gate().plan_review() =>
            {
                AgentTool::SubmitPlan
            }
            // Always known, so a call without the offer is refused in so many words.
            "run_workflow" => AgentTool::RunWorkflow,
            "request_clarification"
                if self.can_delegate && self.harness_on(self.shared.harness.clarify) =>
            {
                AgentTool::RequestClarification
            }
            "update_state" if self.can_delegate && self.harness_on(self.shared.harness.state) => {
                AgentTool::UpdateState
            }
            LOAD_SKILL if !self.shared.extensions.skills.is_empty() => AgentTool::LoadSkill,
            ACTIVATE_PLUGIN if !self.shared.extensions.plugins.is_empty() => {
                AgentTool::ActivatePlugin
            }
            "context_load" if self.shared.context.is_some() => AgentTool::ContextLoad,
            "start_session" if self.can_delegate && self.shared.launcher.is_some() => {
                AgentTool::StartSession
            }
            "memory_search" if self.shared.memory.is_some() => AgentTool::MemorySearch,
            "memory_read" if self.shared.memory.is_some() => AgentTool::MemoryRead,
            "memory_remember" if self.shared.memory.is_some() && self.can_delegate => {
                AgentTool::MemoryRemember
            }
            "memory_edit" if self.shared.memory.is_some() && self.can_delegate => {
                AgentTool::MemoryEdit
            }
            "memory_forget" if self.shared.memory.is_some() && self.can_delegate => {
                AgentTool::MemoryForget
            }
            crate::scope_recall::RECALL_TOOL if self.scopes.enabled() => AgentTool::RecallScope,
            crate::scope_recall::BEGIN_TASK_TOOL if self.scopes.enabled() => AgentTool::BeginTask,
            crate::scope_recall::END_TASK_TOOL if self.scopes.enabled() => AgentTool::EndTask,
            crate::scope_recall::DONE_WITH_TOOL if self.scopes.enabled() => AgentTool::DoneWith,
            _ => {
                return match self.provider_for(name) {
                    Some(provider) => self.run_provider(provider.as_ref(), call).await,
                    None => self.run_builtin(call).await,
                };
            }
        };
        let summary = match tool {
            AgentTool::UpdatePlan => "update the plan",
            AgentTool::RequestUpdate => "settle a request",
            AgentTool::SpawnAgent => "delegate a task",
            AgentTool::AwaitTasks => "wait for subagents",
            AgentTool::SteerAgent => "steer a subagent",
            AgentTool::QueueAgent => "queue a message for a subagent",
            AgentTool::ListAgents => "list subagents",
            AgentTool::ResumeAgent => "resume a subagent",
            AgentTool::KeepAsKnowledge => "keep a subagent as a knowledge agent",
            AgentTool::AskAgent => "ask a knowledge agent",
            AgentTool::ListKnowledgeAgents => "list knowledge agents",
            AgentTool::DelegateChunks => "split an artefact across subagents",
            AgentTool::RunBoard => "run agents on a shared board",
            AgentTool::BoardRead => "read the shared board",
            AgentTool::BoardPost => "post to the shared board",
            AgentTool::WriteHarness => "store a harness",
            AgentTool::Candidate(_) => "propose a harness change",
            AgentTool::RunHarness => "run a harness",
            AgentTool::AskUser => "ask the user",
            AgentTool::SubmitPlan => "have the user review the plan",
            AgentTool::RequestClarification => "ask the user to clarify",
            AgentTool::UpdateState => "update the session state",
            AgentTool::LoadSkill => "load a skill",
            AgentTool::ActivatePlugin => "activate a plugin",
            AgentTool::ContextLoad => "load workflow context",
            AgentTool::StartSession => "start a session",
            AgentTool::RunWorkflow => "run a workflow",
            AgentTool::MemorySearch => "search memory",
            AgentTool::MemoryRead => "read a memory",
            AgentTool::MemoryRemember => "save a memory",
            AgentTool::MemoryEdit => "edit a memory",
            AgentTool::MemoryForget => "forget a memory",
            AgentTool::RecallScope => "recall finished work",
            AgentTool::BeginTask => "begin a task",
            AgentTool::EndTask => "end a task",
            AgentTool::DoneWith => "declare a sub-goal finished",
        };
        // Deny rules first, in every mode; an ask rule's question comes after the refusals below.
        let kind = tool.kind();
        let by_rule = match self.own_tool_rules(name, kind, summary) {
            Ok(asks) => asks,
            Err(refusal) => return self.tool_finished(call, name, false, refusal, None),
        };
        // Plan mode only reads: starting a session (which would not be in plan mode) or saving
        // a memory changes things.
        let start_allowed = matches!(tool, AgentTool::StartSession)
            && self
                .shared
                .launcher
                .as_ref()
                .is_some_and(|launcher| launcher.allows_start_in_plan_mode());
        if matches!(
            tool,
            AgentTool::StartSession
                | AgentTool::RunWorkflow
                | AgentTool::MemoryRemember
                | AgentTool::MemoryEdit
                | AgentTool::MemoryForget
        ) && (!start_allowed || self.workspace.permissions().plan_gate().plan_held())
            && self.workspace.permissions().mode() == PermissionMode::Plan
        {
            let text = self.refusal(Refusal::Plan, name, summary);
            return self.tool_finished(call, name, false, text, None);
        }
        // A turn the daemon woke from text other people wrote asks before anything that changes
        // state outside the conversation (starting agents and sessions, saving or editing
        // memory, loading plugins), whatever the tool's own policy says. The call is already
        // the effective one (`call_tool` is unwrapped). Planning and state notes stay in the
        // conversation, and the other agent tools only read or wait, so they run.
        // The plan and the state notes are read again at the top of later turns (and after a
        // compaction), where they would be trusted: a turn woken by text other people wrote
        // writes neither, so nothing it plants outlives it. A task's title and summary go to the
        // scope index, which compaction carries on in the same way, and ending a task moves out
        // results an earlier turn gathered: such a turn begins and ends none.
        if self.workspace.permissions().is_capped()
            && matches!(
                tool,
                AgentTool::UpdatePlan
                    | AgentTool::RequestUpdate
                    | AgentTool::UpdateState
                    | AgentTool::BeginTask
                    | AgentTool::EndTask
                    | AgentTool::DoneWith
            )
        {
            return self.tool_finished(
                call,
                name,
                false,
                format!(
                    "error: {name} is not available in a turn woken by review comments, because what it writes is read again in later turns; put it in your reply instead. It was not run."
                ),
                None,
            );
        }
        // An ask rule asks every time, in a capped turn or not: one question for both.
        let capped = self.workspace.permissions().is_capped() && kind != CallKind::Read;
        if capped && self.fork.is_some() {
            return self.tool_finished(call, name, false, fork::ask_refusal(summary), None);
        }
        if capped || by_rule {
            let mut question = summary.to_string();
            if capped {
                question.push_str(" (in a turn woken by review comments)");
            }
            if by_rule {
                question = rule_question(&question, arguments);
            }
            if let Some(denied) = self.own_tool_denied(call, name, &question).await {
                return denied;
            }
        }
        self.rule_approved.store(by_rule, Ordering::SeqCst);
        let Some(started) = self.tool_started(call, name, summary.to_string()) else {
            return self.tool_finished(call, name, false, WITHDRAWN.into(), None);
        };
        let result = match tool {
            AgentTool::UpdatePlan => self.update_plan(arguments),
            AgentTool::RequestUpdate => {
                crate::requests::settle(&self.shared.request_book(), arguments)
            }
            AgentTool::SpawnAgent => self.spawn_agent(arguments).await,
            AgentTool::AwaitTasks => self.await_tasks(arguments).await,
            AgentTool::SteerAgent => self.message_agent(arguments, true),
            AgentTool::QueueAgent => self.message_agent(arguments, false),
            AgentTool::ListAgents => Ok(self.list_agents()),
            AgentTool::ResumeAgent => self.resume_agent(arguments),
            AgentTool::KeepAsKnowledge => self.keep_as_knowledge(arguments),
            AgentTool::AskAgent => self.ask_agent(arguments).await,
            AgentTool::ListKnowledgeAgents => self.list_knowledge_agents(arguments),
            AgentTool::DelegateChunks => self.delegate_chunks(arguments),
            AgentTool::RunBoard => self.run_board(arguments).await,
            AgentTool::BoardRead => self.board_read(arguments),
            AgentTool::BoardPost => self.board_post(arguments),
            AgentTool::WriteHarness => self.write_harness(arguments),
            AgentTool::Candidate(name) => self.candidate(name, arguments),
            AgentTool::RunHarness => self.run_harness(arguments).await,
            AgentTool::AskUser => self.ask_user(arguments).await,
            AgentTool::SubmitPlan => self.submit_plan(arguments).await,
            AgentTool::RequestClarification => self.request_clarification(arguments).await,
            AgentTool::UpdateState => self.update_state(arguments),
            AgentTool::LoadSkill => self.load_skill(arguments),
            AgentTool::ActivatePlugin => self.activate_plugin(arguments).await,
            AgentTool::ContextLoad => self.context_load(arguments),
            AgentTool::StartSession => self.start_session(arguments).await,
            AgentTool::RunWorkflow => self.run_workflow(arguments).await,
            AgentTool::MemorySearch | AgentTool::MemoryRead => {
                self.memory_result(call, name, arguments)
            }
            AgentTool::MemoryRemember => self.memory_remember(arguments).await,
            AgentTool::MemoryEdit => self.memory_edit(arguments).await,
            AgentTool::MemoryForget => self.memory_forget(arguments).await,
            AgentTool::RecallScope => self.recall_scope(arguments),
            AgentTool::BeginTask => self.begin_task(arguments),
            AgentTool::EndTask => self.end_task(arguments),
            AgentTool::DoneWith => self.done_with(arguments),
        };
        let (ok, output) = match result {
            Ok(output) => (true, output),
            Err(error) => (false, format!("error: {error}")),
        };
        self.tool_finished(call, name, ok, output, Some(started))
    }

    /// The checks a built-in call passes before anything of it runs, and the only place they are
    /// made: a call at its turn ([`Self::run_builtin`]), a read run ahead and the read question
    /// an edit's result asks (both through `concurrent_read`) all come here, so a rule added
    /// here holds for all of them. `name` is the call's tool name (a variant's rename undone).
    /// `Ok` holds what the permission judge says of a call nothing refuses (run or ask) and
    /// whether the safety floor made it say so.
    ///
    /// Two things are not here. `tool.before` and `tool.after` hooks run a command, so a call at
    /// its turn runs them and a read ahead is not made where one applies. A harness frame's
    /// verdict is given when the call is dispatched, where the frame may ask; a read ahead takes
    /// only a call the frame allows outright.
    pub(super) fn builtin_check(
        &self,
        name: &str,
        invocation: &Invocation,
        target: &Target,
    ) -> Result<(Decision, bool), Unrun> {
        if let Invocation::MoveFile {
            source,
            destination,
            ..
        } = invocation
        {
            return self.move_check(name, source, destination);
        }
        if let Invocation::MoveText {
            source,
            target,
            copy,
            ..
        } = invocation
        {
            return self.move_text_check(name, source, target, *copy);
        }
        if let Some(why) = self.program_refusal(name) {
            return Err(Unrun::Said(format!("error: {why}")));
        }
        if let Some(run) = self.scheduled_run()
            && invocation.access() == Access::Execute
        {
            run.denied();
            return Err(Unrun::Said(format!("error: {SCHEDULED_NO_COMMANDS}")));
        }
        if let Some(why) = self.early_refusal(name, false) {
            return Err(Unrun::Said(why));
        }
        let tool = invocation.tool_name();
        // An active skill's `allowed-tools` entry with a command or path pattern.
        if let Some(why) = self
            .shared
            .skill_limits
            .call_refusal(&self.id, tool, target)
        {
            return Err(Unrun::Said(why));
        }
        // A write into a read-only mount fails whatever the user would answer, so it is not
        // asked about.
        if invocation.access() == Access::Write
            && let Some(path) = invocation.path()
            && let Err(error @ ToolError::ReadOnly(_)) = self.workspace.resolve_writable(path)
        {
            return Err(Unrun::Said(format!("error: {error}")));
        }
        // Nor is a file tool's path in a workflow pack's folder that its workspace does not open.
        if let Some(why) = self.refused_pack_path(invocation) {
            return Err(Unrun::Said(format!("error: {why}")));
        }
        // A file tool skips any workflow pack file withheld in whole or in part by context_load.
        if invocation.access() == Access::Read
            && let Some(why) = self.withheld(invocation)
        {
            return Err(Unrun::Said(format!("error: {why}")));
        }
        let Judgement {
            decision, floored, ..
        } = self.workspace.permissions().judge(
            self.caller(),
            tool,
            target,
            call_kind(invocation),
            None,
        );
        let decision = if decision == Decision::Refuse(Refusal::DontAsk)
            && !floored
            && self.shared.pre_approved.contains(tool)
        {
            Decision::Run
        } else {
            decision
        };
        if let Decision::Refuse(why) = decision {
            return Err(Unrun::Judged(why));
        }
        Ok((decision, floored))
    }

    pub(super) async fn run_builtin(&self, call: &ToolCall) -> String {
        let finish = |ok: bool, output: String| {
            self.tool_finished(call, &call.function.name, ok, output, None)
        };
        let invocation = match Invocation::parse(&call.function.name, &call.function.arguments) {
            Ok(invocation) => invocation,
            Err(error) => {
                self.call_args_failed.store(true, Ordering::SeqCst);
                return finish(false, format!("error: {error}"));
            }
        };
        let tool = invocation.tool_name();
        let summary = self.annotate(invocation.summary());
        // Hooks see the arguments under the schema's names (`path`), whatever the model wrote.
        let hook_arguments = invocation
            .hook_arguments()
            .unwrap_or_else(|| call.function.arguments.clone());
        let target = self.target_of(&invocation);
        let kind = call_kind(&invocation);
        let (decision, floored) =
            match self.builtin_check(&call.function.name, &invocation, &target) {
                Ok(verdict) => verdict,
                Err(Unrun::Said(why)) => return finish(false, why),
                Err(Unrun::Judged(why)) => {
                    return finish(false, self.refusal(why, &call.function.name, &summary));
                }
            };
        if let Err(why) = self.move_tree_check(&invocation).await {
            return finish(false, why);
        }
        if matches!(decision, Decision::Ask { .. }) && self.fork.is_some() {
            return finish(false, fork::ask_refusal(&summary));
        }
        let mut decision = decision;
        let mut hook_asked = false;
        match self.before_tool(tool, &hook_arguments).await {
            Hooked::Run => {}
            Hooked::Ask => {
                if self.fork.is_some() {
                    return finish(false, fork::ask_refusal(&summary));
                }
                hook_asked = true;
                if matches!(decision, Decision::Run | Decision::Ask { .. }) {
                    decision = Decision::Ask { sticky: false };
                }
            }
            Hooked::Allowed(hook) => {
                let kind = call_kind(&invocation);
                let rule = self
                    .workspace
                    .permissions()
                    .judge(self.caller(), tool, &target, kind, None)
                    .rule;
                if self.hook_lifts(tool, decision, rule, floored, kind, &target, &hook) {
                    decision = Decision::Run;
                }
            }
            Hooked::Blocked(blocked) => return finish(false, self.blocked(blocked)),
            Hooked::Rewrite(new) => {
                *lock(&self.pending_rewrite) = Some(new);
                return String::new();
            }
        }
        if invocation.access() != Access::Read
            && let Some(missing) = self.missing_context()
        {
            return finish(false, missing);
        }
        if let Decision::Ask { sticky } = decision {
            // A read run ahead while the judge let it run is not used once it asks (a rule or
            // the mode changed): it is read again after the approval.
            self.forget_prefetched(&call.id);
            // In auto mode a classifier may settle a call that would ask; what it leaves
            // open (or a floored call) is asked as before, with its reason.
            let gate = if self.id == ROOT_AGENT
                && !self.bridged.load(Ordering::SeqCst)
                && sticky
                && !floored
                && !self.halted()
                && self
                    .shared
                    .permission_envelope
                    .as_ref()
                    .is_some_and(|envelope| envelope.permits(&self.workspace, &invocation, &target))
            {
                self.emit(SessionEvent::Notice {
                    message: format!(
                        "Permission envelope {}:envelope approved {tool}",
                        self.shared.session_id
                    ),
                });
                AutoGate::Allowed
            } else {
                // A move takes a file from one place too: the classifier does not settle it.
                self.auto_gate(
                    decision,
                    floored
                        || matches!(
                            invocation,
                            Invocation::MoveFile { .. } | Invocation::MoveText { .. }
                        ),
                    tool,
                    &target,
                    tool,
                    invocation.access() == Access::Read,
                    &|| builtin_input(&invocation),
                )
                .await
            };
            if gate == AutoGate::Stopped {
                return finish(false, STOPPED_BEFORE_RUNNING.into());
            }
            if let Some(refusal) = self.auto_refusal(&gate, &summary) {
                return finish(false, refusal);
            }
            if gate != AutoGate::Allowed
                && let (approval, _) = self
                    .approve_site(
                        tool,
                        &target,
                        &gate.question(&summary),
                        // No rule saved for `move_file` would stop it asking.
                        if matches!(invocation, Invocation::MoveFile { .. }) {
                            Vec::new()
                        } else {
                            self.workspace.permissions().suggest_rules(tool, &target)
                        },
                        sticky,
                        floored,
                        // The floor's own judgement, on the path as it resolves (`target`), not
                        // as the model spelled it: a write to a project's extension files.
                        // And a command or a write that reaches the Imperium Cloud account
                        // (`imperium cloud login`, `<data>/cloud/`).
                        floored
                            && (matches!(&target, Target::Path { absolute, .. }
                                if imperium_policy::permissions::project_extension_file(absolute))
                                || imperium_policy::permissions::user_only_call(kind, &target)),
                        None,
                        hook_asked,
                    )
                    .await
                && !self.auto_answered(&gate, &approval)
            {
                return self.denied_approval(call, &call.function.name, &approval);
            }
        }
        // What the folder holds may have changed while the question waited.
        if let Err(why) = self.move_tree_check(&invocation).await {
            return finish(false, why);
        }
        if invocation.access() == Access::Execute {
            self.shared.activity.note_command();
        }
        let Some(started) = self.tool_started(call, tool, summary) else {
            return finish(false, WITHDRAWN.into());
        };
        // Asked before the write as well: the file it replaces may be the one withheld.
        let writes = invocation.access() == Access::Write;
        let readable = |agent: &Self| {
            let path = invocation.path();
            writes
                && path.is_some_and(|path| agent.reads_unasked(path))
                // The answer of `move_text` shows lines of the source too.
                && match &invocation {
                    Invocation::MoveText { source, .. } => agent.reads_unasked(source),
                    _ => true,
                }
        };
        let readable_before = readable(self);
        // A read that ran with the others of its step already has its output.
        let (result, started) = if matches!(invocation, Invocation::MoveText { .. }) {
            (self.run_move_text(&invocation).await, started)
        } else {
            self.read_result(call, &invocation, started).await
        };
        let result = self.unless_stopped(&invocation, result);
        let (ok, output) = match result {
            Ok(output) => (true, output),
            Err(error) => (false, format!("error: {error}")),
        };
        // A write answers with what the file holds, and leave to write it is not leave to
        // read it.
        let output = if ok && writes && !(readable_before && readable(self)) {
            imperium_tools::without_content(&output).to_owned()
        } else {
            output
        };
        if ok {
            self.note_seen(&invocation).await;
        }
        // A file is the turn's own edit once the write has succeeded.
        if ok
            && invocation.access() == Access::Write
            && let Some(path) = invocation.path()
            && let Ok(resolved) = self.workspace.resolve_writable(path)
        {
            self.shared
                .activity
                .note_edit(&resolved, self.id != ROOT_AGENT);
        }
        let output = self.after_tool(tool, &hook_arguments, ok, output).await;
        self.tool_finished(call, tool, ok, output, Some(started))
    }

    /// Why the workflow pack file `invocation` names is withheld from this agent's file tools.
    pub(super) fn withheld(&self, invocation: &Invocation) -> Option<String> {
        let index = self.shared.context.as_ref()?;
        let resolved = self.workspace.resolve(invocation.path()?).ok()?;
        index.withheld_file(&self.role, &resolved)
    }

    /// What to say of a path outside the workspace that is in a workflow pack's folder. The call
    /// fails either way; this names the reference that serves the file.
    fn refused_pack_path(&self, invocation: &Invocation) -> Option<String> {
        let index = self.shared.context.as_ref()?;
        let path = invocation.path()?;
        // A remote runtime's paths are not this machine's.
        if self.workspace.runtime().is_some() {
            return None;
        }
        let resolved = if invocation.access() == Access::Write {
            self.workspace.resolve_writable(path)
        } else {
            self.workspace.resolve(path)
        };
        if !matches!(resolved, Err(ToolError::OutsideWorkspace(_))) {
            return None;
        }
        index.refused_pack_path(&self.role, &self.workspace.root().join(path))
    }

    pub(super) fn update_plan(&self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            #[serde(default)]
            goal: String,
            steps: Vec<PlanStep>,
            #[serde(default)]
            assumptions: Vec<String>,
            #[serde(default)]
            open_questions: Vec<String>,
        }
        let args: Args = parse(arguments)?;
        let plan = Plan {
            goal: args.goal,
            steps: args.steps,
            assumptions: args.assumptions,
            open_questions: args.open_questions,
        };
        let done = plan
            .steps
            .iter()
            .filter(|step| step.status == StepStatus::Done)
            .count();
        let summary = format!("plan updated: {done} of {} steps done", plan.steps.len());
        *lock(&self.plan) = Some(plan.clone());
        self.emit(SessionEvent::PlanUpdated { plan });
        Ok(summary)
    }
}

/// Why [`Agent::builtin_check`] stops a built-in call.
pub(super) enum Unrun {
    /// A rule outside the permission judge refuses it, with what the model is told.
    Said(String),
    /// The permission judge refuses it.
    Judged(Refusal),
}

/// What the permission judge is told a built-in call does.
/// What the model is told of a command in a scheduled `auto` run.
const SCHEDULED_NO_COMMANDS: &str = "a scheduled run in auto mode runs no commands";

fn call_kind(invocation: &Invocation) -> CallKind {
    match invocation.access() {
        Access::Read => CallKind::Read,
        Access::Write => CallKind::Edit,
        Access::Execute => CallKind::Execute,
    }
}

/// What the agent is told of a denial: `text`, and the comment that came with it. Who wrote it is
/// not said: it may be the user, the session's creator or the daemon.
fn with_comment(text: &str, comment: Option<&str>) -> String {
    match comment {
        Some(comment) => format!("{text}\nReason given: {comment}"),
        None => text.to_owned(),
    }
}

/// What a call reads when the user answered an earlier one of the same step with a bare No.
pub(super) const DECLINED_BEFORE_RUNNING: &str =
    "The user declined an earlier call and stopped the turn; this one was not run.";

const REQUEST_UPDATE: &str = "request_update";

fn request_update_spec() -> ToolSpec {
    ToolSpec {
        name: REQUEST_UPDATE.into(),
        description: "Settle one of the user's open requests: done with the evidence, active \
                      with the next step, or waiting with the reason. Only the user adds, edits \
                      or drops one."
            .into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "The request, such as r2."},
                "state": {"type": "string", "enum": ["active", "waiting", "done"]},
                "note": {"type": "string", "description": "Evidence, next step or reason."}
            },
            "required": ["id", "state", "note"],
            "additionalProperties": false
        }),
    }
}

/// Tools the agent loop handles itself rather than `imperium-tools`.
pub(super) enum AgentTool {
    UpdatePlan,
    RequestUpdate,
    SpawnAgent,
    AwaitTasks,
    SteerAgent,
    QueueAgent,
    DelegateChunks,
    RunBoard,
    BoardRead,
    BoardPost,
    WriteHarness,
    RunHarness,
    /// One of the five candidate tools, by name.
    Candidate(&'static str),
    AskUser,
    SubmitPlan,
    RequestClarification,
    UpdateState,
    LoadSkill,
    ActivatePlugin,
    MemorySearch,
    MemoryRead,
    MemoryRemember,
    MemoryEdit,
    MemoryForget,
    ContextLoad,
    StartSession,
    RunWorkflow,
    ListAgents,
    ResumeAgent,
    KeepAsKnowledge,
    AskAgent,
    ListKnowledgeAgents,
    RecallScope,
    BeginTask,
    EndTask,
    DoneWith,
}

impl AgentTool {
    /// What a call to the tool does, for the permission rules and a capped turn: it reads, waits,
    /// asks or keeps the agent's own notes ([`CallKind::Read`]), or it changes something outside
    /// the conversation (agents, sessions, plugins, memory), which a capped turn asks about.
    /// None asks by default. Every tool is named, so a new one does not compile without a kind.
    fn kind(&self) -> CallKind {
        match self {
            Self::UpdatePlan
            | Self::RequestUpdate
            | Self::UpdateState
            | Self::BeginTask
            | Self::EndTask
            | Self::DoneWith
            | Self::AwaitTasks
            | Self::ListAgents
            | Self::ListKnowledgeAgents
            | Self::AskUser
            | Self::SubmitPlan
            | Self::RequestClarification
            | Self::LoadSkill
            | Self::ContextLoad
            | Self::MemorySearch
            | Self::MemoryRead
            | Self::RecallScope
            | Self::BoardRead
            | Self::Candidate("harness_knobs" | "candidate_status") => CallKind::Read,
            Self::SpawnAgent
            | Self::SteerAgent
            | Self::QueueAgent
            | Self::ResumeAgent
            | Self::KeepAsKnowledge
            | Self::AskAgent
            | Self::DelegateChunks
            | Self::RunBoard
            | Self::BoardPost
            | Self::WriteHarness
            | Self::Candidate(_)
            | Self::RunHarness
            | Self::ActivatePlugin
            | Self::StartSession
            | Self::RunWorkflow
            | Self::MemoryRemember
            | Self::MemoryEdit
            | Self::MemoryForget => CallKind::Other { asks: false },
        }
    }
}

/// An ask rule's question about a call to one of the agent's own tools: what it does and all it
/// was given, so what is approved is what runs.
pub(super) fn rule_question(summary: &str, arguments: &str) -> String {
    format!("{summary}: {arguments}")
}

/// What a file tool's call changes, from the parsed call: the content it writes, or the text it
/// replaces. `None` for a call that changes no file. JSON keeps it on one line, but escapes only
/// the control characters below U+0020: show it through [`escaped_json`].
fn file_change(invocation: &Invocation) -> Option<serde_json::Value> {
    match invocation {
        Invocation::WriteFile { content, .. } => Some(json!({ "content": content })),
        Invocation::EditFile {
            old_string,
            new_string,
            replace_all,
            ..
        } => Some(json!({
            "old_string": old_string,
            "new_string": new_string,
            "replace_all": replace_all,
        })),
        _ => None,
    }
}

/// `text` with each character that `unsafe_to_show` names written as `\uXXXX` (two of them for one
/// above U+FFFF), so a terminal or an app shows the character instead of obeying it.
pub(super) fn escaped(text: &str, unsafe_to_show: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if unsafe_to_show(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The text of a JSON value with every control character and every character that hides or
/// reorders text escaped. JSON on one line stays valid and keeps its meaning.
fn escaped_json(text: &str) -> String {
    escaped(text, |c| c.is_control() || hidden(c))
}

/// What a call a hook rewrote starts its result with.
pub(super) const REWRITE_NOTE: &str = "(A hook rewrote this call's arguments before it ran.)\n";

/// What a `tool.before` hook decided about a call.
pub(super) enum Hooked {
    Run,
    /// Blocked; the message for the model.
    Blocked(String),
    /// Rewritten: the new arguments, to be checked as a new call.
    Rewrite(String),
    /// A hook asked for the user to be asked.
    Ask,
    /// An approved hook explicitly allowed the call; which one.
    Allowed(String),
}

/// Arguments or a message as shown to the user when a hook rewrote it.
pub(crate) fn shown(text: &str) -> String {
    truncate(text, 1_000)
}

pub(super) fn tool_input(arguments: &str) -> serde_json::Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| arguments.into())
}

pub(super) fn manifest_event(manifest: &LoadManifest) -> SessionEvent {
    SessionEvent::ContextManifest {
        role: manifest.role.clone(),
        items: manifest
            .items
            .iter()
            .map(|item| ContextItem {
                reference: item.reference.clone(),
                reason: item.reason.clone(),
                required: item.required,
                tokens: item.tokens,
            })
            .collect(),
        documentation: manifest
            .documentation
            .iter()
            .map(|pointer| ContextPointer {
                reference: pointer.reference.clone(),
                reason: pointer.reason.clone(),
                summary: pointer.summary.clone(),
            })
            .collect(),
    }
}

/// What a call that auto mode did not get to decide reports when the session was stopped.
/// The tools outside the file and command tools that only read or plan and run no other
/// tool: a frame's mode lets them run, and a narrowed frame does not refuse them as unchecked.
/// `context_load` is not one: it reads project files, which a frame's folders could not
/// confine. Nor is `recall_scope`: it hands back what the agent read or ran outside the frame,
/// which the frame's mode, rules or folders might have refused, so every narrowed frame refuses
/// it. None of them may be in [`FAN_OUT`].
const HARNESS_READS: &[&str] = &[
    "update_plan",
    "list_agents",
    "await_tasks",
    "load_skill",
    "tool_search",
    "memory_search",
    "memory_read",
    crate::turn_changes::TOOL,
    crate::scope_recall::BEGIN_TASK_TOOL,
    crate::scope_recall::END_TASK_TOOL,
    crate::scope_recall::DONE_WITH_TOOL,
];

/// The tools that run other tools (a program's calls, a subagent's, the wrapped call), or
/// start agents that do: a frame narrower than the session in its tool set, or with a mode of its
/// own, refuses them, as their calls would not be checked against it. For the mode, `call_tool`
/// counts as the call it wraps ([`Agent::fans_out`]).
const FAN_OUT: &[&str] = &[
    script::RUN_SCRIPT,
    crate::agent::catalog::CALL_TOOL,
    "spawn_agent",
    "steer_agent",
    "queue_agent",
    "resume_agent",
    "delegate_chunks",
    crate::board::RUN_BOARD,
    // Its frames are not the program's: they are held to the contained tier instead.
    crate::ratio::RUN_HARNESS,
    "ask_agent",
    "keep_as_knowledge",
    "start_session",
    "run_workflow",
    ACTIVATE_PLUGIN,
    // They add or remove MCP servers, whose tools the frame never listed.
    "install_extension",
    "uninstall_extension",
];

/// What a harness call is told when it was withdrawn before it ran.
pub(super) const WITHDRAWN: &str = "The call was withdrawn before it ran, so it did not run.";

pub(super) const STOPPED_BEFORE_RUNNING: &str =
    "The session was stopped before this call ran, so it did not run.";

/// What the model is told when a permission rule refuses a call.
pub(super) fn denied_by_rule(summary: &str) -> String {
    format!(
        "A permission rule denies this action ({summary}). Do not retry it; find another way or \
         ask the user to change the rule."
    )
}

/// What the model is told about a call refused without asking.
pub(super) fn refused(why: Refusal, summary: &str) -> String {
    match why {
        Refusal::Rule => denied_by_rule(summary),
        Refusal::Protected => format!(
            "{summary} was refused: it changes something only the user may change (a permission, the isolation tier, a hook, an MCP server, the trusted projects or another setting that widens what agents may do). Ask the user to do it themselves, with `imperium config set` from their own terminal."
        ),
        Refusal::Configuration => format!(
            "{summary} was not run: {}.",
            imperium_policy::permissions::REFUSED_WRITE_ADVICE
        ),
        Refusal::SubagentPush => format!(
            "{summary} was refused: only the root agent pushes. Commit your work in your \
             worktree and report the commit to the agent that started you; it publishes. Do \
             not retry the push in another form. (The user can let subagents ask first with \
             `permissions.subagent_push = \"ask\"`.)"
        ),
        Refusal::SecretPath => format!(
            "{summary} was refused: the command names, or may name, a path the user keeps secret \
             (`ratio.secret_paths`), which asks the user every time, and nobody attends this \
             session. Do the task without that file, and say in your report what it needs."
        ),
        Refusal::DontAsk => format!(
            "{summary} was not run: it would ask the user, and this session never asks \
             (`dont_ask`). Do the task without it, and say in your report what it needs."
        ),
        Refusal::Plan => format!(
            "The session is in plan mode, which only reads: {summary} was not run. Read and \
             search what you need, then present your plan; the user switches the mode when \
             they want it carried out."
        ),
    }
}

/// A rule as the protocol carries it.
pub(super) fn wire_rule(rule: PermissionRule) -> imperium_protocol::permissions::PermissionRule {
    use imperium_protocol::permissions::RuleAction as Wire;
    imperium_protocol::permissions::PermissionRule {
        tool: rule.tool,
        pattern: rule.pattern,
        action: match rule.action {
            RuleAction::Allow => Wire::Allow,
            RuleAction::Ask => Wire::Ask,
            RuleAction::Deny => Wire::Deny,
        },
    }
}

/// A provider's event as the session reports it; `None` for kinds it does not report.
pub(super) fn tool_event(event: ToolEvent) -> Option<SessionEvent> {
    Some(match event {
        ToolEvent::BrowserHandoff { reason } => SessionEvent::BrowserHandoff { reason },
        ToolEvent::BrowserControl { user } => SessionEvent::BrowserControl { user },
        ToolEvent::Notice { message } => SessionEvent::Notice { message },
        ToolEvent::MediaCreated { path, kind, prompt } => {
            SessionEvent::MediaCreated { path, kind, prompt }
        }
        ToolEvent::BrowserView {
            url,
            title,
            screenshot,
            tab,
            tabs,
        } => SessionEvent::BrowserView {
            url,
            title,
            screenshot,
            tab: Some(tab),
            tabs: tabs
                .into_iter()
                .map(|tab| imperium_protocol::methods::BrowserTab {
                    id: tab.id,
                    url: tab.url,
                    title: tab.title,
                    active: tab.active,
                })
                .collect(),
        },
        ToolEvent::PreviewChanged { url, command } => SessionEvent::PreviewChanged { url, command },
        _ => return None,
    })
}

/// Keeps the tools `allowed` names, with the category of each one kept in step.
pub(super) fn narrow_tools(
    tools: Vec<ToolSpec>,
    categories: Vec<Category>,
    allowed: &[String],
) -> (Vec<ToolSpec>, Vec<Category>) {
    tools
        .into_iter()
        .zip(categories)
        .filter(|(tool, _)| allowed.contains(&tool.name))
        .unzip()
}

/// `payload` with `agent_id` and `agent_type` when `id` is a subagent's; the main agent's hooks
/// get neither, as in Claude Code.
fn with_agent_fields(
    mut payload: serde_json::Value,
    id: &str,
    named: Option<&str>,
) -> serde_json::Value {
    if id != ROOT_AGENT
        && let Some(object) = payload.as_object_mut()
    {
        object.insert("agent_id".into(), id.into());
        object.insert(
            "agent_type".into(),
            named.unwrap_or("general-purpose").into(),
        );
    }
    payload
}

/// [`Agent::subagent_stop_payload`] for the subagent `id`.
fn stop_payload(
    session_id: &str,
    id: &str,
    named: Option<&str>,
    ok: bool,
    report: &str,
) -> serde_json::Value {
    let mut payload = with_agent_fields(
        json!({
            "session_id": session_id,
            "stop_hook_active": false,
            "last_assistant_message": report,
            "task_id": id,
            "ok": ok,
            "report": report,
        }),
        id,
        named,
    );
    if let Some(object) = payload.as_object_mut() {
        object
            .entry("agent_id")
            .or_insert_with(|| id.to_string().into());
    }
    payload
}

/// The references of `required` that are not in `loaded`, in order and once each.
/// A loaded reference as the model reads it, from `context_load` or served inline.
fn loaded_block(reference: &str, text: &str) -> String {
    // A file cannot close its block or open another in it.
    let text = imperium_api::framing::escape_wrapper_tag(text, "loaded");
    format!("<loaded reference=\"{reference}\">\n{text}\n</loaded>\n")
}

pub(super) fn still_unloaded<'a>(
    required: impl Iterator<Item = &'a str>,
    loaded: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for reference in required {
        if !loaded.contains(reference) && !out.iter().any(|seen| seen == reference) {
            out.push(reference.to_string());
        }
    }
    out
}

impl Agent {
    /// `submit_plan`: waits, with no timeout, for the user to answer. Only their approval opens
    /// the gate: a stop or a cancelled turn takes the review back with writes still refused.
    async fn submit_plan(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(serde::Deserialize)]
        struct Args {
            plan: String,
        }
        let Args { plan } = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
        if plan.trim().is_empty() {
            return Err("the plan is empty".into());
        }
        if !self.workspace.permissions().plan_gate().plan_held() {
            return Ok("A plan is already approved for this turn. Carry it out.".into());
        }
        let shared = Arc::clone(&self.shared);
        // Request ids are one sequence with the permission requests'.
        let request_id = shared.broker.next_request_id();
        let mut answer = shared.plan_reviews.register(request_id);
        let mut stop = shared.controls.stop_signal();
        // A call dropped while it waits (a script's wall clock) still withdraws the card.
        let withdraw = WithdrawReview {
            shared: Arc::clone(&shared),
            agent_id: self.id.clone(),
            request_id,
        };
        self.emit(SessionEvent::PlanReviewRequested {
            request_id,
            plan: truncate(&plan, crate::plan_review::PLAN_CHARS),
        });
        let answered = tokio::select! {
            biased;
            () = self.cancelled() => None,
            Ok(_) = stop.wait_for(|stopped| *stopped) => None,
            answer = &mut answer => answer.ok(),
        };
        drop(withdraw);
        let Some(answer) = answered else {
            return Err("the review ended without an answer: nothing was approved".into());
        };
        if answer.approved {
            self.workspace.permissions().plan_gate().approve_plan();
        }
        Ok(answer.reply())
    }
}

/// Takes a plan review back and says so, however the wait for it ends.
struct WithdrawReview {
    shared: Arc<crate::session::Shared>,
    agent_id: String,
    request_id: u64,
}

impl Drop for WithdrawReview {
    fn drop(&mut self) {
        let request_id = self.request_id;
        self.shared.plan_reviews.cancel(request_id);
        let resolved = SessionEvent::PlanReviewResolved { request_id };
        self.shared.emitter.emit(&self.agent_id, resolved);
    }
}

fn unattended_site(pattern: &str) -> String {
    format!("error: {pattern} has no site grant and no one can be asked in this session")
}

/// A step that is approved afresh each time does not run where no one can be asked.
fn unattended_fresh(summary: &str) -> String {
    format!("error: {summary} asks every time and no one can be asked in this session")
}

fn site_question(site: Option<&str>, summary: &str) -> String {
    match site {
        Some(site) => format!("use the site {site}: {summary}"),
        None => summary.to_string(),
    }
}

fn site_ask(pattern: String) -> BrowserSiteAsk {
    BrowserSiteAsk {
        pattern,
        choices: vec![
            BrowserSiteChoice::AllowOnce,
            BrowserSiteChoice::Always,
            BrowserSiteChoice::DenyOnce,
            BrowserSiteChoice::Never,
        ],
    }
}

/// Tells the provider what was answered about a site. A plain no stores nothing.
fn answer_site(
    provider: &dyn ToolProvider,
    pattern: &str,
    approval: &Approval,
    choice: Option<BrowserSiteChoice>,
) {
    let answer = match (approval, choice) {
        (Approval::Allowed, Some(BrowserSiteChoice::Always)) => SiteAnswer::Always,
        (Approval::Allowed | Approval::AllowedUnread, _) => SiteAnswer::AllowOnce,
        (Approval::Declined(_), Some(BrowserSiteChoice::Never)) => SiteAnswer::Never,
        _ => return,
    };
    provider.site_answered(pattern, answer);
}

#[cfg(test)]
mod media_notice_tests {
    use super::*;

    #[test]
    fn a_tools_waiting_status_reaches_the_sessions_events() {
        let message = "waiting for the local models".to_string();
        let event = tool_event(ToolEvent::Notice {
            message: message.clone(),
        });
        assert!(matches!(event, Some(SessionEvent::Notice { message: m }) if m == message));
    }
}

#[cfg(test)]
mod gate_tests {
    use std::collections::HashSet;

    use super::still_unloaded;

    fn loaded(references: &[&str]) -> HashSet<String> {
        references.iter().map(|r| r.to_string()).collect()
    }

    #[test]
    fn a_fresh_session_gates_on_every_required_reference() {
        let out = still_unloaded(["a", "b"].into_iter(), &loaded(&[]));
        assert_eq!(out, ["a", "b"]);
    }

    #[test]
    fn what_was_loaded_no_longer_gates() {
        assert!(still_unloaded(["a", "b"].into_iter(), &loaded(&["a", "b"])).is_empty());
    }

    #[test]
    fn a_partly_loaded_manifest_gates_on_the_rest() {
        assert_eq!(
            still_unloaded(["a", "b", "c"].into_iter(), &loaded(&["b"])),
            ["a", "c"]
        );
    }

    #[test]
    fn a_new_required_reference_on_a_later_turn_still_gates() {
        // Turn one loaded `a`; turn two's manifest adds `d`.
        assert_eq!(
            still_unloaded(["a", "d"].into_iter(), &loaded(&["a"])),
            ["d"]
        );
    }

    #[test]
    fn a_reference_listed_twice_is_asked_for_once() {
        assert_eq!(still_unloaded(["a", "a"].into_iter(), &loaded(&[])), ["a"]);
    }
}

#[cfg(test)]
mod scope_lists_tests {
    use super::{FAN_OUT, HARNESS_READS};

    /// A tool a narrowed frame lets through as read-only never runs other tools.
    #[test]
    fn no_harness_read_fans_out() {
        for tool in HARNESS_READS {
            assert!(!FAN_OUT.contains(tool), "{tool}");
        }
    }
}

#[cfg(test)]
mod hook_payload_tests {
    use super::*;

    #[test]
    fn a_subagents_tool_event_carries_agent_id_and_type_and_the_main_agents_does_not() {
        let base = json!({"tool_input": {"command": "ls"}});
        let sub = with_agent_fields(base.clone(), "t7", None);
        assert_eq!(sub["agent_id"], "t7");
        assert_eq!(sub["agent_type"], "general-purpose");
        assert_eq!(sub["tool_input"]["command"], "ls");
        let named = with_agent_fields(base.clone(), "t8", Some("reviewer"));
        assert_eq!(named["agent_type"], "reviewer");
        let root = with_agent_fields(base.clone(), ROOT_AGENT, None);
        assert_eq!(root, base);
        assert!(root.get("agent_id").is_none());
    }

    #[test]
    fn a_subagent_stop_payload_has_each_documented_field() {
        let payload = stop_payload("s1", "t7", Some("reviewer"), true, "all done");
        let mut keys: Vec<&str> = payload
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        // `cwd` and `hook_event_name` are added by the hook runner, not here.
        let mut documented: Vec<&str> = imperium_extensions::hooks::SUBAGENT_STOP_FIELDS
            .iter()
            .copied()
            .filter(|field| !matches!(*field, "cwd" | "hook_event_name"))
            .collect();
        documented.sort_unstable();
        assert_eq!(keys, documented);
        assert_eq!(payload["agent_id"], "t7");
        assert_eq!(payload["agent_type"], "reviewer");
        assert_eq!(payload["last_assistant_message"], "all done");
        assert_eq!(payload["stop_hook_active"], false);
        assert_eq!(payload["session_id"], "s1");
    }
}
