//! The agent's side of tool loading: the offered list, the loaded set and `tool_search`.

use serde_json::Value;

use super::*;

/// What `tool_search` takes: `names` may be one name or a list.
#[derive(Deserialize)]
struct SearchArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    names: Option<OneOrMany>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl Agent {
    /// Whether this agent's tool list is the file and command tools with the two loader
    /// tools, which the setting and the model decide at each turn (`auto` is on for a model
    /// that runs on this machine with a small context). A named agent whose file lists its tools is offered exactly
    /// those, and a single-call agent has no tools.
    pub(in crate::agent) fn loading_mode(&self) -> bool {
        !self.single_call
            && !self
                .named
                .as_ref()
                .is_some_and(|named| named.tools.is_some())
            && match self.shared.harness.tool_loading {
                HarnessMode::On => true,
                HarnessMode::Off => false,
                HarnessMode::Auto => self.model.local && self.small_context(),
            }
    }

    /// Whether this agent is required to load only the short core of the workflow's rules
    /// (`harness.workflow_core`), which the setting and the model decide as they do tool loading.
    pub(in crate::agent) fn core_rules(&self) -> bool {
        match self.shared.harness.workflow_core {
            HarnessMode::On => true,
            HarnessMode::Off => false,
            HarnessMode::Auto => self.model.local && self.small_context(),
        }
    }

    /// Whether the agent's model has a small context ([`is_small_context`]). Decided once for
    /// each model the agent has, so a window the runtime plans anew, or a server's refusal that
    /// reports a smaller one, does not change the tool list in the middle of a session.
    fn small_context(&self) -> bool {
        let mut decided = lock(&self.small_context);
        if let Some((model, small)) = decided.as_ref()
            && *model == self.model.spec
        {
            return *small;
        }
        let small = is_small_context(self.known_window(&self.model));
        *decided = Some((self.model.spec.clone(), small));
        small
    }

    /// Whether the agent is offered the loader list now: the mode is on, and its catalog of
    /// deferred tools is big enough that a loader saves something (decided once, when the
    /// agent first needs to know). A question's fork follows its source and skips that check.
    pub(in crate::agent) fn reactive(&self) -> bool {
        if !self.loading_mode() {
            return false;
        }
        if self.fork.is_some() {
            return true;
        }
        *self.loader_worth.get_or_init(|| {
            let (specs, _) = self.build_universe(false);
            self.deferred_of(&specs).len() >= MIN_DEFERRED
        })
    }

    /// The loader sentence for the system prompt: empty unless the agent is offered the loader.
    pub(in crate::agent) fn loader_prompt(&self) -> String {
        if self.reactive() {
            LOADER_SENTENCE.to_string()
        } else {
            String::new()
        }
    }

    /// Whether `activate_plugin` stays offered for the whole session: it is when the agent
    /// could activate a plugin at the start. Without this it would leave the list after the
    /// last activation and change it.
    pub(in crate::agent) fn plugin_loader(&self) -> bool {
        *self.plugin_loader.get_or_init(|| {
            let profile = self.shared.workspace.profile();
            let lazy = &self.shared.extensions.plugins;
            lazy.plugins()
                .iter()
                .any(|plugin| !lazy.is_active(&plugin.name) && profile.allows_plugin(&plugin.name))
        })
    }

    /// The tools offered to the model: today's full list with loading off; with it on, the
    /// core tools in their usual order, then `tool_search` and `call_tool`, then each tool
    /// this agent has loaded, in the order it first loaded them, so the list only grows.
    pub(in crate::agent) fn tool_offered(&self) -> (Vec<ToolSpec>, Vec<Category>) {
        if !self.reactive() {
            return self.tool_universe();
        }
        // Decided now, at the first list, before any plugin is active.
        self.plugin_loader();
        let (specs, groups) = self.tool_universe();
        // Taken from the universe, so a tool the profile, a rule or a server took away is
        // not offered; a call is checked again when it runs.
        let appended: Vec<(ToolSpec, Category)> = lock(&self.appended_tools)
            .iter()
            .filter(|name| !self.core_here(name))
            .filter_map(|name| {
                let index = specs.iter().position(|spec| &spec.name == name)?;
                Some((specs[index].clone(), *groups.get(index)?))
            })
            .collect();
        let (mut specs, mut groups) = narrow_tools(specs, groups, &self.core_list());
        specs.push(self.tool_search_spec());
        specs.push(call_tool_spec());
        groups.extend([Category::ToolsBuiltin, Category::ToolsBuiltin]);
        for (spec, group) in appended {
            specs.push(spec);
            groups.push(group);
        }
        (specs, groups)
    }

