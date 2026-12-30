use crate::agent::*;

use super::harness::{SpawnBudget, SubHarness};
use super::hooked::Routed;
use super::remote::{Package, Profile, Runs, runs_there};
use super::retry::{Retry, claude_alias_tier, named_agent, parse_file_tier, task_request};

impl Agent {
    /// Moves a local model's calls to a pool worker when one was named or placement is
    /// automatic: the worker's name, and why the calls stayed here when they did.
    fn place_in_pool(
        &self,
        model: &mut ResolvedModel,
        pin: Option<&str>,
        writes: bool,
        confined: Option<Location>,
    ) -> (Option<String>, Option<String>) {
        let stays = |why: &str| {
            let note = pin.map(|_| format!("runs on this computer: {why}"));
            (None, note)
        };
        if pin == Some("here") {
            return (None, None);
        }
        let Some(placer) = self.shared.runtime.placer() else {
            return stays("this build or daemon has no pool");
        };
        if !model.local {
            return stays("its model is hosted, and a worker runs only its own local models");
        }
        // Labelled text stays here.
        if self.labelled != 0 {
            return stays("the conversation is labelled");
        }
        let asked = placer.place(&imperium_models::PlaceAsk {
            model: &model.model,
            machine: pin,
            writes,
            confined_local: confined == Some(Location::Local) || self.shared.local_session(),
        });
        match asked {
            None => (None, None),
            Some(Err(why)) => (None, Some(format!("runs on this computer: {why}"))),
            Some(Ok(worker)) => {
                model.spec = format!("pool/{}/{}", worker.id, model.model);
                // The pool's client reads the worker here; nothing is sent to it as an address.
                model.endpoint.base_url = worker.id;
                model.endpoint.api_key = None;
                model.local = false;
                model.pricing = None;
                let kind = if worker.counts_as_local {
                    "pool-local"
                } else {
                    "pool"
                };
                model.kind = kind.to_string();
                let note = format!("its model calls run on the pool worker {}", worker.name);
                (Some(worker.name), Some(note))
            }
        }
    }

