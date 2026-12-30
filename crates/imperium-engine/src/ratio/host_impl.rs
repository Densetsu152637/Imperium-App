//! Imperium's answers to Ratio's [`Host`] operations.

use super::chat::{check_tool_calls, collect};
use super::requests::request_labels;
use super::*;

/// The alias a session's configured `memory.embedding_model` is offered under.
pub const EMBEDDING_ALIAS: &str = "memory.embedding_model";
/// Texts in one embedding request, and the longest one may take.
const EMBED_BATCH: usize = 16;
const EMBED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn failed(message: String) -> HostError {
    HostError::ModelFailed {
        message: Labelled::plain(message),
    }
}

/// What a contained harness is refused.
pub(super) fn contained_refusal(what: &str) -> HostError {
    HostError::Denied {
        by: DeniedBy::Attenuation,
        message: format!("a contained harness has no {what}"),
    }
}

impl Host for RatioHost {
    fn generate(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        self.ask(&cx);
        let remote = self
            .model(&req.model.0)
            .is_ok_and(|e| e.location != Location::Local);
        // The labels every delta carries: the rendered request's and the options'.
        let labels = request_labels(&req);
        let mut stream = match self.open_stream(&frame, cx, &req) {
            Ok(s) => s,
            Err(e) => return ready(Err(e)),
        };
        // The same path as `stream`, collected: a cancelled `generate` spends what it reports.
        let schema_asked = req.schema.is_some();
        let required = req.require_schema;
        let builtin = req.builtin.clone();
        let contained = self
            .frames
            .contained(&frame.path)
            .then(|| Arc::clone(&self));
        // A request the watch stopped has no reply to have enforced anything.
        let stops = req
            .loop_watch
            .is_some_and(|w| w.action == ::ratio::host::LoopAction::Stop);
        Box::pin(async move {
            let got = collect(&mut stream, None, None).await?;
            if got.end.finish == ::ratio::host::Finish::Cancelled {
                return Err(HostError::Cancelled(if remote {
                    ::ratio::host::CancelOutcome::Abandoned
                } else {
                    ::ratio::host::CancelOutcome::Aborted
                }));
            }
            // Enforced only when the client wrote the schema to the request: a call that
            // required it gets no unconstrained reply in its place.
            if required && got.enforced.is_none() && !(stops && got.loop_signal.is_some()) {
                return Err(HostError::unsupported(format!(
                    "`{builtin}` requires the reply schema to be enforced, and the request went \
                     without it"
                )));
            }
            let response = got.into_response(labels, schema_asked);
            if let Some(host) = contained {
                let used = &response.usage;
                host.frames
                    .contained_used(used.input_tokens.saturating_add(used.output_tokens));
            }
            Ok(response)
        })
    }

