use std::borrow::Cow;

use crate::agent::*;

use super::task::{Abandonment, run_subagent};

impl Agent {
    /// Starts a chunk or reduce subagent as its own task. `brief` resolves to the text it
    /// works from (a reduce step waits for its chunk reports first); `shown` is what events and
    /// hooks say instead. With a `gate`, the subagent waits for a permit before it starts.
    fn start_task(
        &self,
        brief: impl Future<Output = String> + Send + 'static,
        shown: String,
        model: ResolvedModel,
        user_chose_model: bool,
        gate: Option<Arc<Semaphore>>,
        replay_key: (String, crate::ReplayRole),
    ) -> (String, JoinHandle<TaskReport>) {
        let task_id = self.shared.next_task_id();
        self.emit(SessionEvent::TaskSpawned {
            task_id: task_id.clone(),
            brief: shown.clone(),
            model: model.spec.clone(),
            title: crate::title::task_title(None, &shown),
            at_ms: Some(imperium_api::time::unix_ms()),
            profile: None,
            effort: None,
            parent_id: Some(self.id.clone()),
        });
        let mut agent = Agent::new(
            task_id.clone(),
            Arc::clone(&self.shared),
            model,
            false,
            "leaf".into(),
        );
        if user_chose_model {
            self.shared.agents.set_chosen(&task_id, &agent.model.spec);
        }
        agent.labelled = self.labelled;
        let spawned = json!({"task_id": task_id, "brief": &shown, "model": agent.model.spec});
        agent.shown = Some(shown);
        agent.replay_key = Some(replay_key);
        agent.can_ask = false;
        agent.kind = AgentKind::Chunk;
        let end = Abandonment::of(&agent);
        let handle = tokio::spawn(end.or(async move {
            let _permit = match gate {
                Some(gate) => gate.acquire_owned().await.ok(),
                None => None,
            };
            let brief = brief.await;
            Box::pin(run_subagent(agent, brief, Some(spawned), false)).await
        }));
        (task_id, handle)
    }

    /// `model`'s context window without loading it: a hosted model's table value; for a local
    /// model the one it is served or planned with, or the table's when that is smaller (a table
    /// value larger than what the server holds would put compaction past the real limit).
    pub(in crate::agent) fn known_window(&self, model: &ResolvedModel) -> Option<u64> {
        let planned = self.planned_for(model);
        let planned = match (planned, self.learned_for(model)) {
            (Some(planned), Some(learned)) => Some(planned.min(learned)),
            (planned, learned) => learned.or(planned),
        };
        crate::runtime::local_first_window(model.context_window, planned)
    }

    /// The window the local runtime plans `model` with, if it says.
    pub(in crate::agent) fn planned_for(&self, model: &ResolvedModel) -> Option<u64> {
        self.shared
            .local
            .as_deref()
            .filter(|_| model.local)
            .and_then(|local| local.planned_context(&model.model))
    }

    /// The window a local server's own refusal reported for `model`, if this agent has had one
    /// and the runtime still plans the window it did then (a restart with a new pool starts
    /// afresh). For a hosted model, the window its provider reported, kept for the session.
    pub(in crate::agent) fn learned_for(&self, model: &ResolvedModel) -> Option<u64> {
        if !model.local {
            return self.hosted_windows.get(&model.spec).copied();
        }
        let planned = self.planned_for(model);
        self.learned_window
            .as_ref()
            .filter(|(id, _, then)| *id == model.model && *then == planned)
            .map(|(_, window, _)| *window)
    }

    /// Tokens of reply a mid-turn compaction leaves free on this agent's model: a local model's
    /// reply reserve (its configurable reply cap), or [`compact::REPLY_HEADROOM_TOKENS`] when the
    /// runtime cannot tell; none for a hosted model, whose window is the provider's to manage
    /// (its trigger stays the configured share).
    pub(in crate::agent) fn reply_headroom(&self) -> u64 {
        if !self.model.local {
            return 0;
        }
        self.shared
            .local
            .as_deref()
            .and_then(|local| local.reply_reserve(&self.model.model))
            .unwrap_or(compact::REPLY_HEADROOM_TOKENS)
    }

    /// The window of this agent's current model to guard against: the table's for a hosted
    /// model; for a local one the window its launch settings plan (no slot is taken and nothing
    /// is loaded); a hosted model without a table value is asked; else a conservative default.
    pub(in crate::agent) async fn window(&self) -> u64 {
        let runtime = &self.shared.runtime;
        // A hosted endpoint holds no lease, so asking it takes nothing from a call.
        let hosted = if !self.model.local && self.model.context_window.is_none() {
            match runtime.endpoint_client(&self.model) {
                Ok(client) => self.shared.tokens.server_window(client.as_ref()).await,
                Err(_) => None,
            }
        } else {
            None
        };
        runtime.window(&self.model, hosted)
    }

    /// Keeps an input that would fill the window out of the conversation: past the threshold
    /// the agent gets an artefact handle and an outline instead of the text. Only the root,
    /// which can chunk, is guarded.
    pub(in crate::agent) fn guard_input(&self, text: String, window: u64) -> String {
        if !self.fills_window(&text, window) {
            return text;
        }
        let id = self.shared.artefacts.store(&text);
        handle_message(&id, &text)
    }