    pub(in crate::agent) async fn spawn_agent(
        &mut self,
        arguments: &str,
    ) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            brief: String,
            #[serde(default)]
            tier: Option<String>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            location: Option<String>,
            #[serde(default)]
            tags: Vec<String>,
            #[serde(default)]
            role: Option<String>,
            #[serde(default)]
            single_call: bool,
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            effort: Option<String>,
            #[serde(default)]
            access: Option<String>,
            #[serde(default)]
            knowledge: Option<String>,
            #[serde(default)]
            agent: Option<String>,
            #[serde(default)]
            deadline_s: Option<u64>,
            #[serde(default)]
            critiques: Option<String>,
            harness: Option<String>,
            #[serde(default)]
            budget: Option<SpawnBudget>,
            #[serde(default)]
            report_schema: Option<serde_json::Value>,
            #[serde(default)]
            repairs: Option<u32>,
            #[serde(default)]
            machine: Option<String>,
            #[serde(default)]
            run_there: bool,
        }
        let mut args: Args = parse(arguments)?;
        // A workflow run's caps, checked before anything starts. Without the user's option for
        // hosted models, a strong task is confined to a local one.
        let workflow = self.shared.controls.workflow.get();
        let slot = workflow.as_ref().map(|run| run.admit()).transpose()?;
        let local_strong = workflow.as_ref().is_some_and(|run| !run.hosted_strong);
        if local_strong && matches!(args.tier.as_deref(), Some("strong" | "frontier")) {
            args.location = Some("local".into());
        }
        // The structured report the task must end with, checked before anything starts.
        let report = crate::agents::ReportTask::asked(args.report_schema.take(), args.repairs)?;
        if args.brief.trim().is_empty() {
            return Err("brief must not be empty".into());
        }
        self.turn_spawns.admit(1)?;
        let deadline_s = args
            .deadline_s
            .map(|seconds| {
                u32::try_from(seconds)
                    .ok()
                    .filter(|seconds| (10..=86_400).contains(seconds))
                    .ok_or_else(|| {
                        format!("deadline_s must be between 10 and 86400 seconds, not {seconds}")
                    })
            })
            .transpose()?;
        // The root role is the top-level agent's own: a subagent given it would be served the
        // workflow's instructions for the root agent only. Refused before anything starts.
        let role = match args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|role| !role.is_empty())
        {
            Some(role) if role.eq_ignore_ascii_case(imperium_workflow::ROOT) => {
                return Err(
                    "role \"root\" is the top-level agent's own; give the subagent another role, \
                     such as leaf, or a profile name such as critic"
                        .into(),
                );
            }
            Some(role) => role.to_string(),
            None => "leaf".to_string(),
        };
        // A critic of another task (escalation counts its verdict against that task): the task
        // must exist and the role must be `critic`; refused before anything starts.
        let critiques = match args
            .critiques
            .as_deref()
            .map(str::trim)
            .filter(|target| !target.is_empty())
        {
            None => None,
            Some(target) => {
                if !role.eq_ignore_ascii_case("critic") {
                    return Err(
                        "critiques names the task a critic reviews, so it needs role \"critic\""
                            .into(),
                    );
                }
                if target == ROOT_AGENT || self.shared.agents.summary(target).is_none() {
                    return Err(format!(
                        "critiques names {target:?}, which is not a subagent task of this session"
                    ));
                }
                Some(target.to_string())
            }
        };
        // A named agent (an agent file): found before anything starts, so a wrong name costs
        // nothing. Its file may narrow the tools and pick the model; it never widens either.
        let named_def = match args
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(name) => {
                if args.single_call {
                    return Err(
                        "agent cannot be combined with single_call: a single_call subagent gets \
                         no tools and one reply, so there is nothing for a named agent to narrow"
                            .into(),
                    );
                }
                let extensions = &self.shared.extensions;
                match extensions.agent(name) {
                    Some(def) => Some(def.clone()),
                    None if extensions.agents.is_empty() => {
                        return Err(format!(
                            "there is no named agent {name:?}: no agent files are defined"
                        ));
                    }
                    None => {
                        let known: Vec<&str> = extensions
                            .agents
                            .iter()
                            .map(|agent| agent.name.as_str())
                            .collect();
                        return Err(format!(
                            "there is no named agent {name:?}; the named agents are: {}",
                            known.join(", ")
                        ));
                    }
                }
            }
            None => None,
        };
        let (named, named_notes) = match &named_def {
            Some(def) => {
                // The tools the delegator has now: a file narrows these, so it can never give a
                // subagent one that the delegator lacks.
                // A variant's drops are the root's alone, so they do not narrow what a subagent's
                // file may list.
                let parent: Vec<String> = self
                    .universe_before_edits(!self.reactive())
                    .0
                    .into_iter()
                    .map(|tool| tool.name)
                    .collect();
                let (named, notes) = named_agent(def, &self.nameable(parent));
                (Some(named), notes)
            }
            None => (None, Vec::new()),
        };
        // A subagent kept as knowledge when its first turn succeeds, and routed to Emperor
        // (or `routing.knowledge_model`) by the `knowledge` tag.
        let knowledge = args
            .knowledge
            .as_deref()
            .map(str::trim)
            .filter(|topic| !topic.is_empty());
        if let Some(topic) = knowledge {
            if !self.shared.knowledge.enabled() {
                return Err("knowledge agents are turned off (knowledge.enabled)".into());
            }
            if topic.chars().count() > crate::knowledge::MAX_TOPIC_CHARS {
                return Err(format!(
                    "knowledge must be a topic of at most {} characters",
                    crate::knowledge::MAX_TOPIC_CHARS
                ));
            }
            if args.single_call || args.access.as_deref() == Some("write") {
                return Err(
                    "knowledge needs a read-only subagent with tools: a writer's worktree outlives \
                     a question and a single_call subagent's context is one reply"
                        .into(),
                );
            }
        }
        // The Ratio harness the subagent runs instead of the native loop (RatioHost stage 6),
        // named by the call or by the agent file, resolved before anything starts, with the
        // authority it may never exceed.
        let mut sub_harness = self.subagent_harness(
            args.harness.as_deref(),
            named_def.as_ref(),
            args.single_call,
            knowledge.is_some(),
            args.budget.as_ref(),
        )?;
        if report.is_some() && (args.single_call || knowledge.is_some() || sub_harness.is_some()) {
            return Err(
                "report_schema needs an ordinary subagent: a single_call one has no tools to \
                 submit a report with, a knowledge agent answers questions, and a harness \
                 subagent's harness decides its report"
                    .into(),
            );
        }
        let mut tags = args.tags.clone();
        if knowledge.is_some() && !tags.iter().any(|tag| tag == "knowledge") {
            tags.push("knowledge".into());
        }
        let writes = match args.access.as_deref() {
            None | Some("read") => false,
            Some("write") => true,
            Some(other) => {
                return Err(format!(
                    "access must be \"read\" or \"write\", not {other:?}"
                ));
            }
        };
        if writes && self.workspace.permissions().mode() == PermissionMode::Plan {
            return Err(
                "the session is in plan mode, which only reads: a writer subagent edits files, \
                 so none was started. Start a read-only subagent, or ask the user to leave plan \
                 mode"
                    .into(),
            );
        }
        if writes && self.workspace.is_read_only() {
            return Err(
                "this session's folders are a read-only mount: a writer subagent edits files, \
                 so none was started. Start a read-only subagent instead"
                    .into(),
            );
        }
        let effort = args
            .effort
            .as_deref()
            .map(str::parse::<Effort>)
            .transpose()
            .map_err(|error| error.to_string())?;
        let tier = match args.tier.as_deref() {
            Some(tier) => tier.parse::<Tier>()?,
            None => Tier::default(),
        };
        let location = args
            .location
            .as_deref()
            .map(str::parse::<Location>)
            .transpose()?;
        // The model the file asks for, unless the call names one: `inherit` is the delegating
        // agent's own; anything else goes through the same routing as `model`.
        let file_model = match (
            &args.model,
            named_def.as_ref().and_then(|def| def.model.as_deref()),
        ) {
            (None, Some(model)) => Some(model),
            _ => None,
        };
        // The file's `tier` (economy, specialist, frontier) wins over its `model`; a call's model
        // overrides both. A tier this build does not know is told, and the model is used.
        let mut file_notes = Vec::new();
        let file_tier = match (
            &args.model,
            named_def.as_ref().and_then(|def| def.tier.as_deref()),
        ) {
            (None, Some(text)) => match parse_file_tier(text) {
                Some(tier) => Some(tier),
                None => {
                    file_notes.push(format!(
                        "the agent {} has the tier {text:?}, which is not economy, specialist or \
                         frontier, so its model (if any) was used",
                        named_def.as_ref().map_or("", |def| def.name.as_str())
                    ));
                    None
                }
            },
            _ => None,
        };
        let file_model = file_model.filter(|_| file_tier.is_none());
        let inherit_model = file_model == Some("inherit");
        let file_model = file_model.filter(|_| !inherit_model);
        // A Claude tier alias (`haiku`, `sonnet`, `opus`, or a `claude-` id of one) in a file with
        // no `tier` names a tier of Imperium's own, not a model, unless the model table has a row
        // of exactly that name.
        let alias_tier = file_tier.or_else(|| {
            file_model
                .filter(|wanted| {
                    !self
                        .shared
                        .catalog
                        .iter()
                        .any(|row| row.id == *wanted || row.model.spec == *wanted)
                })
                .and_then(claude_alias_tier)
        });
        let file_model = file_model.filter(|_| alias_tier.is_none());
        let session_id = self.shared.session_id.clone();
        let request_by = |named, deadline_s| {
            task_request(
                named,
                tier,
                location,
                &tags,
                &session_id,
                args.single_call,
                deadline_s,
            )
        };
        let request = |named| request_by(named, deadline_s);
        // A model somebody named (the call, else the agent file) is used as named or refused.
        // Only the root delegates, so `self.model` is the session's current model.
        let named_rule = crate::model::NamedRule {
            catalog: &self.shared.catalog,
            routing: &self.shared.routing,
            session: &self.model,
            local: self.shared.local.as_deref(),
            users_choice: None,
        };
        let agent_name = named_def.as_ref().map_or("", |def| def.name.as_str());
        let from_file = |why: crate::model::NamedUnavailable| {
            format!("the agent {agent_name} asks for a model in its file: {why}")
        };
        // Only a model named in the call is exempt from the deadline. The agent file's model
        // is routed to without the deadline, then warned about when it would miss it (below).
        let mut routed = match (args.model.as_deref(), file_model) {
            (None, Some(file)) => crate::model::NamedRule {
                users_choice: Some(file),
                ..named_rule
            }
            .route(request_by(Some(file), None))
            .map_err(from_file)?,
            (call, _) => named_rule
                .route(request(call))
                .map_err(|why| why.to_string())?,
        };
        // The file's model never overrides what the call or the user's routing rules require of
        // the model: its tier, its location, and the capabilities the task needs (tools, vision,
        // long context). The location in force is the call's, else a rule's. On a miss a named
        // model is refused; `inherit` routes normally, never from a local model to a hosted one.
        let confined = crate::model::effective_location(
            &self.shared.catalog,
            &self.shared.routing,
            request(None),
        );
        let location_ok = |model: &ResolvedModel| {
            confined.is_none_or(|wanted| crate::model::is_in(&self.shared.catalog, model, wanted))
        };
        // The tier is a floor only when the call (or a rule) sets one: the default is not a
        // requirement the file's model must meet, though rules written for it still match.
        let floor = if args.tier.is_some() {
            tier
        } else {
            Tier::Basic
        };
        // The agent file's model (or the session's, for `inherit`) is kept when it would miss
        // the deadline, since the user chose it; the delegator is told.
        let deadline_note = |spec: &str, agent: &str, notes: &mut Vec<String>| {
            let Some(limit) = deadline_s else { return };
            if !self.shared.catalog.iter().any(|row| row.model.spec == spec) {
                notes.push(format!(
                    "the model of the agent {agent} is not in the model table, so the task's \
                     deadline could not be checked against it"
                ));
                return;
            }
            if let Some(why) = crate::model::deadline_miss(
                &self.shared.catalog,
                &self.shared.routing,
                spec,
                limit,
                Some(&session_id),
                self.shared.local.as_deref(),
            ) {
                notes.push(format!(
                    "the model of the agent {agent} would miss the task's deadline ({why}); it \
                     was kept because the agent file chose it"
                ));
            }
        };
        if let Some(def) = &named_def {
            if inherit_model {
                let fits = location_ok(&self.model)
                    && self
                        .row_fits(&self.model.spec, request_by(None, None), floor)
                        .unwrap_or(true);
                if fits {
                    routed.model = self.model.clone();
                    deadline_note(&routed.model.spec, &def.name, &mut file_notes);
                } else if (self.model.local || self.model.kind.starts_with("pool"))
                    && !routed.model.local
                {
                    return Err(from_file(named_rule.refusal(
                        &self.model.spec,
                        "it is the session's local model, which the file inherits and which does \
                         not meet what this task requires (its tier, location or capabilities); \
                         a hosted model is not taken in its place unasked"
                            .into(),
                        request(None),
                    )));
                } else {
                    file_notes.push(format!(
                        "the agent {} inherits the session's model, which does not meet what \
                         this task requires (its tier, location or capabilities), so the task \
                         was routed normally",
                        def.name
                    ));
                }
            } else if let Some(alias) = alias_tier {
                // The alias is a preference for a tier: the best model of at least that tier that
                // the task's call and rules allow, else normal routing (already in `routed`).
                let tiered = crate::model::route_noted_floor(
                    &self.shared.catalog,
                    &self.shared.routing,
                    &self.model,
                    request(None),
                    floor.max(alias),
                    self.shared.local.as_deref(),
                );
                if !tiered.fell_back && location_ok(&tiered.model) {
                    routed = tiered;
                } else {
                    file_notes.push(format!(
                        "the agent {} asks for the {} tier, and no model of it is available that meets what \
                         this task requires, so the task was routed normally",
                        def.name,
                        alias.as_str()
                    ));
                }
            } else if let Some(wanted) = file_model {
                if location_ok(&routed.model)
                    && self
                        .row_fits(&routed.model.spec, request_by(None, None), floor)
                        .unwrap_or(true)
                {
                    deadline_note(&routed.model.spec, &def.name, &mut file_notes);
                } else {
                    return Err(from_file(
                        named_rule.refusal(
                            wanted,
                            "it does not meet what this task requires (its tier, location or \
                             capabilities)"
                                .into(),
                            request(None),
                        ),
                    ));
                }
            }
        }
        // A task confined to a location never runs outside it: routing's last resort is the
        // session's model, wherever that is.
        if let Some(why) = named_rule.left_location(&routed, confined, request(None)) {
            return Err(why.to_string());
        }
        // In a local session nothing hosted was open to routing. When the session's own model,
        // its last resort, cannot take the task either, say so instead of running it there.
        if routed.fell_back
            && self.shared.local_session()
            && self.row_fits(&routed.model.spec, request_by(None, None), floor) == Some(false)
        {
            return Err(named_rule
                .refusal(
                    &routed.model.spec,
                    "no local model meets what this task requires (its tier, capabilities or \
                     queue), and this session is local"
                        .into(),
                    request(None),
                )
                .to_string());
        }
        let mut route_notes = routed.notes;
        route_notes.extend(file_notes);
        route_notes.extend(named_notes);
        // The harness's spawn hook may refuse, or choose where nobody named a model.
        let explicit = args.model.is_some()
            || file_model.is_some()
            || inherit_model
            || crate::model::chosen_by_user(
                &self.shared.catalog,
                &self.shared.routing,
                &self.model,
                request(None),
                None,
                &routed.model.spec,
            );
        let hooked = self.ask_spawn_hook(Routed {
            brief: &args.brief,
            role: &role,
            requested: args
                .model
                .as_deref()
                .or_else(|| named_def.as_ref().and_then(|def| def.model.as_deref()))
                .unwrap_or_default(),
            model: routed.model,
            explicit,
            request: request(None),
            floor: alias_tier.map_or(floor, |alias| floor.max(alias)),
            tokens: args.budget.as_ref().and_then(|budget| budget.tokens),
        })?;
        route_notes.extend(hooked.notes);
        let mut model = hooked.model;
        if let Some(tokens) = hooked.tokens {
            match &mut sub_harness {
                Some(sub) => sub.narrow_tokens(args.budget.as_ref(), tokens)?,
                None => route_notes.push(
                    "the harness's spawn hook asked for a token budget, which only a harness \
                     subagent has"
                        .into(),
                ),
            }
        }
        self.refuse_hosted_if_labelled(&model)?;
        if local_strong
            && !model.local
            && (args.model.is_some()
                || file_model.is_some()
                || tier >= Tier::Strong
                || alias_tier.is_some_and(|alias| alias >= Tier::Strong))
        {
            return Err(format!(
                "this workflow run has no option for hosted models, so it does not start {}",
                model.spec
            ));
        }
        // A model whose budget is used up and blocks is not started; one that asks is
        // approved at the subagent's first call.
        if let Some(gate) = &self.shared.budget_gate
            && let crate::BudgetVerdict::Blocked(message) = gate.check(&model.spec)
        {
            return Err(message);
        }
        // Kept with the subagent: whether the user chose this model for this task, which is
        // what lets it go on with it after the session turns local.
        let file_choice = file_model.filter(|_| args.model.is_none());
        let chosen = crate::model::chosen_by_user(
            &self.shared.catalog,
            &self.shared.routing,
            &self.model,
            request(None),
            file_choice,
            &model.spec,
        )
        .then(|| model.spec.clone());
        // Which computer's model answers. The tools run here either way.
        let pin = match args.machine.as_deref().map(str::trim) {
            Some("") => return Err("machine must not be empty".into()),
            Some(named) => Some(named),
            // A repository's or a plugin's agent file does not choose where a conversation goes.
            None => named_def.as_ref().and_then(|def| {
                let asked = def.machine.as_deref()?;
                if def.origin == "user" {
                    return Some(asked);
                }
                route_notes.push(format!(
                    "the machine of the agent {agent_name} was ignored: only your own agent \
                     files choose one"
                ));
                None
            }),
        };
        let (placed, note) = self.place_in_pool(&mut model, pin, writes, confined);
        route_notes.extend(note);
        // The whole task on the worker: only one that reads, and only where its model would run.
        let mut profile = None;
        let remote = if args.run_there {
            let placer = self.shared.runtime.placer().filter(|p| p.profiles_on());
            // Only a package that came with the app runs on a worker, named by its hash.
            let carried = sub_harness.as_ref().is_some_and(|sub| {
                placer.is_some() && Package::of(&sub.resolved.harness).shipped()
            });
            // The wire carries neither an agent file's instructions nor its tool list.
            if writes
                || named.is_some()
                || args.single_call
                || (sub_harness.is_some() && !carried)
                || report.is_some()
                || knowledge.is_some()
                || critiques.is_some()
            {
                return Err("run_there takes only an ordinary read-only subagent".into());
            }
            let Some(name) = placed.clone() else {
                return Err(
                    "run_there needs a pool worker that may run this task's model: name one \
                     with machine"
                        .into(),
                );
            };
            let worker = model.endpoint.base_url.clone();
            if let Some(placer) = placer {
                let session = lock(&self.shared.ratio_harness).clone();
                let named = sub_harness.as_ref().map(|sub| &sub.resolved.harness);
                // A budget would not be held there.
                if named.is_some() && args.budget.is_some() {
                    return Err("run_there takes no budget".into());
                }
                let runs = runs_there(
                    placer.as_ref(),
                    &worker,
                    named.map(Package::of),
                    args.harness.is_none(),
                    session.as_deref().map(Package::of),
                )?;
                match runs {
                    Runs::Named => profile = named.map(Profile::of),
                    Runs::Session => profile = session.as_deref().map(Profile::of),
                    Runs::Plain(why) => route_notes.extend(why),
                }
            }
            Some(((worker, name), model.model.clone()))
        } else {
            None
        };
        let chosen = chosen.map(|_| model.spec.clone());
        let task_id = self.shared.next_task_id();
        // A writer gets worktrees of its own, so writers running together never edit the same
        // files; a read-only subagent (and a writer outside a repository) shares this agent's
        // folders.
        let mut workspace = self.workspace.clone();
        let mut writer_note = None;
        let mut notice = None;
        if writes && !args.single_call {
            match self.workspace.writer_trees() {
                Some(trees) => {
                    let folders: Vec<PathBuf> = self
                        .workspace
                        .roots()
                        .into_iter()
                        .map(Path::to_path_buf)
                        .collect();
                    // Making the worktrees runs git: off the async threads.
                    let task = task_id.clone();
                    let started = tokio::task::spawn_blocking(move || trees.start(&task, &folders))
                        .await
                        .map_err(|error| {
                            format!("could not make the writer's worktree: {error}")
                        })?;
                    match started {
                        Ok(Some(start)) => {
                            workspace = self
                                .workspace
                                .with_writer_folders(&start)
                                .map_err(|error| format!("the writer's worktree: {error}"))?;
                            writer_note = Some(writer_prompt(&start));
                            if !start.notice.is_empty() {
                                notice = Some(start.notice);
                            }
                        }
                        Ok(None) => {
                            notice = Some(
                                "none of the project's folders can have a worktree (not in a \
                                 repository, or no commit yet), so the writer shares them; \
                                 writers running together can overwrite each other"
                                    .into(),
                            );
                        }
                        Err(error) => {
                            return Err(format!("could not give the writer a worktree: {error}"));
                        }
                    }
                }
                None => {
                    notice = Some(
                        "this session cannot make worktrees, so the writer shares the \
                         project's folders"
                            .into(),
                    );
                }
            }
        }
        let isolated = writer_note.is_some();
        self.emit(SessionEvent::TaskSpawned {
            task_id: task_id.clone(),
            brief: args.brief.clone(),
            model: model.spec.clone(),
            title: crate::title::task_title(args.title.as_deref(), &args.brief),
            at_ms: Some(imperium_api::time::unix_ms()),
            profile: spawn_profile(named.as_ref().map(|named| named.name.as_str()), &role),
            effort: effort.map(|effort| effort.as_str().to_string()),
            parent_id: Some(self.id.clone()),
        });
        // Why routing chose as it did, or passed models over: shown where the task starts.
        for note in route_notes {
            self.emit(SessionEvent::Notice {
                message: format!("{task_id}: {note}"),
            });
        }
        // A failed task is retried on a stronger route, except a writer: its half-finished
        // edits stay in its worktree, and a second model would start over on top of them.
        // A harness subagent is not either: its harness decides how it retries.
        // A stronger retry could reach a hosted model the run has no option for.
        let retry =
            (!local_strong && !isolated && !writes && sub_harness.is_none()).then(|| Retry {
                tier,
                // Where the task was confined (the call's location, else a rule's) stays so.
                location,
                tags: tags.clone(),
                role: role.clone(),
                workspace: workspace.clone(),
                effort,
                single_call: args.single_call,
                deadline_s,
                named: named.clone(),
                file_model: file_choice.map(str::to_string),
                labelled: self.labelled,
            });
        let mut agent = Agent::new_in(
            task_id.clone(),
            Arc::clone(&self.shared),
            model,
            false,
            role,
            workspace,
            writer_note.as_deref(),
        )
        .with_effort(effort);
        // A brief written from a labelled conversation is labelled too.
        agent.labelled = self.labelled;
        if let Some(named) = &named {
            // Kept with the subagent's record, so a resumed one is the same agent.
            self.shared.agents.set_named(&task_id, named.clone());
            agent = agent.with_named(named.clone());
        }
        if let Some(spec) = &chosen {
            self.shared.agents.set_chosen(&task_id, spec);
        }
        if let Some(machine) = &placed {
            self.shared.agents.set_machine(&task_id, machine);
        }
        if let Some(report) = report {
            // Kept with the subagent's record, as its named agent is.
            self.shared.agents.set_report(&task_id, report);
        }
        if isolated {
            agent = agent.writing();
        }
        if writes && !args.single_call {
            agent.kind = AgentKind::Writer;
        }
        if args.single_call {
            agent = agent.single_call();
        }
        // The tools this agent's delegator has looked up count as looked up for it too, where
        // it has them (it only decides what a later compaction lists).
        agent.inherit_loaded(&self.loaded_names());
        if let Some(topic) = knowledge {
            // What it loads now is the corpus it is kept for: none of it enters a scope.
            agent.keep_corpus();
            self.shared.knowledge.expect(&task_id, topic.to_string());
        }
        let harness_name = sub_harness
            .as_ref()
            .map(|sub| sub.resolved.harness.program.name.clone());
        if let Some(SubHarness {
            resolved,
            parent,
            carve,
            frame,
        }) = sub_harness
        {
            for message in resolved.notices {
                self.emit(SessionEvent::Notice {
                    message: format!("{task_id}: {message}"),
                });
            }
            let sub = SubagentRatio {
                harness: Arc::new(resolved.harness),
                parent: Arc::new(parent),
                profile: named.as_ref().map(|named| named.name.clone()),
                title: crate::title::task_title(args.title.as_deref(), &args.brief),
                carve: Arc::new(carve),
            };
            // Kept for its follow-ups, and named in its summary.
            lock(&self.shared.subagent_ratio).insert(task_id.clone(), sub.clone());
            self.shared
                .agents
                .set_harness(&task_id, &sub.harness.program.name);
            agent.ratio = Some(sub);
            agent.run_frame = frame;
        }
        if let Some(target) = &critiques {
            // The engine's own record of which task a critic reviews; its verdict is read from
            // its structured result when it finishes.
            if self.shared.escalation.register_critic(&task_id, target) {
                self.emit(SessionEvent::CriticStarted {
                    task_id: task_id.clone(),
                    critiques: target.clone(),
                });
            }
        }
        match remote {
            Some((worker, model)) => {
                self.launch_remote(
                    agent.pausable(),
                    args.brief,
                    &task_id,
                    worker,
                    model,
                    slot,
                    profile,
                );
            }
            None => self.launch_subagent(agent.pausable(), args.brief, &task_id, retry, slot),
        }
        self.turn_spawns.count(1);
        let mut started = format!("started {task_id}; call await_tasks to collect its report");
        if let Some(named) = &named {
            started.push_str(&format!("; it runs as the agent {}", named.name));
        }
        if let Some(name) = &harness_name {
            started.push_str(&format!("; it runs the Ratio harness {name}"));
        }
        if knowledge.is_some() {
            started.push_str("; it is kept as a knowledge agent when it finishes");
        }
        if let Some(notice) = notice {
            self.emit(SessionEvent::Notice {
                message: format!("{task_id}: {notice}"),
            });
            started.push_str(&format!("\nNote: {notice}."));
        }
        Ok(started)
    }
}

/// The profile a spawn reports: the named agent's name, else the role when it is not `leaf`.
fn spawn_profile(named: Option<&str>, role: &str) -> Option<String> {
    named
        .or_else(|| (!role.eq_ignore_ascii_case("leaf")).then_some(role))
        .map(str::to_string)
}

#[cfg(test)]
mod spawn_profile_tests {
    use super::spawn_profile;

    #[test]
    fn a_named_agent_wins_over_the_role_and_leaf_is_no_profile() {
        assert_eq!(
            spawn_profile(Some("reader"), "critic").as_deref(),
            Some("reader")
        );
        assert_eq!(spawn_profile(None, "critic").as_deref(), Some("critic"));
        assert_eq!(spawn_profile(None, "Leaf"), None);
    }
}