    fn stream(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> Box<dyn ModelStream> {
        self.ask(&cx);
        match self.open_stream(&frame, cx, &req) {
            Ok(s) => Box::new(s),
            Err(e) => Box::new(Refused(Some(e))),
        }
    }

    // A request with images takes the same path: `open_stream` sends them as image parts and
    // refuses a model that reads none.
    fn generate_images(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        self.generate(frame, cx, req)
    }

    fn stream_images(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ModelRequest,
    ) -> Box<dyn ModelStream> {
        self.stream(frame, cx, req)
    }

    /// Ratio sends images only on an exact count, which the model's own server gives. Where it
    /// cannot, the answer is the estimate (the text's, and each image by the image), marked so.
    fn count_image_tokens(
        self: Arc<Self>,
        _frame: FrameCtx,
        cx: Option<EffectCtx>,
        model: ModelRef,
        what: Countable,
    ) -> HostFuture<Result<TokenCount, HostError>> {
        if let Some(cx) = &cx {
            self.ask(cx);
        }
        let entry = match self.model(&model.0) {
            Ok(entry) => entry.clone(),
            Err(e) => return ready(Err(e)),
        };
        let Countable::Rendered(rendered) = what else {
            return ready(Err(HostError::unsupported(
                "only a rendered request's images can be counted",
            )));
        };
        let estimate = models::estimate_rendered(&rendered);
        let messages = match models::chat_messages(&rendered) {
            Ok(messages) => {
                serde_json::Value::Array(messages.iter().map(|m| m.to_wire()).collect())
            }
            Err(e) => return ready(Err(e)),
        };
        self.spawn(async move {
            let counted = entry
                .input_tokens(&messages, estimate)
                .await
                .map_err(failed)?;
            Ok(match counted {
                Some(tokens) => TokenCount {
                    tokens,
                    method: CountMethod::Exact,
                },
                None => TokenCount {
                    tokens: estimate,
                    method: CountMethod::Estimated,
                },
            })
        })
    }

    /// The model's row is tagged `vision`.
    fn supports_images(&self, _frame: &FrameCtx, model: &ModelRef) -> bool {
        self.model(&model.0).is_ok_and(|e| e.vision)
    }

    fn chat_images(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        conv: ConvId,
        req: RatioChatRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        self.chat(frame, cx, conv, req)
    }

    fn embed(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        texts: Vec<Labelled<String>>,
        model: Option<ModelRef>,
    ) -> HostFuture<Result<Vec<Vec<f32>>, HostError>> {
        self.ask(&cx);
        let entry = match self.embedder_entry(&frame, &texts, model) {
            Ok(entry) => entry,
            Err(e) => return ready(Err(e)),
        };
        let texts: Vec<String> = texts.into_iter().map(|t| t.value).collect();
        self.clone().spawn(async move {
            let mut vectors: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
            for batch in texts.chunks(EMBED_BATCH) {
                self.admit(&frame, &entry)?;
                let started = std::time::Instant::now();
                let reply = entry
                    .calls
                    .runtime
                    .filter()
                    .embed(
                        &entry.model.endpoint,
                        &entry.model.model,
                        batch,
                        EMBED_TIMEOUT,
                    )
                    .await
                    .map_err(failed)?;
                if let Some(usage) = &self.usage {
                    let used = ::ratio::host::Usage {
                        input_tokens: reply.prompt_tokens,
                        output_tokens: 0,
                        cost: super::models::cost_of(&entry.card, reply.prompt_tokens, 0),
                    };
                    usage.charge(&entry.spec, &used);
                }
                // The session's budgets and the usage page count it as any other model call.
                let reported = imperium_api::Usage {
                    prompt_tokens: reply.prompt_tokens,
                    ..imperium_api::Usage::default()
                };
                (entry.calls.emit)(entry.calls.runtime.completed(
                    &entry.model,
                    &reported,
                    started,
                    None,
                    None,
                ));
                if reply.vectors.len() != batch.len() {
                    return Err(failed("the embedding reply is short".to_owned()));
                }
                for vector in reply.vectors {
                    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
                    if vectors.first().is_some_and(|v| v.len() != vector.len())
                        || !(norm > 0.0 && norm.is_finite())
                    {
                        return Err(failed("the embedding reply has a bad vector".to_owned()));
                    }
                    vectors.push(vector.into_iter().map(|x| x / norm).collect());
                }
            }
            Ok(vectors)
        })
    }

    fn count_tokens(
        self: Arc<Self>,
        _frame: FrameCtx,
        cx: Option<EffectCtx>,
        model: ModelRef,
        what: Countable,
    ) -> HostFuture<Result<TokenCount, HostError>> {
        if let Some(cx) = &cx {
            self.ask(cx);
        }
        // Bare text goes to the tokenizer; a rendered request goes through the server's chat
        // template first (`/apply-template`), and is only an estimate without one.
        let (text, labelled, wire) = match what {
            Countable::Text(t) => {
                let labelled = t.is_labelled();
                (t.value, labelled, None)
            }
            Countable::Rendered(r) => {
                let wire = models::chat_messages(&r).map(|messages| {
                    serde_json::Value::Array(messages.iter().map(|m| m.to_wire()).collect())
                });
                (
                    models::rendered_text(&r),
                    !r.labels().is_empty(),
                    Some(wire),
                )
            }
        };
        // A local model has no tokenizer to ask without taking a slot: its count is the native
        // loop's estimate, margin and overheads included.
        if self.model(&model.0).is_ok_and(|m| m.model.local) {
            return ready(Ok(TokenCount {
                tokens: crate::runtime::text_tokens(&text),
                method: CountMethod::Estimated,
            }));
        }
        let estimate = TokenCount {
            tokens: estimate_tokens(&text),
            method: CountMethod::Estimated,
        };
        let Ok(entry) = self.model(&model.0).cloned() else {
            return ready(Ok(estimate));
        };
        // A secret is never sent to a hosted model's tokenizer: it is estimated instead.
        if labelled && entry.location != Location::Local {
            return ready(Ok(estimate));
        }
        self.spawn(async move {
            // The model's own tokenizer, through its server.
            let counted = match wire {
                None => entry.count_tokens(&text).await,
                Some(Ok(messages)) => entry.template_tokens(&messages).await,
                Some(Err(_)) => None,
            };
            Ok(match counted {
                Some(tokens) => TokenCount {
                    tokens,
                    method: CountMethod::Exact,
                },
                // No tokenizer, or the server could not count: the estimate, as the engine does.
                None => estimate,
            })
        })
    }

    fn resolve_model(&self, _frame: &FrameCtx, model: &ModelRef) -> Result<ModelCard, HostError> {
        let entry = self.model(&model.0)?;
        Ok(ModelCard {
            name: Arc::from(entry.name.as_str()),
            location: entry.location,
            card: ::ratio::frame::Card {
                // Imperium ends a local model's thinking at the cap itself. For a hosted model
                // the cap is advisory, which Ratio logs once per site.
                thinking_cap: entry.model.local,
                // A local model's reasoning streams, so a loop watch can read it. A hosted
                // model's thinking cannot be closed and continued, so it is not watched.
                reasoning_stream: entry.model.local,
                ..entry.card
            },
        })
    }

    fn call_tool(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        call: ToolInvocation,
    ) -> HostFuture<Result<ToolOutcome, HostError>> {
        self.ask(&cx);
        match self.begin_call(&frame, &call) {
            Ok(gate::Begun::Changes) => self.turn_changes(),
            Ok(gate::Begun::Answered(outcome)) => ready(Ok(outcome)),
            Ok(gate::Begun::Dispatch(dispatch)) => self.dispatch_typed(dispatch, cx, &call),
            Ok(gate::Begun::Model(calls)) => self.dispatch_model_calls(calls, cx, call.in_defer),
            Err(e) => ready(Err(e)),
        }
    }

    fn tool_class(&self, _frame: &FrameCtx, tool: &str) -> ToolClass {
        self.classes.class(tool)
    }

    /// A `model.chat`'s Ratio tools are offered beside the engine's, and a dispatch's routed
    /// results are appended without running anything.
    fn offers_ratio_tools(&self) -> bool {
        true
    }

    /// With `harness.task_scope` on. The culling built-ins it also opens are `Unsupported`.
    fn offers_scoped_context(&self) -> bool {
        self.scopes.is_some()
    }

    /// `agents.spawn_as` and `join_as` hold the subagent to the report's type, where there is
    /// an agent to run it.
    fn offers_typed_agent_reports(&self) -> bool {
        self.dispatcher.is_some()
    }

    fn is_secret_path(&self, _frame: &FrameCtx, path: &str) -> bool {
        self.secrecy.as_ref().is_some_and(|s| s.covers(path))
    }

    fn source_labels(
        &self,
        _frame: &FrameCtx,
        builtin: &str,
        args: &[(Arc<str>, Value)],
    ) -> Labels {
        self.memory_labels(builtin, args)
    }

    fn conversation(&self, frame: &FrameCtx, which: ConvSelector) -> Result<ConvId, HostError> {
        match which {
            ConvSelector::Main => Ok(self.convs.main()),
            ConvSelector::Current => self.current_conversation(frame),
        }
    }

    fn conversation_digest(&self, _frame: &FrameCtx, conv: ConvId) -> Result<Digest, HostError> {
        self.convs.digest(conv.0 as i64)
    }

    fn conversation_labels(&self, _frame: &FrameCtx, conv: ConvId) -> Result<Labels, HostError> {
        self.convs.labels(conv.0 as i64)
    }

    fn chat(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        conv: ConvId,
        req: RatioChatRequest,
    ) -> HostFuture<Result<ModelResponse, HostError>> {
        self.ask(&cx);
        match self.begin_chat(&frame, cx, conv, &req) {
            Ok(call) => {
                let host = Arc::clone(&self);
                let (owner, id, labels) = (call.owner.clone(), call.conv, call.labels);
                let contained = self.frames.contained(&frame.path);
                let model = call.entry.model_id.clone();
                let collected = self.spawn(call.run());
                // The reply joins the conversation in the poll that hands it to the program:
                // a call dropped or cancelled before then adds nothing.
                Box::pin(async move {
                    let got = collected.await?;
                    // A reply Ratio would refuse joins nothing: checked before it is appended.
                    check_tool_calls(&got.tool_calls)?;
                    let calls = got
                        .tool_calls
                        .iter()
                        .map(|c| ConvCall {
                            id: c.id.clone(),
                            name: c.function.name.clone(),
                            arguments: c.function.arguments.clone(),
                        })
                        .collect();
                    // Labelled as the conversation is: the model read it. Its calls join it
                    // with it, pending until each is dispatched or refused.
                    let labels =
                        host.convs
                            .append_reply(&owner, id, got.text.clone(), calls, labels)?;
                    if let Some(observer) = &host.observer {
                        observer.proposed_edits(&model, &got.tool_calls);
                    }
                    host.note_labelled(id);
                    if contained {
                        let used = &got.end.usage;
                        host.frames
                            .contained_used(used.input_tokens.saturating_add(used.output_tokens));
                    }
                    Ok(got.into_response(labels, false))
                })
            }
            Err(e) => ready(Err(e)),
        }
    }

    fn open_frame(&self, parent: &FrameCtx, child: &FrameCtx) -> Result<(), HostError> {
        if child.kind == FrameKind::Entry
            && let Some(system) = &child.main_system
        {
            // No prompt is silently left unapplied, and none is applied that its source may not
            // set: the turn fails before any model call.
            if !system.is_append() && !self.entry_may_replace {
                let message = format!(
                    "the package `{}` sets `system`, which replaces the engine's system prompt; \
                     only a package from the `std` or `user` source may (it may use \
                     `system_append`); the turn did not run",
                    self.entry_package
                );
                self.notice(message.clone());
                return Err(HostError::Denied {
                    by: DeniedBy::Attenuation,
                    message,
                });
            }
        }
        // The parent's context from Imperium's own record, read before the child's record goes
        // on (an entry's sits at its parent's path).
        let parent_context = self
            .frames
            .scope_of(&parent.path)
            .map_or(::ratio::frame::Context::None, |s| s.context);
        self.frames.open(parent, child)?;
        if child.kind == FrameKind::Entry
            && let Some(system) = &child.main_system
        {
            match system {
                ::ratio::frame::MainSystem::Replace(text) => {
                    self.convs.set_main_system(text.to_string());
                }
                ::ratio::frame::MainSystem::Append(text) => {
                    let (prefix, prefix_spans) = &self.system_default;
                    let text = text.as_ref();
                    let system = imperium_api::framing::ratio::join_sections(&[prefix, text]);
                    let mut spans = prefix_spans.clone();
                    if !spans.is_empty() && !text.is_empty() {
                        let start = system.len() - text.len();
                        spans.push((crate::breakdown::Category::SystemBase, start..system.len()));
                    }
                    self.convs.set_main_system_with_spans(system, spans);
                }
            }
        }
        self.convs.open_frame(
            &parent.path,
            parent_context,
            &child.path,
            child.kind == FrameKind::Block,
            child.scope.context,
        );
        Ok(())
    }

    fn close_frame(&self, frame: &FrameCtx, _outcome: FrameOutcome) {
        self.convs.close(&frame.path);
        self.frames.close(&frame.path);
    }

    fn operate(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        op: Operation,
    ) -> HostFuture<Result<Value, HostError>> {
        self.ask(&cx);
        if let Err(e) = ops::refuse_secret(&op) {
            return ready(Err(e));
        }
        // A contained harness reaches nothing of the session but what names and configures a
        // harness.
        if self.frames.contained(&frame.path)
            && !matches!(
                &*op.builtin,
                "meta.harness" | "meta.has_harness" | "meta.setting" | "eval.label" | "eval.metric"
            )
        {
            return ready(Err(contained_refusal(&op.builtin)));
        }
        // A suite run's task and fixtures are the ones its task file gives.
        if let Some(task) = &self.suite_task
            && matches!(&*op.builtin, "eval.task" | "eval.fixture")
        {
            return Host::operate(Arc::clone(task), frame, cx, op);
        }
        // `agents.merge` and `agents.worktree` are among those refused, by name.
        if op.builtin.starts_with("agents.") {
            return self.agents_operation(frame, cx, op);
        }
        match &*op.builtin {
            "context.load" => return self.load_reference(&frame, &cx, &op),
            "eval.run_tests" => return self.run_tests(&frame, &cx, &op),
            "meta.evaluate" => return self.evaluate_candidate(&op),
            _ => {}
        }
        match OpFamily::of(&op.builtin) {
            OpFamily::Memory => self.memory_operation(&frame, &cx, &op),
            OpFamily::Session => self.session_operation(&frame, &cx, &op),
            _ => ready(self.answer(&frame, &op)),
        }
    }

    fn approve(
        self: Arc<Self>,
        frame: FrameCtx,
        cx: EffectCtx,
        req: ApprovalRequest,
    ) -> HostFuture<Result<bool, HostError>> {
        if self.frames.contained(&frame.path) {
            return ready(Err(contained_refusal("a question to the user")));
        }
        if self.dispatcher.as_ref().is_some_and(|d| d.decides()) {
            return self.ask_through_agent(&frame, &cx, &req);
        }
        if !self.attended(&frame) {
            return ready(Err(HostError::Denied {
                by: DeniedBy::Unattended,
                message: "no one to ask in an unattended frame".to_owned(),
            }));
        }
        let kind = match req.kind {
            ApprovalKind::Declassify => "declassify",
            ApprovalKind::Request => "request",
        };
        // The user is asked, but Imperium shows no secret.
        let summary = if req.summary.is_labelled() {
            redacted(&self.redact_key, &req.summary.value)
        } else {
            req.summary.value.clone()
        };
        let pending = self.desk.request(kind, summary);
        let host = Arc::clone(&self);
        // Dropped unanswered (the call's future was dropped, its task aborted, polled or not):
        // the request leaves the desk. Made here and moved in, so it drops with the future.
        let withdraw = Withdraw {
            host: Arc::clone(&host),
            id: pending.id,
        };
        self.spawn(async move {
            let _withdraw = withdraw;
            let answer = host.wait_for_answer(pending, &cx, kind).await?;
            Ok(answer.approve)
        })
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall_clock(&self) -> WallClock {
        let now = chrono::Local::now();
        WallClock {
            utc_micros: now.timestamp_micros(),
            offset_minutes: now.offset().local_minus_utc() / 60,
        }
    }

    fn seed(&self) -> [u8; 32] {
        *lock(&self.seed)
    }

    fn timer(&self, at: Instant) -> HostFuture<()> {
        // Fires on Imperium's runtime, whoever polls it: tokio's sleep is made inside the task,
        // since `timer` is called from Ratio's scheduler with no tokio context.
        let task = Task {
            handle: self.runtime.spawn(sleep_until(Some(at))),
            abort_on_drop: true,
        };
        Box::pin(async move {
            let _ = task.await;
        })
    }

    fn emit(&self, _frame: &FrameCtx, event: RatioEvent) -> Result<(), HostError> {
        if (event.secret || labelled_args(&event.args))
            && operation_rule(&event.builtin) == SinkRule::Refuse
        {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a secret to `{}`",
                event.builtin
            )));
        }
        let shown: Vec<String> = event
            .args
            .iter()
            .map(|(n, v)| {
                if v.scan().is_empty() {
                    format!("{n}={}", v.as_text().unwrap_or(v.kind_name()))
                } else {
                    format!("{n}={}", redacted(&self.redact_key, &value_text(v)))
                }
            })
            .collect();
        let text = event
            .args
            .iter()
            .find(|(n, _)| &**n == "text")
            .map(|(_, v)| {
                if v.scan().is_empty() {
                    value_text(v)
                } else {
                    redacted(&self.redact_key, &value_text(v))
                }
            });
        match (&*event.builtin, text) {
            ("session.notify", Some(text)) => self.notice(text),
            ("session.stream", Some(text)) => {
                if let Some(sink) = &self.text {
                    sink.delta(&text);
                }
            }
            ("session.emit", _) if self.event_bytes(&event) > MAX_EVENT_BYTES => {
                return Err(HostError::Invalid {
                    message: format!(
                        "`session.emit` takes at most {MAX_EVENT_BYTES} bytes of data"
                    ),
                });
            }
            ("session.emit", _) => self.workflow_note(&event.args),
            _ => {}
        }
        let mut events = lock(&self.events);
        if events.len() < MAX_EVENTS {
            events.push(format!("{} {}", event.builtin, shown.join(" ")));
        }
        Ok(())
    }
}