    /// What a message `text` would add to the conversation, storing nothing: the handle and
    /// outline [`Agent::guard_input`] gives an input the native loop keeps out, else the text.
    /// A harness's own turn does not guard its input, so there it is the text.
    pub(in crate::agent) fn as_it_joins<'a>(&self, text: &'a str, window: u64) -> Cow<'a, str> {
        let harness = self.ratio.is_some()
            || (self.id == ROOT_AGENT && lock(&self.shared.ratio_harness).is_some());
        if harness || !self.fills_window(text, window) {
            return Cow::Borrowed(text);
        }
        // An id as long as the store's, so the estimate is that of the real handle.
        Cow::Owned(handle_message("a0000-0000", text))
    }

    /// Whether `text` is past the share of the window that makes it an artefact: only the root
    /// can chunk, so only its inputs are.
    fn fills_window(&self, text: &str, window: u64) -> bool {
        self.can_delegate
            && artefacts::estimate_tokens(text)
                > window.saturating_mul(ARTEFACT_THRESHOLD_PERCENT) / 100
    }

    /// A tool's result as the conversation holds it. One that would fill the root's window is
    /// an artefact (`guard_input`, for `delegate_chunks`). Any other past a sixteenth of the
    /// agent's window is saved in the session's results folder, and the conversation keeps its
    /// first and last lines and the path (`harness.result_spill`). Every agent is covered; the
    /// exempt tools and a failed save leave the result as it is.
    pub(in crate::agent) fn guard_result(
        &self,
        call: &ToolCall,
        output: String,
        window: u64,
    ) -> String {
        if self.fills_window(&output, window) {
            return self.guard_input(output, window);
        }
        let Some(dir) = &self.shared.spill_dir else {
            return output;
        };
        let name = effective_call(call).function.name.clone();
        if !spill::applies_to(&name, self.scopes.enabled()) {
            return output;
        }
        let threshold = spill::threshold_chars(
            self.expected_window(),
            self.shared.harness.result_spill_min_chars as usize,
        );
        if output.len() <= threshold || output.chars().count() <= threshold {
            return output;
        }
        if !spill::worth_saving(dir, &output, threshold) {
            return output;
        }
        // What is saved is read again by lines, which say nothing of where they come from.
        let arguments = effective_call(call).function.arguments.clone();
        let saved = crate::hosted::settled(&name, &arguments, &output);
        match spill::save(dir, &name, &saved) {
            Ok(path) => spill::notice(&path, &saved, threshold),
            Err(error) => {
                tracing::warn!(%error, tool = %name, "could not save a large tool result");
                output
            }
        }
    }

    /// Splits an artefact and gives each chunk to its own subagent, within the session's limit
    /// on parallel chunk agents. With `reduce`, one more subagent merges their reports and is
    /// the only task the caller collects.
    pub(in crate::agent) fn delegate_chunks(&mut self, arguments: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Args {
            artefact_id: String,
            chunk_tokens: u64,
            brief: String,
            #[serde(default)]
            reduce: Option<String>,
        }
        let args: Args = parse(arguments)?;
        if args.brief.trim().is_empty() {
            return Err("brief must not be empty".into());
        }
        if args.chunk_tokens == 0 {
            return Err("chunk_tokens must be at least 1".into());
        }
        let Some(text) = self.shared.artefacts.get(&args.artefact_id) else {
            return Err(format!(
                "artefact {:?} does not exist (artefacts are lost when the daemon restarts)",
                args.artefact_id
            ));
        };
        let (routed, mut user_chose_model) = self.chunk_model()?;
        // The harness's spawn hook is asked once, for all the chunk agents of the call.
        let hooked = self.ask_spawn_hook(super::hooked::Routed {
            brief: &args.brief,
            role: "leaf",
            requested: "",
            model: routed.clone(),
            explicit: user_chose_model,
            request: TaskRequest {
                named: None,
                tier: Tier::default(),
                location: None,
                tags: &[],
                session: Some(&self.shared.session_id),
                needs_tools: false,
                deadline_s: None,
            },
            floor: Tier::Basic,
            tokens: None,
        })?;
        for message in hooked.notes {
            self.emit(SessionEvent::Notice { message });
        }
        let model = hooked.model;
        user_chose_model &= model.spec == routed.spec;
        self.refuse_hosted_if_labelled(&model)?;
        let window = self.known_window(&model);
        // A chunk must leave the chunk agent room for its brief and its answer.
        let chunk_tokens = window.map_or(args.chunk_tokens, |window| {
            args.chunk_tokens
                .min((window * CHUNK_WINDOW_PERCENT / 100).max(1))
        });
        let note = if chunk_tokens < args.chunk_tokens {
            format!(" (chunk_tokens lowered to {chunk_tokens} to fit the chunk model's window)")
        } else {
            String::new()
        };
        let chunks = artefacts::split(&text, chunk_tokens);
        let total = chunks.len();
        let reducer = args.reduce.as_deref().is_some_and(|r| !r.trim().is_empty());
        let agents = total + usize::from(reducer);
        self.turn_spawns.admit(agents)?;
        self.reserve_chunks(total)?;
        self.turn_spawns.count(agents);
        let artefact = args.artefact_id;
        let mut started = Vec::new();
        for (index, chunk) in chunks.into_iter().enumerate() {
            let number = index + 1;
            let shown = format!("{} (chunk {number} of {total} of {artefact})", args.brief);
            let brief = format!(
                "{}\n\nYou have chunk {number} of {total} of artefact {artefact}; report on this \
                 chunk only.\n\n--- chunk {number} of {total} ---\n{chunk}\n--- end of chunk ---",
                args.brief
            );
            started.push(self.start_task(
                std::future::ready(brief),
                shown,
                model.clone(),
                user_chose_model,
                Some(Arc::clone(&self.shared.chunk_gate)),
                (
                    args.brief.clone(),
                    crate::ReplayRole::Chunk { number, total },
                ),
            ));
        }
        let list = started
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let Some(reduce) = args.reduce.filter(|reduce| !reduce.trim().is_empty()) else {
            self.tasks.extend(started);
            return Ok(format!(
                "started {list}, one per chunk of {artefact} ({total} chunks){note}; call \
                 await_tasks to collect the reports"
            ));
        };
        let shown = format!("{reduce} (merge the reports on {artefact})");
        let brief = reduce_brief(&reduce, &artefact, started, window);
        let (reduce_id, handle) = self.start_task(
            brief,
            shown,
            model,
            user_chose_model,
            None,
            (reduce.clone(), crate::ReplayRole::Reduce { chunks: total }),
        );
        self.tasks.insert(reduce_id.clone(), handle);
        Ok(format!(
            "started {list}, one per chunk of {artefact} ({total} chunks), and {reduce_id}, which \
             merges their reports{note}; call await_tasks with task_ids [\"{reduce_id}\"]"
        ))
    }

    /// Checks and records the chunk agents started by this delegation.
    fn reserve_chunks(&self, total: usize) -> Result<(), String> {
        if total > MAX_CHUNKS {
            return Err(format!(
                "that would make {total} chunks and one call allows {MAX_CHUNKS}; raise chunk_tokens"
            ));
        }
        let used = self.shared.chunk_agents.load(Ordering::Relaxed);
        if used + total > MAX_CHUNK_AGENTS {
            return Err(format!(
                "this session has started {used} chunk agents and may start {MAX_CHUNK_AGENTS} in \
                 all; this call would add {total}"
            ));
        }
        self.shared.chunk_agents.fetch_add(total, Ordering::Relaxed);
        Ok(())
    }

    /// The default-tier route for the chunk workers and their reducer, and whether the
    /// user chose the resolved model for this task.
    fn chunk_model(&self) -> Result<(ResolvedModel, bool), String> {
        let named_rule = crate::model::NamedRule {
            catalog: &self.shared.catalog,
            routing: &self.shared.routing,
            // Only the root delegates, so this is the session's current model.
            session: &self.model,
            local: self.shared.local.as_deref(),
            users_choice: None,
        };
        let request = TaskRequest {
            named: None,
            tier: Tier::default(),
            location: None,
            tags: &[],
            session: Some(&self.shared.session_id),
            needs_tools: false,
            deadline_s: None,
        };
        let routed = named_rule.route(request).map_err(|why| why.to_string())?;
        let confined =
            crate::model::effective_location(&self.shared.catalog, &self.shared.routing, request);
        if let Some(why) = named_rule.left_location(&routed, confined, request) {
            return Err(why.to_string());
        }
        let user_chose_model = crate::model::chosen_by_user(
            named_rule.catalog,
            named_rule.routing,
            named_rule.session,
            request,
            named_rule.users_choice,
            &routed.model.spec,
        );
        Ok((routed.model, user_chose_model))
    }
}

/// Waits for the chunk reports and prepares the reducer's brief.
fn reduce_brief(
    reduce: &str,
    artefact: &str,
    started: Vec<(String, JoinHandle<TaskReport>)>,
    window: Option<u64>,
) -> impl Future<Output = String> + Send + 'static + use<> {
    let total = started.len();
    let intro = format!(
        "{reduce}\n\nThe reports below come from {total} subagents that each read one chunk \
         of artefact {artefact}."
    );
    // The merge agent reads every report, so each gets an equal share of sixty percent of
    // its window (four characters a token).
    let share = window.unwrap_or(DEFAULT_WINDOW_TOKENS) * 12 / 5;
    let cap = usize::try_from(share / u64::try_from(total).unwrap_or(1))
        .unwrap_or(usize::MAX)
        .max(200);
    async move {
        let mut reports = vec![intro];
        for (id, handle) in started {
            reports.push(match handle.await {
                Ok(task) => format!(
                    "## {} ({})\n{}",
                    task.task_id,
                    if task.ok { "finished" } else { "failed" },
                    clip(&task.report, cap)
                ),
                Err(error) => format!("## {id}\nthe subagent crashed: {error}"),
            });
        }
        reports.join("\n\n")
    }
}