    /// `tool_search`, its description fixed when the session starts: the index of the tools
    /// deferred then. Tools that appear later are found by searching, not listed here.
    fn tool_search_spec(&self) -> ToolSpec {
        let description = self.search_text.get_or_init(|| {
            let (specs, groups) = self.build_universe(false);
            let renames = self.tool_renames();
            let mut builtin = Vec::new();
            let mut outside = Vec::new();
            for (spec, group) in specs.iter().zip(&groups) {
                if self.core_here(&spec.name) {
                    continue;
                }
                let name = self.shown_name(&spec.name);
                if *group == Category::ToolsBuiltin {
                    let description = match &renames {
                        Some(renames) => renames.show_spec(spec).description,
                        None => spec.description.clone(),
                    };
                    builtin.push((name, description));
                } else {
                    outside.push(name);
                }
            }
            tool_search_spec(&builtin, &outside).description
        });
        ToolSpec {
            name: TOOL_SEARCH.into(),
            description: description.clone(),
            parameters: contract::tool_search().parameters,
        }
    }

    /// The tool of the agent's universe called `name`, as it is now.
    fn universe_spec(&self, name: &str) -> Option<ToolSpec> {
        self.tool_universe()
            .0
            .into_iter()
            .find(|spec| spec.name == name)
    }

    /// The labelled parts of a `tool_search` result, by the source of each tool as it is now.
    pub(in crate::agent) fn search_result_spans(&self, output: &str) -> Option<Spans> {
        let (specs, categories) = self.tool_universe();
        search_spans(output, |name| {
            specs
                .iter()
                .position(|spec| spec.name == name)
                .and_then(|index| categories.get(index).copied())
                .unwrap_or(Category::ToolsBuiltin)
        })
    }

    /// Whether `name` is one of the agent's tools as it is now (the universe is worked out
    /// again for each call, so a plugin another agent activated is reachable at once).
    pub(in crate::agent) fn in_universe(&self, name: &str) -> bool {
        self.universe_spec(name).is_some()
    }

    /// Runs `tool_search`: tools of the universe, found by exact name or by words.
    pub(in crate::agent) fn tool_search(&self, arguments: &str) -> Result<String, String> {
        let args: SearchArgs = parse(arguments)?;
        let names = match args.names {
            Some(OneOrMany::One(name)) => vec![name],
            Some(OneOrMany::Many(names)) => names,
            None => Vec::new(),
        };
        let (specs, _) = self.tool_universe();
        let catalog = self.deferred_of(&specs);
        let query = args.query.as_deref().unwrap_or("");
        // A query is ranked over the names and descriptions the model reads (a variant's), and
        // the result is mapped back to the engine's.
        let found = match self.tool_renames() {
            Some(renames) if names.is_empty() => {
                let shown: Vec<ToolSpec> =
                    specs.iter().map(|spec| renames.show_spec(spec)).collect();
                unshow(search(&shown, &catalog, query, &names), &specs, renames)
            }
            _ => search(&specs, &catalog, query, &names),
        };
        let fresh = self.note_loaded(&found.shown, ToolLoadVia::Search);
        self.report_search(&fresh);
        Ok(found.render())
    }

    /// Turns a `call_tool` call into the call it stands for: the inner tool's name and
    /// arguments with the outer call's id, so the checks, hooks, approvals and events that
    /// follow see the inner tool. Any other call is returned as it is. The flag says whether
    /// the call came through `call_tool`. A name a harness's frame did not check as the tool it
    /// stands for is refused ([`Agent::check_frame_name`]).
    pub(in crate::agent) fn unwrap_call(
        &self,
        call: &ToolCall,
    ) -> Result<(ToolCall, bool), String> {
        if call.function.name != CALL_TOOL || !self.reactive() {
            self.check_frame_name(&call.function.name)?;
            return Ok((call.clone(), false));
        }
        #[derive(Deserialize)]
        struct Args {
            name: String,
            #[serde(default)]
            arguments: Value,
        }
        let args: Args = parse(&call.function.arguments)?;
        let name = args.name.trim().to_string();
        if name.is_empty() {
            return Err("name must be the name of a tool".into());
        }
        if name == CALL_TOOL || name == TOOL_SEARCH {
            return Err(format!(
                "call_tool does not run {name}; call {name} directly"
            ));
        }
        self.check_frame_name(&name)?;
        let arguments = inner_arguments(args.arguments);
        let mut inner = call.clone();
        inner.function.name = name;
        inner.function.arguments = arguments;
        Ok((inner, true))
    }

    /// Records the tools whose parameters the model has seen or that it ran through
    /// `call_tool`, once each, and reports them.
    pub(in crate::agent) fn note_loaded(&self, names: &[String], via: ToolLoadVia) -> Vec<String> {
        let mut loaded = lock(&self.loaded_tools);
        let mut reported = lock(&self.reported_tools);
        let mut fresh: Vec<String> = Vec::new();
        for name in names {
            if reported.insert(name.clone()) {
                fresh.push(name.clone());
            }
            // The set is kept oldest use first, so a tool used again moves to the end.
            loaded.retain(|known| known != name);
            loaded.push(name.clone());
        }
        drop(loaded);
        drop(reported);
        self.append_tools(names);
        lock(&self.schema_seen).extend(names.iter().cloned());
        if !fresh.is_empty() {
            self.emit(SessionEvent::ToolsLoaded {
                names: fresh.clone(),
                via,
            });
        }
        fresh
    }