impl RatioHost {
    /// Hands a `session.emit("workflow", data)` to the run's log. Secret data never goes.
    fn workflow_note(&self, args: &[(Arc<str>, Value)]) {
        let Some(run) = &self.workflow else {
            return;
        };
        if labelled_args(args) || args.iter().any(|(_, v)| !v.scan().is_empty()) {
            return;
        }
        let texts: Vec<&str> = args.iter().filter_map(|(_, v)| v.as_text()).collect();
        if let [kind, data] = texts.as_slice()
            && *kind == "workflow"
        {
            run.note(data);
        }
    }
}

/// The stream of a request refused before it started.
pub(super) struct Refused(Option<HostError>);

impl ModelStream for Refused {
    fn poll_next(&mut self, _cx: &mut std::task::Context<'_>) -> std::task::Poll<StreamItem> {
        match self.0.take() {
            Some(e) => std::task::Poll::Ready(StreamItem::Failed(e, None)),
            None => std::task::Poll::Pending,
        }
    }
}

impl RatioHost {
    /// The model `model.embed` calls: the named one, else the configured embedding model.
    fn embedder_entry(
        &self,
        frame: &FrameCtx,
        texts: &[Labelled<String>],
        model: Option<ModelRef>,
    ) -> Result<ModelEntry, HostError> {
        let name = model.as_ref().map_or(EMBEDDING_ALIAS, |m| &*m.0);
        let entry = match self.model(name) {
            Ok(entry) => entry.clone(),
            Err(_) if model.is_none() => {
                return Err(HostError::unsupported(
                    "`model.embed` has no model: none is named and `memory.embedding_model` \
                     is not set to one that can be called",
                ));
            }
            Err(e) => return Err(e),
        };
        // A configured model the session's table does not have would be pinned to the run's own
        // endpoint; nothing is sent there instead.
        let pinned = model.is_none()
            && entry.name == entry.model.model
            && self.models.first().is_some_and(|m| m.spec == entry.spec);
        if pinned || entry.model.local || entry.model.kind == imperium_config::IMPERIUM_KIND {
            return Err(HostError::unsupported(format!(
                "the model `{name}` cannot embed"
            )));
        }
        entry.refuse_unavailable()?;
        let here = imperium_models::is_this_machine(&entry.model.endpoint.base_url);
        if !here && texts.iter().any(|t| t.is_labelled()) {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a secret to the embedder `{name}`, which is not on this machine"
            )));
        }
        let capped = self
            .frames
            .scope_of(&frame.path)
            .is_some_and(|s| s.budget.cost.is_some());
        if !here && capped && entry.card.prices.is_none() {
            return Err(HostError::Denied {
                by: DeniedBy::Rule,
                message: format!("`{name}` has no configured price, and a cost cap is set"),
            });
        }
        Ok(entry)
    }

    /// `meta.evaluate`: the held-out totals of one candidate of this session, against the
    /// suite the user pinned. The candidate is named by its handle only.
    fn evaluate_candidate(&self, op: &Operation) -> HostFuture<Result<Value, HostError>> {
        let id = match ::ratio::host::Guard::evaluation_candidate(op) {
            Ok(id) => id.unsigned_abs(),
            Err(e) => return ready(Err(e)),
        };
        let Some(evaluation) = &self.evaluation else {
            return ready(Err(HostError::unsupported(
                "`meta.evaluate`: this session evaluates no candidate",
            )));
        };
        let answer = (evaluation.0)(id);
        self.spawn(async move {
            match answer.await {
                Ok(text) => Ok(Value::text(&text)),
                Err(message) => Err(HostError::Invalid { message }),
            }
        })
    }
}