    /// Puts `names` at the end of the tool list, each once and for the rest of the session.
    fn append_tools(&self, names: &[String]) {
        let mut appended = lock(&self.appended_tools);
        for name in names {
            if !appended.contains(name) {
                appended.push(name.clone());
            }
        }
    }

    /// Adds names the model has seen (an activated plugin's tools, a parent's loaded tools, a
    /// resumed session's) to the loaded set without a report or a claim that their parameters
    /// were seen.
    pub(in crate::agent) fn add_loaded(&self, names: impl IntoIterator<Item = String>) {
        let mut loaded = lock(&self.loaded_tools);
        for name in names {
            if !loaded.contains(&name) {
                loaded.push(name);
            }
        }
    }

    /// The loaded set, oldest use first.
    pub(in crate::agent) fn loaded_names(&self) -> Vec<String> {
        lock(&self.loaded_tools).clone()
    }

    /// A compaction removed the earlier `tool_search` results: parameters are advised again.
    pub(in crate::agent) fn forget_schemas(&self) {
        lock(&self.schema_seen).clear();
    }

    /// Takes the loaded set a resumed agent had: its journalled `tools_loaded` events, the
    /// tools it called in `messages`, and the tools of the plugins it activated, less the names
    /// that are no longer among its tools.
    pub(crate) fn rebuild_loaded(&self, history: &[AgentEvent], messages: &[ChatMessage]) {
        let (specs, _) = self.build_universe(false);
        let exists = |name: &str| specs.iter().any(|spec| spec.name == name);
        self.append_tools(&replay_appended(history, &self.id, exists));
        self.add_loaded(replay_loaded(history, &self.id, messages, exists));
    }

    /// Starts the loaded set from the delegating agent's: those of its tools this agent has too.
    pub(in crate::agent) fn inherit_loaded(&self, parent: &[String]) {
        let (specs, _) = self.build_universe(false);
        self.add_loaded(inherited(parent, |name| {
            specs.iter().any(|spec| spec.name == name)
        }));
    }

    /// The `<loaded-tools>` block appended to a compaction's summary: the loaded tools still
    /// among this agent's, most recently used first. Empty unless loading is on.
    pub(in crate::agent) fn loaded_tools_block(&self) -> String {
        if !self.reactive() {
            return String::new();
        }
        let loaded = self.loaded_names();
        let (specs, groups) = self.tool_universe();
        let entries: Vec<(&ToolSpec, Category)> = loaded
            .iter()
            .rev()
            .filter_map(|name| {
                let index = specs.iter().position(|spec| &spec.name == name)?;
                Some((&specs[index], groups.get(index).copied()?))
            })
            .collect();
        loaded_block(&entries)
    }

    /// What follows a call's result: the tool is noted as loaded when it ran through
    /// `call_tool`, and a call to a deferred tool (through `call_tool` or by name) that failed
    /// gets the tool's parameters appended, since the model may only have guessed them. The
    /// tool's own parser judged the arguments, as for a direct call.
    pub(in crate::agent) fn with_schema_advice(
        &self,
        call: &ToolCall,
        proxied: bool,
        output: String,
    ) -> String {
        let name = call.function.name.as_str();
        if !self.reactive() || name == TOOL_SEARCH || (!proxied && self.core_here(name)) {
            return output;
        }
        let Some(spec) = self.universe_spec(name) else {
            return output;
        };
        // Only a call that got past the refusals (it started, or its arguments were judged and
        // rejected) says anything about the tool: a launcher, fork, profile, rule, hook or
        // approval refusal says nothing about its parameters.
        let reached = self.call_started.load(Ordering::SeqCst)
            || self.call_args_failed.load(Ordering::SeqCst);
        if !reached {
            return output;
        }
        // The parameters are told at most once per tool and agent until a compaction removes
        // them: `schema_seen` holds the tools whose parameters the model has seen (searched,
        // called, or already advised).
        // A call a program made is told the parameters on every failure, and nothing is
        // recorded: the model never read the text, so it has not seen them (code mode).
        let from_program = self.in_program();
        let seen = lock(&self.schema_seen).contains(&spec.name) && !from_program;
        let failed = !self.last_tool_ok.load(Ordering::SeqCst);
        if !from_program && (proxied || (failed && !seen)) {
            self.note_loaded(std::slice::from_ref(&spec.name), ToolLoadVia::Call);
        }
        if !failed || seen {
            return output;
        }
        format!(
            "{output}\n\nThe parameters of {name}, to check the arguments against: {}",
            spec.parameters
        )
    }
}
